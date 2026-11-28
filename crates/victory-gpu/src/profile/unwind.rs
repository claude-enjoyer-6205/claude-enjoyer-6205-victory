//! A thread's frames undone on a copy of its stack, by each image's own
//! function table (`.pdata`) and unwind data, as the system's
//! `RtlVirtualUnwind` does it on the live thread.
//!
//! Why not the system's: the profiler may not ask it while the thread is
//! stopped (its lookup of function tables may take a lock, and the stopped
//! thread may hold it), and once the thread runs again its stack is no
//! longer what was sampled. So the registers and the top of the stack are
//! copied while it is stopped, and walked here afterwards.
//!
//! What is read of an image is its memory as mapped: the function table,
//! the unwind data, and the code at the place asked about (an epilogue is
//! known by its instructions alone). Every read is checked against the
//! image's size, so a table that lies ends the walk ([`Cut::Data`]) instead
//! of faulting.

use std::ops::Range;

/// The frames of a walk that are kept.
pub(crate) const KEPT: usize = 12;
/// The frames a walk looks through at most, kept or not.
const DEEPEST: usize = 192;
/// The parts of one function that are followed, each chained to the next.
const CHAINED: usize = 16;
/// [`Walked::scanned_from`] of a walk that needed no scan.
pub(crate) const NOT_SCANNED: u8 = u8::MAX;

/// The stack pointer among the registers (they are numbered as instructions
/// number them: rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15).
const RSP: usize = 4;
/// The registers a call leaves as they were: rbx, rsp, rbp, rsi, rdi, r12 to
/// r15. The others are not known past the first frame.
const KEPT_BY_CALLS: u16 = 0xF0F8;

// The unwind codes.
const PUSH_NONVOL: u8 = 0;
const ALLOC_LARGE: u8 = 1;
const ALLOC_SMALL: u8 = 2;
const SET_FPREG: u8 = 3;
const SAVE_NONVOL: u8 = 4;
const SAVE_NONVOL_FAR: u8 = 5;
/// Where an epilogue is (version 2 of the data); a saved XMM half before.
const EPILOG: u8 = 6;
const SPARE: u8 = 7;
const SAVE_XMM128: u8 = 8;
const SAVE_XMM128_FAR: u8 = 9;
const PUSH_MACHFRAME: u8 = 10;
/// The flag of unwind data that goes on in another function's.
const CHAINED_INFO: u8 = 4;

/// A mapped image: its memory and where its function table is.
pub(crate) struct Image {
    base: u64,
    memory: *const u8,
    len: u32,
    /// The function table: its offset and how many entries.
    table: u32,
    functions: u32,
    /// The sections that hold code.
    code: Vec<Range<u32>>,
}

/// An entry of a function table: the code it covers and its unwind data.
#[derive(Clone, Copy)]
struct Function {
    begin: u32,
    end: u32,
    info: u32,
}

impl Image {
    /// The image mapped at `memory`, by its headers; `None` if they are not
    /// a 64-bit image's.
    ///
    /// # Safety
    /// `memory` is the start of a mapped image, and all of it (the size its
    /// header gives) stays readable for as long as the result is used.
    pub(crate) unsafe fn mapped(memory: *const u8) -> Option<Image> {
        // (The first page is the headers'; the rest once the size is known.)
        let mut image = Image { base: memory as u64, memory, len: 0x1000, table: 0, functions: 0, code: Vec::new() };
        if image.word(0)? != 0x5A4D {
            return None;
        }
        let nt = image.dword(0x3C)?;
        let optional = nt.checked_add(0x18)?;
        if image.dword(nt)? != 0x4550 || image.word(optional)? != 0x20B {
            return None;
        }
        let sections = u32::from(image.word(nt + 6)?);
        let first = optional + u32::from(image.word(nt + 0x14)?);
        let directories = image.dword(optional + 0x6C)?;
        let (table, size) = if directories > 3 { (image.dword(optional + 0x88)?, image.dword(optional + 0x8C)?) } else { (0, 0) };
        image.len = image.dword(optional + 0x38)?;
        for i in 0..sections.min(96) {
            let at = first.checked_add(i * 40)?;
            let (size, begin, flags) = (image.dword(at + 8)?, image.dword(at + 12)?, image.dword(at + 36)?);
            if flags & 0x2000_0000 != 0 {
                image.code.push(begin..begin.saturating_add(size));
            }
        }
        if table.checked_add(size).is_some_and(|end| end <= image.len) {
            (image.table, image.functions) = (table, size / 12);
            // (Some linkers pad the table with empty entries, which would
            // not be in order.)
            while image.functions > 0 && image.dword(table + (image.functions - 1) * 12) == Some(0) {
                image.functions -= 1;
            }
        }
        Some(image)
    }

    /// A made-up image for the tests: `bytes` as its memory, the function
    /// table at `table`, code in `code`.
    ///
    /// # Safety
    /// `bytes` outlives the result and is not moved.
    #[cfg(test)]
    unsafe fn made(base: u64, bytes: &[u8], table: u32, functions: u32, code: Range<u32>) -> Image {
        Image { base, memory: bytes.as_ptr(), len: bytes.len() as u32, table, functions, code: vec![code] }
    }

    pub(crate) fn contains(&self, address: u64) -> bool {
        address >= self.base && address - self.base < u64::from(self.len)
    }

    /// `address` as an offset into the image, if it lies in it.
    pub(crate) fn offset(&self, address: u64) -> Option<u32> {
        self.contains(address).then(|| (address - self.base) as u32)
    }

    fn bytes<const N: usize>(&self, at: u32) -> Option<[u8; N]> {
        let end = at.checked_add(N as u32)?;
        // SAFETY: inside the image, which is mapped (the constructor's
        // promise); read as bytes, so any content will do.
        (end <= self.len).then(|| unsafe { self.memory.add(at as usize).cast::<[u8; N]>().read_unaligned() })
    }

    fn byte(&self, at: u32) -> Option<u8> {
        self.bytes::<1>(at).map(|b| b[0])
    }

