//! Diagnostics: test writes into the title's settings collection and its
//! globals, in timed phases of one run (`VICTORY_TKNOB_SEQ`), each phase's
//! frame times and draws logged: how a candidate for [`crate::titleknobs`]
//! is tried before it becomes a setting (GTA VI Series X 1.0.2.1).

use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy)]
enum T {
    F,
    I,
    B,
}

fn readable(at: usize, len: usize) -> bool {
    at != 0 && crate::texture::committed(at as *const u8, len)
}

use crate::titleknobs::manager;

/// One write of a test phase: where (a collection field or an image offset),
/// its type and value.
#[derive(Clone)]
struct Poke {
    collection: bool,
    at: usize,
    t: T,
    bits: u32,
}

struct Seq {
    seconds: f64,
    /// (name, writes); an empty list is the title as it is.
    phases: Vec<(String, Vec<Poke>)>,
}

fn parse_seq(text: &str) -> Option<Seq> {
    let mut parts = text.split('|').map(str::trim);
    let seconds = parts.next()?.parse::<f64>().ok().filter(|s| *s >= 2.0)?;
    let mut phases = Vec::new();
    for part in parts.filter(|p| !p.is_empty()) {
        let (name, list) = part.split_once(':').unwrap_or((part, ""));
        let mut pokes = Vec::new();
        for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let (at, v) = item.split_once('=')?;
            let collection = match at.as_bytes().first()? {
                b'c' => true,
                b'g' => false,
                _ => return None,
            };
            let at = usize::from_str_radix(&at[1..], 16).ok()?;
            if v.len() < 2 || (collection && at + 4 > 0x2a8) {
                return None;
            }
            let (t, v) = v.split_at(1);
            let (t, bits) = match t {
                "f" => (T::F, v.parse::<f32>().ok()?.to_bits()),
                "i" => (T::I, v.parse::<i32>().ok()? as u32),
                "b" => (T::B, u32::from(v.parse::<u8>().ok()?)),
                _ => return None,
            };
            pokes.push(Poke { collection, at, t, bits });
        }
        phases.push((name.to_string(), pokes));
    }
    (!phases.is_empty()).then_some(Seq { seconds, phases })
}

struct Run {
    /// The phase under way (phases.len(): done).
    phase: usize,
    began: std::time::Instant,
    last: std::time::Instant,
    drawn: u64,
    frames: Vec<f32>,
    draws: u64,
    /// What the phase's places held before it.
    before: Vec<u32>,
    /// Frames in the world in a row, before the first phase.
    world: u32,
    started: bool,
}

fn place(m: usize, base: usize, p: &Poke) -> usize {
    if p.collection { m + 0xc98 + p.at } else { base + p.at }
}

fn read_bits(at: usize, t: T) -> u32 {
    // SAFETY: committed memory of the title (checked by the caller).
    unsafe {
        match t {
            T::F | T::I => std::ptr::read_volatile(at as *const u32),
            T::B => u32::from(std::ptr::read_volatile(at as *const u8)),
        }
    }
}

fn write_bits(at: usize, t: T, bits: u32) {
    // SAFETY: as above.
    unsafe {
        match t {
            T::F | T::I => std::ptr::write_volatile(at as *mut u32, bits),
            T::B => std::ptr::write_volatile(at as *mut u8, bits as u8),
        }
    }
}

fn text(t: T, bits: u32) -> String {
    match t {
        T::F => format!("{}", f32::from_bits(bits)),
        T::I => format!("{}", bits as i32),
        T::B => format!("{}", bits as u8),
    }
}