    fn word(&self, at: u32) -> Option<u16> {
        self.bytes(at).map(u16::from_le_bytes)
    }

    fn dword(&self, at: u32) -> Option<u32> {
        self.bytes(at).map(u32::from_le_bytes)
    }

    fn entry(&self, at: u32) -> Option<Function> {
        Some(Function { begin: self.dword(at)?, end: self.dword(at.checked_add(4)?)?, info: self.dword(at.checked_add(8)?)? })
    }

    /// The function table's entry for the code at `offset`; a function that
    /// has none keeps nothing on the stack but its return address.
    fn function(&self, offset: u32) -> Option<Function> {
        let (mut low, mut high) = (0, self.functions);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.dword(self.table + middle * 12)? <= offset {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let found = self.entry(self.table + low.checked_sub(1)? * 12)?;
        if offset >= found.end {
            return None;
        }
        // (An entry may stand for another, said by its last field's low bit.)
        if found.info & 1 != 0 {
            return self.entry(found.info & !1).filter(|f| f.info & 1 == 0);
        }
        Some(found)
    }

    /// The code of the function `address` lies in, by the function table.
    pub(crate) fn function_at(&self, address: u64) -> Option<Range<u64>> {
        let function = self.function(self.offset(address)?)?;
        Some(self.base + u64::from(function.begin)..self.base + u64::from(function.end))
    }

    /// Where a function begins that has several parts, each with unwind data
    /// chained to the one before: the first part's start.
    fn first_part(&self, function: &Function) -> Option<u32> {
        let (mut begin, mut info) = (function.begin, function.info);
        for _ in 0..CHAINED {
            let [head, _, count, _] = self.bytes::<4>(info)?;
            if (head >> 3) & CHAINED_INFO == 0 {
                return Some(begin);
            }
            let next = self.entry(info.checked_add(4 + ((u32::from(count) + 1) & !1) * 2)?)?;
            (begin, info) = (next.begin, next.info);
        }
        None
    }

    /// Whether `offset` lies in a section of code.
    pub(crate) fn code(&self, offset: u32) -> bool {
        self.code.iter().any(|c| c.contains(&offset))
    }

    /// Whether the instruction before `offset` is a call, as it is before
    /// every return address: a value on a stack that merely points into code
    /// (a function's address, a stale local) seldom passes.
    pub(crate) fn follows_call(&self, offset: u32) -> bool {
        let back = |n: u32| offset.checked_sub(n).and_then(|at| self.byte(at));
        // A direct call, or an indirect one (FF /2), which is 2 to 7 bytes
        // long with its operand.
        back(5) == Some(0xE8)
            || [2, 3, 4, 6, 7].iter().any(|&n| back(n) == Some(0xFF) && back(n - 1).is_some_and(|form| form & 0x38 == 0x10))
    }
}

/// Why a frame could not be undone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cut {
    /// What the frame keeps lies past the end of the copied stack.
    Copied,
    /// The unwind data is none this reads (or says what cannot be: a frame
    /// that does not move up the stack, a register nobody knows).
    Data,
}

/// How a frame was undone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum By {
    /// By its function's unwind data.
    Data,
    /// As a function with none: its return address at the stack pointer.
    Leaf,
}

/// A thread's registers at a frame, as far as they are known.
#[derive(Clone)]
pub(crate) struct Registers {
    pub(crate) rip: u64,
    at: [u64; 16],
    /// A bit for each register whose value is the frame's.
    known: u16,
}

impl Registers {
    /// The registers of a stopped thread, in the order instructions number
    /// them (rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15).
    pub(crate) fn new(rip: u64, at: [u64; 16]) -> Registers {
        Registers { rip, at, known: u16::MAX }
    }

    pub(crate) fn rsp(&self) -> u64 {
        self.at[RSP]
    }

    fn get(&self, register: usize) -> Result<u64, Cut> {
        if (self.known >> register) & 1 != 0 { Ok(self.at[register]) } else { Err(Cut::Data) }
    }

    /// A register takes the value saved for it, or is not known from here if
    /// that lies outside the copied stack.
    fn restore(&mut self, register: usize, saved: Option<u64>) {
        match saved {
            Some(value) => {
                self.at[register] = value;
                self.known |= 1 << register;
            }
            None => self.known &= !(1 << register),
        }
    }
}

/// The top of a thread's stack as it was copied: `bytes` from the address
/// `from` (the stack pointer then) upwards.
pub(crate) struct Stack<'a> {
    pub(crate) from: u64,
    pub(crate) bytes: &'a [u8],
}

impl Stack<'_> {
    fn qword(&self, at: u64) -> Option<u64> {
        let i = usize::try_from(at.checked_sub(self.from)?).ok()?;
        let bytes = self.bytes.get(i..i.checked_add(8)?)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }
}

/// One unwind code with its operand.
struct Code {
    /// The offset in the prologue past the instruction it stands for.
    at: u8,
    op: u8,
    arg: u8,
    /// The 16-bit slots it takes.
    slots: u32,
    operand: u32,
}

fn code(image: &Image, codes: u32, i: u32, count: u32, version: u8) -> Result<Code, Cut> {
    let slot = codes.checked_add(i * 2).ok_or(Cut::Data)?;
    let [at, op] = image.bytes::<2>(slot).ok_or(Cut::Data)?;
    let (op, arg) = (op & 15, op >> 4);
    let slots = match op {
        PUSH_NONVOL | ALLOC_SMALL | SET_FPREG | PUSH_MACHFRAME => 1,
        ALLOC_LARGE if arg == 0 => 2,
        ALLOC_LARGE => 3,
        SAVE_NONVOL | SAVE_XMM128 => 2,
        SAVE_NONVOL_FAR | SAVE_XMM128_FAR | SPARE => 3,
        EPILOG if version >= 2 => 1,
        EPILOG => 2,
        _ => return Err(Cut::Data),
    };
    if i + slots > count {
        return Err(Cut::Data);
    }
    let operand = match slots {
        2 => image.word(slot + 2).map(u32::from),
        3 => image.dword(slot + 2),
        _ => Some(0),
    };
    Ok(Code { at, op, arg, slots, operand: operand.ok_or(Cut::Data)? })
}