/// `VICTORY_TKNOB_SEQ=<seconds>|<name>:<write>,<write>|<name>:...`: test
/// phases one after another once the world is drawn (over 3000 draws a frame
/// over 150 presents), each `seconds` long. A write is `c<offset>=<t><value>`
/// (a collection field) or `g<offset>=<t><value>` (an image offset), offsets
/// in hex, `t` one of `f`, `i`, `b` (float, whole number, byte). The writes are made every
/// frame of the phase and what was there is put back at its end; each
/// phase's frame times and draws are logged (its first second left out).
pub(crate) fn seq() {
    static SEQ: std::sync::OnceLock<Option<Seq>> = std::sync::OnceLock::new();
    static RUN: std::sync::Mutex<Option<Run>> = std::sync::Mutex::new(None);
    let Some(seq) = SEQ
        .get_or_init(|| {
            let text = std::env::var("VICTORY_TKNOB_SEQ").ok()?;
            let seq = parse_seq(&text);
            tracing::info!("tknobseq asked: {} phases", seq.as_ref().map_or(0, |s| s.phases.len()));
            seq
        })
        .as_ref()
    else {
        return;
    };
    let base = crate::TITLE_IMAGE.load(Relaxed);
    let m = manager();
    if base == 0 || m == 0 {
        return;
    }
    let now = std::time::Instant::now();
    let drawn = crate::draw::drawn();
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let r = run.get_or_insert_with(|| Run {
        phase: 0,
        began: now,
        last: now,
        drawn,
        frames: Vec::new(),
        draws: 0,
        before: Vec::new(),
        world: 0,
        started: false,
    });
    if r.phase >= seq.phases.len() {
        return;
    }
    let frame_draws = drawn.saturating_sub(r.drawn);
    let begin = |r: &mut Run| {
        let (name, pokes) = &seq.phases[r.phase];
        r.before = pokes.iter().map(|p| { let at = place(m, base, p); if readable(at, 4) { read_bits(at, p.t) } else { 0 } }).collect();
        let was: Vec<String> = pokes.iter().zip(&r.before).map(|(p, b)| format!("{}{:x} {}->{}", if p.collection { 'c' } else { 'g' }, p.at, text(p.t, *b), text(p.t, p.bits))).collect();
        tracing::info!("tknobseq begin {} {name}: {}", r.phase, was.join(", "));
        (r.began, r.draws) = (now, 0);
        r.frames.clear();
    };
    if !r.started {
        // (Draws are counted as lists are recorded, not per present: the
        // mean of 150 presents.)
        r.world += 1;
        if r.world < 150 {
            return;
        }
        let mean = frame_draws / 150;
        r.world = 0;
        (r.last, r.drawn) = (now, drawn);
        tracing::info!("tknobseq waiting: {mean} draws a frame");
        if mean < 3000 {
            return;
        }
        r.started = true;
        begin(r);
    }
    if (now - r.began).as_secs_f64() > 1.0 {
        r.frames.push((now - r.last).as_secs_f32() * 1000.0);
        r.draws += frame_draws;
    }
    (r.last, r.drawn) = (now, drawn);
    let (name, pokes) = &seq.phases[r.phase];
    if (now - r.began).as_secs_f64() < seq.seconds {
        for p in pokes {
            let at = place(m, base, p);
            if readable(at, 4) && read_bits(at, p.t) != p.bits {
                write_bits(at, p.t, p.bits);
            }
        }
        return;
    }
    // The phase ends: what the places hold now (the title may have written
    // them), then what was there before.
    let held: Vec<String> = pokes.iter().map(|p| { let at = place(m, base, p); text(p.t, if readable(at, 4) { read_bits(at, p.t) } else { 0 }) }).collect();
    for (p, b) in pokes.iter().zip(&r.before) {
        let at = place(m, base, p);
        if readable(at, 4) {
            write_bits(at, p.t, *b);
        }
    }
    let n = r.frames.len().max(1);
    let mean = r.frames.iter().sum::<f32>() / n as f32;
    r.frames.sort_by(f32::total_cmp);
    let median = r.frames.get(n / 2).copied().unwrap_or(0.0);
    tracing::info!(
        "tknobseq end {} {name}: {} frames, mean {mean:.2} ms, median {median:.2}, {:.0} draws a frame; held [{}]",
        r.phase,
        r.frames.len(),
        r.draws as f64 / n as f64,
        held.join(" ")
    );
    r.phase += 1;
    if r.phase < seq.phases.len() {
        begin(r);
    } else {
        tracing::info!("tknobseq done");
    }
}