/// A function with no unwind data (or code outside every image): what it
/// returns to is at the stack pointer.
pub(crate) fn leaf(registers: &mut Registers, stack: &Stack) -> Result<(), Cut> {
    let rsp = registers.rsp();
    registers.rip = stack.qword(rsp).ok_or(Cut::Copied)?;
    registers.at[RSP] = rsp.wrapping_add(8);
    registers.known &= KEPT_BY_CALLS;
    Ok(())
}

/// Undoes the frame of the function `registers.rip` stands in, which lies in
/// `image`: afterwards the registers are its caller's, at the return
/// address. On an error they are as they were.
pub(crate) fn step(image: &Image, registers: &mut Registers, stack: &Stack) -> Result<By, Cut> {
    let before = registers.rsp();
    let offset = image.offset(registers.rip).ok_or(Cut::Data)?;
    let Some(function) = image.function(offset) else {
        leaf(registers, stack)?;
        return Ok(By::Leaf);
    };
    let mut r = registers.clone();
    let within = offset - function.begin;
    let mut info = function.info;
    // What saved registers' places are counted from: the stack pointer of
    // the function's body, or its frame register's.
    let mut frame = None;
    let mut machine = false;
    let mut link = 0;
    loop {
        let [head, prologue, count, pointer] = image.bytes::<4>(info).ok_or(Cut::Data)?;
        let (version, flags) = (head & 7, head >> 3);
        if !(1..=2).contains(&version) {
            return Err(Cut::Data);
        }
        let (pointer, back) = (usize::from(pointer & 15), u64::from(pointer >> 4) * 16);
        let (codes, count) = (info + 4, u32::from(count));
        // Of the function's own prologue only what has run is undone; of
        // the functions it is chained to, all.
        let ran = if link == 0 && within < u32::from(prologue) { within } else { u32::MAX };
        // Past the prologue it may stand in an epilogue, where part of the
        // frame is gone already.
        if link == 0
            && ran == u32::MAX
            && let Some(left) = epilogue(image, &function, flags & CHAINED_INFO != 0, pointer, &r, stack)
        {
            let left = left?;
            if left.rsp() <= before {
                return Err(Cut::Data);
            }
            *registers = left;
            return Ok(By::Data);
        }
        if link == 0 {
            // In the prologue the frame register counts once the
            // instruction that sets it has run.
            let mut set = pointer != 0 && ran == u32::MAX;
            let mut i = 0;
            while pointer != 0 && ran != u32::MAX && i < count {
                let c = code(image, codes, i, count, version)?;
                if c.op == SET_FPREG {
                    set = u32::from(c.at) <= ran;
                    break;
                }
                i += c.slots;
            }
            frame = Some(if set { r.get(pointer)?.wrapping_sub(back) } else { r.rsp() });
        }
        let frame = frame.unwrap_or(before);
        let mut i = 0;
        while i < count {
            let c = code(image, codes, i, count, version)?;
            i += c.slots;
            if u32::from(c.at) > ran {
                continue;
            }
            let (rsp, register) = (r.rsp(), usize::from(c.arg));
            match c.op {
                PUSH_NONVOL => {
                    r.restore(register, stack.qword(rsp));
                    r.at[RSP] = rsp.wrapping_add(8);
                }
                ALLOC_LARGE if c.arg == 0 => r.at[RSP] = rsp.wrapping_add(u64::from(c.operand) * 8),
                ALLOC_LARGE => r.at[RSP] = rsp.wrapping_add(u64::from(c.operand)),
                ALLOC_SMALL => r.at[RSP] = rsp.wrapping_add(u64::from(c.arg) * 8 + 8),
                SET_FPREG => r.at[RSP] = r.get(pointer)?.wrapping_sub(back),
                SAVE_NONVOL => r.restore(register, stack.qword(frame.wrapping_add(u64::from(c.operand) * 8))),
                SAVE_NONVOL_FAR => r.restore(register, stack.qword(frame.wrapping_add(u64::from(c.operand)))),
                PUSH_MACHFRAME => {
                    // What an interrupt pushes (after an error code or not):
                    // where it came from, and that code's stack pointer.
                    let at = rsp.wrapping_add(if c.arg != 0 { 8 } else { 0 });
                    r.rip = stack.qword(at).ok_or(Cut::Copied)?;
                    r.at[RSP] = stack.qword(at.wrapping_add(24)).ok_or(Cut::Copied)?;
                    machine = true;
                }
                // (Saved XMM registers and the notes of epilogues change no
                // return address.)
                _ => {}
            }
        }
        if flags & CHAINED_INFO == 0 {
            break;
        }
        link += 1;
        if link == CHAINED {
            return Err(Cut::Data);
        }
        // The entry of the function this one is a part of follows the codes.
        info = image.entry(codes + ((count + 1) & !1) * 2).ok_or(Cut::Data)?.info;
        if info & 1 != 0 {
            return Err(Cut::Data);
        }
    }
    if !machine {
        r.rip = stack.qword(r.rsp()).ok_or(Cut::Copied)?;
        r.at[RSP] = r.rsp().wrapping_add(8);
    }
    if r.rsp() <= before {
        return Err(Cut::Data);
    }
    r.known &= KEPT_BY_CALLS;
    *registers = r;
    Ok(By::Data)
}

/// The registers after the function has returned, if the code at
/// `registers.rip` is the rest of an epilogue: an `add rsp` or a `lea rsp`
/// from the frame register (or neither), pops, then a `ret` or a jump out
/// of the function. `None` if it is not one. (The system knows an epilogue
/// the same way; compilers keep to this form so that it can.)
fn epilogue(
    image: &Image,
    function: &Function,
    chained: bool,
    pointer: usize,
    registers: &Registers,
    stack: &Stack,
) -> Option<Result<Registers, Cut>> {
    let mut r = registers.clone();
    let mut at = u64::from(image.offset(r.rip)?);
    // (Past the image's end reads as 0, which is none of these.)
    let byte = |at: u64| u32::try_from(at).ok().and_then(|at| image.byte(at)).unwrap_or(0);
    let long = |at: u64| i64::from(u32::try_from(at).ok().and_then(|at| image.dword(at)).unwrap_or(0) as i32);
    let short = |at: u64| i64::from(byte(at) as i8);
    // A frame register nobody knows: an epilogue all the same, but no way on.
    let mut lost = false;
    match (byte(at), byte(at + 1), byte(at + 2)) {
        (0x48, 0x83, 0xC4) => {
            r.at[RSP] = r.rsp().wrapping_add_signed(short(at + 3));
            at += 4;
        }
        (0x48, 0x81, 0xC4) => {
            r.at[RSP] = r.rsp().wrapping_add_signed(long(at + 3));
            at += 7;
        }
        (rex @ (0x48 | 0x49), 0x8D, form) if pointer != 0 && usize::from(((rex & 1) << 3) | (form & 7)) == pointer => {
            let moved = match form & 0xF8 {
                0x60 => Some((short(at + 3), 4)),
                0xA0 => Some((long(at + 3), 7)),
                _ => None,
            };
            if let Some((by, length)) = moved {
                match r.get(pointer) {
                    Ok(value) => r.at[RSP] = value.wrapping_add_signed(by),
                    Err(_) => lost = true,
                }
                at += length;
            }
        }
        _ => {}
    }
    loop {
        let (first, second) = (byte(at), byte(at + 1));
        let (register, length) = if first & 0xF8 == 0x58 {
            (usize::from(first & 7), 1)
        } else if first & 0xF0 == 0x40 && second & 0xF8 == 0x58 {
            (usize::from(((first & 1) << 3) | (second & 7)), 2)
        } else {
            break;
        };
        let rsp = r.rsp();
        r.restore(register, stack.qword(rsp));
        r.at[RSP] = rsp.wrapping_add(8);
        at += length;
    }
    // (A prefix some compilers put before the return or the jump.)
    if byte(at) == 0xF2 {
        at += 1;
    }
    let leaves = match byte(at) {
        0xC3 | 0xC2 => true,
        0xF3 => byte(at + 1) == 0xC3,
        0xEB => jumps_out(image, function, chained, (at as i64 + 2).checked_add(short(at + 1))),
        0xE9 => jumps_out(image, function, chained, (at as i64 + 5).checked_add(long(at + 1))),
        // A jump through memory, or one marked as leaving the function.
        0xFF => byte(at + 1) == 0x25,
        rex if rex & 0xF8 == 0x48 => byte(at + 1) == 0xFF && byte(at + 2) & 0x38 == 0x20,
        _ => false,
    };
    if !leaves {
        return None;
    }
    if lost {
        return Some(Err(Cut::Data));
    }
    Some(leaf(&mut r, stack).map(|()| r))
}

/// Whether a jump to `target` leaves the function: a call in a jump's
/// clothes, before which the frame was taken down. A jump to another part
/// of the same function is not one; a jump to the function's own start is.
fn jumps_out(image: &Image, function: &Function, chained: bool, target: Option<i64>) -> bool {
    let Some(target) = target.and_then(|t| u32::try_from(t).ok()) else {
        return true;
    };
    if (function.begin..function.end).contains(&target) {
        return target == function.begin && !chained;
    }
    let Some(other) = image.function(target) else {
        return true;
    };
    let (ours, theirs) = (image.first_part(function), image.first_part(&other));
    ours != theirs || ours == Some(target)
}

/// Whose an image is, for what a walk keeps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// The runtime's own.
    Own,
    /// A library of the system's: its frames are walked through, not kept.
    System,
    /// Any other: the title's.
    Other,
}

/// What lies at an address.
pub(crate) enum Place<'a> {
    Image(&'a Image, Kind),
    /// Memory code may run in that is no image's (made at run time): no
    /// unwind data.
    Code,
    Nothing,
}

/// The images of the process, as a walk asks for them.
pub(crate) trait Space {
    fn place(&mut self, address: u64) -> Place<'_>;
    /// The runtime's own image, for the scan.
    fn own(&self) -> Option<&Image>;
}

/// How a walk ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum End {
    /// At the thread's first frame.
    Start,
    /// With as many frames as are kept (or looked through).
    Full,
    /// Where the copied stack ends, short of the thread's first frame.
    Copied,
    /// At a frame that could not be undone; what is kept from
    /// [`Walked::scanned_from`] on is the scan's.
    Scanned,
    /// At such a frame, and the scan found nothing.
    Lost,
}

/// How many ways a walk ends.
pub(crate) const ENDS: usize = 5;

/// What a walk found.
pub(crate) struct Walked {
    /// The return addresses in the runtime's and the title's code, the
    /// innermost first; 0 past the last.
    pub(crate) frames: [u64; KEPT],
    /// The first of `frames` that was found by looking through the stack
    /// and not by undoing a frame, or [`NOT_SCANNED`].
    pub(crate) scanned_from: u8,
    pub(crate) end: End,
    /// The address a wait on an address waits on, if one was found; else 0.
    pub(crate) futex: u64,
}

/// The host's function that waits on an address, and the thread asked about.
pub(crate) struct Futex {
    pub(crate) code: Range<u64>,
    pub(crate) thread: u32,
}

/// Walks a stopped thread's frames from its registers on the copy of its
/// stack. `whole` says that the copy reaches the stack's top.
pub(crate) fn walk(space: &mut impl Space, mut registers: Registers, stack: &Stack, whole: bool, futex: Option<&Futex>) -> Walked {
    let mut out = Walked { frames: [0; KEPT], scanned_from: NOT_SCANNED, end: End::Full, futex: 0 };
    let mut kept = 0;
    for _ in 0..DEEPEST {
        let (rip, before) = (registers.rip, registers.rsp());
        let stepped = match space.place(rip) {
            Place::Image(image, _) => step(image, &mut registers, stack),
            Place::Code => leaf(&mut registers, stack).map(|()| By::Leaf),
            Place::Nothing => Err(Cut::Data),
        };
        let by = match stepped {
            Ok(by) => Some(by),
            Err(Cut::Copied) => {
                // (Past the top of a whole stack: the first frame returns
                // to nobody.)
                out.end = if whole { End::Start } else { End::Copied };
                return out;
            }
            Err(Cut::Data) => None,
        };
        if by.is_some() && registers.rip == 0 {
            out.end = End::Start;
            return out;
        }
        // What it returned to must be code: of an image (and, where the
        // frame was undone on no better ground than having no unwind data,
        // after a call), or made at run time.
        let fine = by.is_some_and(|by| match space.place(registers.rip) {
            Place::Image(image, kind) => {
                let good = image.offset(registers.rip).is_some_and(|at| image.code(at) && (by == By::Data || image.follows_call(at)));
                if good && kind != Kind::System {
                    out.frames[kept] = registers.rip;
                    kept += 1;
                }
                good
            }
            Place::Code => true,
            Place::Nothing => false,
        });
        if !fine {
            // From here the stack is only looked through, as it was before
            // there was a walk.
            let found = scan(space.own(), stack, before, &mut out.frames, kept);
            (out.scanned_from, out.end) = if found { (kept as u8, End::Scanned) } else { (NOT_SCANNED, End::Lost) };
            return out;
        }
        if let Some(futex) = futex
            && out.futex == 0
            && futex.code.contains(&rip)
        {
            out.futex = waited_on(stack, before..registers.rsp(), futex.thread);
        }
        if kept == KEPT {
            return out;
        }
    }
    out
}

/// Fills `frames` from `kept` on with the values on the stack above `from`
/// that are return addresses into the runtime's code by their looks: this
/// finds stale ones too, of calls that have returned.
fn scan(own: Option<&Image>, stack: &Stack, from: u64, frames: &mut [u64; KEPT], mut kept: usize) -> bool {
    let Some(own) = own else {
        return false;
    };
    let first = kept;
    let mut at = from;
    while kept < KEPT
        && let Some(value) = stack.qword(at)
    {
        at += 8;
        let returns = own.offset(value).is_some_and(|offset| own.code(offset) && own.follows_call(offset));
        if returns && (kept == 0 || frames[kept - 1] != value) {
            frames[kept] = value;
            kept += 1;
        }
    }
    kept > first
}

/// The address a thread waits on, from the frame (`frame` of the stack) of
/// the host's `RtlWaitOnAddress`. Its arguments are in no fixed place once
/// it has called on, but Wine's keeps a record of the wait among its
/// locals while it waits, in a list: two links, the address, the waiting
/// thread's id. The id is what the record is known by; a host that keeps
/// none (or another) yields 0.
fn waited_on(stack: &Stack, frame: Range<u64>, thread: u32) -> u64 {
    let mut at = frame.start;
    while at.saturating_add(32) <= frame.end {
        let record = (stack.qword(at), stack.qword(at + 8), stack.qword(at + 16), stack.qword(at + 24));
        if let (Some(next), Some(previous), Some(address), Some(id)) = record
            && id as u32 == thread
            && next > 0xFFFF
            && previous > 0xFFFF
            && (0x1_0000..0x7FFF_FFFF_0000).contains(&address)
        {
            return address;
        }
        at += 8;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1_4000_0000;
    const STACK: u64 = 0x7000_0000;

    /// An image being made up: 4 KiB, code (all `nop`) below 0x800, unwind
    /// data from there, the function table at 0xC00.
    struct Made {
        bytes: Vec<u8>,
        functions: Vec<[u32; 3]>,
        data: u32,
    }

    impl Made {
        fn new() -> Made {
            let mut bytes = vec![0u8; 0x1000];
            bytes[..0x800].fill(0x90);
            Made { bytes, functions: Vec::new(), data: 0x800 }
        }

        fn put(&mut self, at: u32, bytes: &[u8]) {
            self.bytes[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
        }

        /// Unwind data of version 1: its flags, the prologue's length, the
        /// frame register's byte, the codes' slots, and what follows them.
        fn data(&mut self, flags: u8, prologue: u8, pointer: u8, slots: &[[u8; 2]], after: &[u8]) -> u32 {
            let at = self.data;
            let mut bytes = vec![1 | (flags << 3), prologue, slots.len() as u8, pointer];
            bytes.extend(slots.iter().flatten());
            if slots.len() % 2 == 1 {
                bytes.extend([0, 0]);
            }
            bytes.extend(after);
            self.put(at, &bytes);
            self.data += (bytes.len() as u32).next_multiple_of(4);
            at
        }

        fn function(&mut self, code: Range<u32>, data: u32) {
            self.functions.push([code.start, code.end, data]);
        }

        fn image(&mut self, base: u64) -> Image {
            self.functions.sort_unstable();
            let table: Vec<u8> = self.functions.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
            self.put(0xC00, &table);
            // SAFETY: the tests keep `self` in place while they use the image.
            unsafe { Image::made(base, &self.bytes, 0xC00, self.functions.len() as u32, 0..0x800) }
        }
    }

    fn slot(at: u8, op: u8, arg: u8) -> [u8; 2] {
        [at, op | (arg << 4)]
    }

    fn word(value: u16) -> [u8; 2] {
        value.to_le_bytes()
    }

    fn stack(words: &[u64]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// Registers of a thread at `rip` with its stack pointer at the start of
    /// the copy, and every other register 0.
    fn at(rip: u64) -> Registers {
        let mut registers = [0; 16];
        registers[RSP] = STACK;
        Registers::new(rip, registers)
    }

    /// `push rbp; push rbx; sub rsp, 0x28` at 0x100, with its epilogue at
    /// 0x170 and a jump out to the function at 0x300 at 0x17C.
    fn pushes_and_room(made: &mut Made) {
        let data = made.data(0, 6, 0, &[slot(6, ALLOC_SMALL, 4), slot(2, PUSH_NONVOL, 3), slot(1, PUSH_NONVOL, 5)], &[]);
        made.function(0x100..0x190, data);
        made.put(0x170, &[0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5D, 0xC3]);
        // add rsp, 0x28; pop rbx; pop rbp; jmp 0x300
        made.put(0x17C, &[0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5D, 0xE9]);
        made.put(0x183, &(0x300i32 - 0x187).to_le_bytes());
        let data = made.data(0, 0, 0, &[], &[]);
        made.function(0x300..0x340, data);
    }

    #[test]
    fn a_body_gives_back_what_its_prologue_took() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        let image = made.image(BASE);
        let bytes = stack(&[1, 2, 3, 4, 5, 0xB, 0xBB, BASE + 0x320, 9]);
        let copy = Stack { from: STACK, bytes: &bytes };
        let mut r = at(BASE + 0x120);
        assert_eq!(step(&image, &mut r, &copy), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x320, STACK + 0x40));
        assert_eq!((r.get(3), r.get(5)), (Ok(0xB), Ok(0xBB)));
        // (What a call does not keep is not known in the caller.)
        assert_eq!(r.get(0), Err(Cut::Data));
    }

    #[test]
    fn a_prologue_is_undone_as_far_as_it_ran() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        let image = made.image(BASE);
        // Nothing has run: the return address is on top.
        let bytes = stack(&[BASE + 0x320, 7]);
        let mut r = at(BASE + 0x100);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(5)), (BASE + 0x320, STACK + 8, Ok(0)));
        // After `push rbp` only.
        let bytes = stack(&[0xBB, BASE + 0x320]);
        let mut r = at(BASE + 0x101);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(5), r.get(3)), (BASE + 0x320, STACK + 16, Ok(0xBB), Ok(0)));
        // After both pushes, before the room is made.
        let bytes = stack(&[0xB, 0xBB, BASE + 0x320]);
        let mut r = at(BASE + 0x102);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(3)), (BASE + 0x320, STACK + 24, Ok(0xB)));
    }

    #[test]
    fn an_epilogue_is_finished_from_where_it_stands() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        let image = made.image(BASE);
        // At the `add`: all of the frame is still there.
        let bytes = stack(&[1, 2, 3, 4, 5, 0xB, 0xBB, BASE + 0x320]);
        let mut r = at(BASE + 0x170);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(3), r.get(5)), (BASE + 0x320, STACK + 0x40, Ok(0xB), Ok(0xBB)));
        // At `pop rbp`: one register and the return address are left. (The
        // unwind codes would take 0x38 bytes more.)
        let bytes = stack(&[0xBB, BASE + 0x320, 1, 2, 3, 4, 5, 6, 7, 8]);
        let mut r = at(BASE + 0x175);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(5)), (BASE + 0x320, STACK + 16, Ok(0xBB)));
        // At the `ret`.
        let mut r = at(BASE + 0x176);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes[8..16] }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x320, STACK + 8));
    }

    #[test]
    fn a_jump_out_of_the_function_ends_an_epilogue_and_one_within_does_not() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        // jmp +0x10, inside the function: the body's.
        made.put(0x130, &[0xEB, 0x10]);
        let image = made.image(BASE);
        let bytes = stack(&[0xBB, BASE + 0x320, 1, 2, 3, 4, 5, 6, 7, 8]);
        // At the `pop rbp` before the jump to another function.
        let mut r = at(BASE + 0x181);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(5)), (BASE + 0x320, STACK + 16, Ok(0xBB)));
        let bytes = stack(&[1, 2, 3, 4, 5, 0xB, 0xBB, BASE + 0x320]);
        let mut r = at(BASE + 0x130);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x320, STACK + 0x40));
    }

    #[test]
    fn large_room_is_counted_in_words_or_in_bytes() {
        let mut made = Made::new();
        let data = made.data(0, 7, 0, &[slot(7, ALLOC_LARGE, 0), word(0x20)], &[]);
        made.function(0x100..0x140, data);
        let data = made.data(0, 7, 0, &[slot(7, ALLOC_LARGE, 1), word(0x8000), word(1)], &[]);
        made.function(0x140..0x180, data);
        let image = made.image(BASE);
        let mut words = vec![0u64; 0x3002];
        (words[0x20], words[0x3000]) = (BASE + 0x150, BASE + 0x160);
        let bytes = stack(&words);
        let copy = Stack { from: STACK, bytes: &bytes };
        let mut r = at(BASE + 0x120);
        assert_eq!(step(&image, &mut r, &copy), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x150, STACK + 0x108));
        let mut r = at(BASE + 0x150);
        assert_eq!(step(&image, &mut r, &copy), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x160, STACK + 0x18008));
    }

    #[test]
    fn a_frame_register_says_where_the_frame_is() {
        // push rbp; sub rsp, 0x40; lea rbp, [rsp+0x20]; mov [rsp+0x30], rsi;
        // and the body has taken 0x100 bytes more below.
        let mut made = Made::new();
        let slots = [slot(15, SAVE_NONVOL, 6), word(6), slot(10, SET_FPREG, 0), slot(5, ALLOC_SMALL, 7), slot(1, PUSH_NONVOL, 5)];
        let data = made.data(0, 15, 5 | (2 << 4), &slots, &[]);
        made.function(0x100..0x180, data);
        // lea rsp, [rbp+0x20]; pop rbp; ret
        made.put(0x170, &[0x48, 0x8D, 0x65, 0x20, 0x5D, 0xC3]);
        let image = made.image(BASE);
        let mut words = vec![0u64; 0x2B];
        (words[0x26], words[0x28], words[0x29]) = (0x51, 0xBB, BASE + 0x150);
        let bytes = stack(&words);
        let copy = Stack { from: STACK, bytes: &bytes };
        for rip in [BASE + 0x140, BASE + 0x170] {
            let mut r = at(rip);
            r.at[5] = STACK + 0x120;
            assert_eq!(step(&image, &mut r, &copy), Ok(By::Data));
            assert_eq!((r.rip, r.rsp(), r.get(5)), (BASE + 0x150, STACK + 0x150, Ok(0xBB)));
            // (The epilogue has no instruction that brings rsi back.)
            assert_eq!(r.get(6), Ok(if rip == BASE + 0x140 { 0x51 } else { 0 }));
        }
        // In the prologue before the `lea`, the register is not the frame's.
        let bytes = stack(&[0, 0, 0, 0, 0, 0, 0, 0, 0xBB, BASE + 0x150]);
        let mut r = at(BASE + 0x105);
        r.at[5] = 0xDEAD;
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(5)), (BASE + 0x150, STACK + 0x50, Ok(0xBB)));
        // And a frame register nobody knows ends the walk.
        let mut r = at(BASE + 0x140);
        r.known &= !(1 << 5);
        assert_eq!(step(&image, &mut r, &copy), Err(Cut::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x140, STACK));
    }

    #[test]
    fn far_saves_and_saved_xmm_registers_are_stepped_over() {
        let mut made = Made::new();
        let slots = [
            slot(20, SAVE_XMM128, 6),
            word(2),
            slot(16, SAVE_XMM128_FAR, 7),
            word(0x40),
            word(0),
            slot(12, SAVE_NONVOL_FAR, 7),
            word(0x30),
            word(0),
            slot(4, ALLOC_SMALL, 8),
        ];
        let data = made.data(0, 20, 0, &slots, &[]);
        made.function(0x100..0x180, data);
        let image = made.image(BASE);
        let bytes = stack(&[0, 0, 0, 0, 0, 0, 0xD1, 0, 0, BASE + 0x150]);
        let mut r = at(BASE + 0x140);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(7)), (BASE + 0x150, STACK + 0x50, Ok(0xD1)));
    }

    #[test]
    fn a_machine_frame_holds_the_place_and_the_stack_it_came_from() {
        let mut made = Made::new();
        let data = made.data(0, 0, 0, &[slot(0, PUSH_MACHFRAME, 0)], &[]);
        made.function(0x100..0x140, data);
        let data = made.data(0, 0, 0, &[slot(0, PUSH_MACHFRAME, 1)], &[]);
        made.function(0x140..0x180, data);
        let image = made.image(BASE);
        let bytes = stack(&[BASE + 0x150, 0x33, 0x202, STACK + 0x800, 0x2B]);
        let mut r = at(BASE + 0x120);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x150, STACK + 0x800));
        // After an error code.
        let bytes = stack(&[0xE, BASE + 0x150, 0x33, 0x202, STACK + 0x800, 0x2B]);
        let mut r = at(BASE + 0x160);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x150, STACK + 0x800));
    }

    #[test]
    fn a_part_of_a_function_is_undone_with_the_function_it_is_chained_to() {
        let mut made = Made::new();
        let first = made.data(0, 6, 0, &[slot(6, ALLOC_SMALL, 4), slot(1, PUSH_NONVOL, 3)], &[]);
        made.function(0x100..0x140, first);
        let entry: Vec<u8> = [0x100u32, 0x140, first].iter().flat_map(|v| v.to_le_bytes()).collect();
        let part = made.data(CHAINED_INFO, 0, 0, &[slot(0, ALLOC_SMALL, 1)], &entry);
        made.function(0x200..0x240, part);
        // jmp back into the first part: not out of the function.
        made.put(0x201, &[0xE9]);
        made.put(0x202, &(0x120i32 - 0x206).to_le_bytes());
        let image = made.image(BASE);
        // One instruction into the part: all of the first part's prologue
        // has run all the same.
        let bytes = stack(&[0, 0, 1, 2, 3, 4, 5, 0xB, BASE + 0x150]);
        let mut r = at(BASE + 0x201);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Data));
        assert_eq!((r.rip, r.rsp(), r.get(3)), (BASE + 0x150, STACK + 0x48, Ok(0xB)));
        assert_eq!(image.function_at(BASE + 0x210), Some(BASE + 0x200..BASE + 0x240));
    }

    #[test]
    fn code_without_an_entry_returns_to_what_is_on_top() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        let image = made.image(BASE);
        let bytes = stack(&[BASE + 0x320, 5]);
        let mut r = at(BASE + 0x400);
        assert_eq!(step(&image, &mut r, &Stack { from: STACK, bytes: &bytes }), Ok(By::Leaf));
        assert_eq!((r.rip, r.rsp()), (BASE + 0x320, STACK + 8));
    }

    #[test]
    fn what_cannot_be_read_ends_the_step_and_leaves_the_registers() {
        let mut made = Made::new();
        pushes_and_room(&mut made);
        // Unwind data of a version nobody knows, and a code nobody knows.
        made.put(made.data, &[5, 0, 0, 0]);
        made.function(0x400..0x440, made.data);
        made.data += 4;
        let data = made.data(0, 0, 0, &[slot(0, 13, 0)], &[]);
        made.function(0x440..0x480, data);
        let image = made.image(BASE);
        // The copy ends inside the frame.
        let bytes = stack(&[1, 2, 3, 4, 5, 0xB, 0xBB]);
        let copy = Stack { from: STACK, bytes: &bytes };
        let mut r = at(BASE + 0x120);
        assert_eq!(step(&image, &mut r, &copy), Err(Cut::Copied));
        assert_eq!((r.rip, r.rsp(), r.get(3)), (BASE + 0x120, STACK, Ok(0)));
        for rip in [BASE + 0x420, BASE + 0x460, BASE + 0x2000] {
            let mut r = at(rip);
            assert_eq!(step(&image, &mut r, &copy), Err(Cut::Data));
        }
    }

    #[test]
    fn a_return_address_is_known_by_the_call_before_it() {
        let mut made = Made::new();
        made.put(0x100, &[0xE8, 0, 0, 0, 0]);
        made.put(0x110, &[0xFF, 0x15, 0, 0, 0, 0]);
        made.put(0x120, &[0x41, 0xFF, 0xD3]);
        made.put(0x130, &[0xFF, 0x50, 0x18]);
        let image = made.image(BASE);
        for at in [0x105, 0x116, 0x123, 0x133] {
            assert!(image.follows_call(at), "{at:#x}");
        }
        assert!(!image.follows_call(0x140) && !image.follows_call(0x104) && !image.follows_call(1));
        assert!(image.code(0x7FF) && !image.code(0x800));
    }

    /// Two images: the runtime's at `BASE` and a library of the system's.
    struct Two {
        own: Image,
        system: Image,
        /// Memory of no image where code runs.
        made: Range<u64>,
    }

    impl Space for Two {
        fn place(&mut self, address: u64) -> Place<'_> {
            if self.own.contains(address) {
                Place::Image(&self.own, Kind::Own)
            } else if self.system.contains(address) {
                Place::Image(&self.system, Kind::System)
            } else if self.made.contains(&address) {
                Place::Code
            } else {
                Place::Nothing
            }
        }

        fn own(&self) -> Option<&Image> {
            Some(&self.own)
        }
    }

    const SYSTEM: u64 = 0x7FF8_0000_0000;

    /// The runtime with two functions that take 0x28 and 8 bytes, each with
    /// a call in it; the system's library with one that waits (0x48 bytes)
    /// and one it calls (0x18 bytes).
    fn two(own: &mut Made, system: &mut Made) -> Two {
        let data = own.data(0, 4, 0, &[slot(4, ALLOC_SMALL, 4)], &[]);
        own.function(0x100..0x180, data);
        let data = own.data(0, 4, 0, &[slot(4, ALLOC_SMALL, 0)], &[]);
        own.function(0x200..0x280, data);
        own.put(0x11B, &[0xE8, 0, 0, 0, 0]);
        own.put(0x21B, &[0xE8, 0, 0, 0, 0]);
        let data = system.data(0, 4, 0, &[slot(4, ALLOC_SMALL, 2)], &[]);
        system.function(0x100..0x180, data);
        let data = system.data(0, 4, 0, &[slot(4, ALLOC_SMALL, 8)], &[]);
        system.function(0x200..0x280, data);
        Two { own: own.image(BASE), system: system.image(SYSTEM), made: 0x5000_0000..0x5000_1000 }
    }

    #[test]
    fn a_walk_keeps_the_runtimes_frames_to_the_threads_first() {
        let (mut own, mut system) = (Made::new(), Made::new());
        let mut space = two(&mut own, &mut system);
        let mut words = vec![0u64; 3];
        words.push(SYSTEM + 0x240);
        // The wait's record: two links, the address, the thread's id (and
        // what happened to lie next to it).
        words.extend([0, 0, STACK + 0x700, STACK + 0x708, 0x1234_5678, 0xAAAA_0000_0000_0321, 0, 0, 0]);
        words.push(BASE + 0x120);
        words.extend([0; 5]);
        words.push(BASE + 0x220);
        words.extend([0, 0]);
        let bytes = stack(&words);
        let copy = Stack { from: STACK, bytes: &bytes };
        let futex = Futex { code: SYSTEM + 0x200..SYSTEM + 0x280, thread: 0x321 };
        let walked = walk(&mut space, at(SYSTEM + 0x120), &copy, true, Some(&futex));
        assert_eq!(walked.frames[..3], [BASE + 0x120, BASE + 0x220, 0]);
        assert_eq!((walked.end, walked.scanned_from, walked.futex), (End::Start, NOT_SCANNED, 0x1234_5678));
        // Another thread's record is not this one's wait.
        let other = Futex { code: SYSTEM + 0x200..SYSTEM + 0x280, thread: 0x322 };
        assert_eq!(walk(&mut space, at(SYSTEM + 0x120), &copy, true, Some(&other)).futex, 0);
        // A copy that ends before the first frame says so.
        let copy = Stack { from: STACK, bytes: &bytes[..bytes.len() - 32] };
        let walked = walk(&mut space, at(SYSTEM + 0x120), &copy, false, None);
        assert_eq!((walked.frames[..2].to_vec(), walked.end), (vec![BASE + 0x120, 0], End::Copied));
    }

    #[test]
    fn a_frame_that_cannot_be_undone_leaves_the_rest_to_the_scan() {
        let (mut own, mut system) = (Made::new(), Made::new());
        let mut space = two(&mut own, &mut system);
        // The system's function returns to code made at run time, which
        // keeps more on the stack than a return address: above it lie a
        // number, a pointer into the runtime's code that follows no call,
        // one into its data, and two return addresses.
        let mut words = vec![0u64; 3];
        words.push(0x5000_0010);
        words.extend([7, BASE + 0x150, BASE + 0x900, BASE + 0x120, BASE + 0x120, 3, BASE + 0x220]);
        let bytes = stack(&words);
        let copy = Stack { from: STACK, bytes: &bytes };
        let walked = walk(&mut space, at(SYSTEM + 0x120), &copy, true, None);
        assert_eq!(walked.frames[..3], [BASE + 0x120, BASE + 0x220, 0]);
        assert_eq!((walked.end, walked.scanned_from), (End::Scanned, 0));
        // With nothing of the runtime's above, the walk is lost there.
        let bytes = stack(&[0, 0, 0, 0x5000_0010, 7, 8, 9]);
        let walked = walk(&mut space, at(SYSTEM + 0x120), &Stack { from: STACK, bytes: &bytes }, true, None);
        assert_eq!((walked.frames[0], walked.end, walked.scanned_from), (0, End::Lost, NOT_SCANNED));
        // Code made at run time that keeps only its return address is
        // walked through.
        let mut words = vec![0u64; 3];
        words.extend([0x5000_0010, BASE + 0x120, 0, 0, 0, 0, 0, 0]);
        let bytes = stack(&words);
        let walked = walk(&mut space, at(SYSTEM + 0x120), &Stack { from: STACK, bytes: &bytes }, true, None);
        assert_eq!((walked.frames[..2].to_vec(), walked.end), (vec![BASE + 0x120, 0], End::Start));
    }
}
