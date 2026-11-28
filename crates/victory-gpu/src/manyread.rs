//! A lock for a table that many threads read all the time and few change:
//! each reader takes one of [`SLOTS`] small locks, its thread's own, on a
//! cache line of its own; a writer takes them all.
//!
//! Why: the views' table (`crate::descriptor`) is read for every slot a draw
//! reads through a table, on eight translating threads at once. With one
//! `RwLock` every such read wrote the lock's one word twice, and the threads
//! passed its cache line between them: a profile of the fixed scene had the
//! lock's own instructions at a fifth of everything the runtime's code did
//! (1.3 % of all samples under `view_at` alone). Here a reader writes a word
//! no other thread writes while the table is not being changed.
//!
//! A writer pays for it: [`SLOTS`] locks taken in order, a microsecond or so
//! uncontended. `VICTORY_MANY_READ=0`: every reader takes slot 0, and a
//! writer the same one alone, which is one `RwLock` as before.

use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// The locks readers spread over.
const SLOTS: usize = 16;

#[repr(align(128))]
struct Slot(RwLock<()>);

pub(crate) struct ManyRead<T> {
    slots: [Slot; SLOTS],
    data: UnsafeCell<T>,
}

// SAFETY: the data is reached only through the guards: shared while any slot
// is held shared and no writer holds them all, alone while a writer does.
unsafe impl<T: Send + Sync> Sync for ManyRead<T> {}

fn spread() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MANY_READ").is_none_or(|v| v != "0"))
}

/// This thread's slot: threads take them in turn as they first ask.
fn slot() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static MINE: Cell<usize> = const { Cell::new(usize::MAX) };
    }
    if !spread() {
        return 0;
    }
    MINE.with(|mine| {
        if mine.get() == usize::MAX {
            mine.set(NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS);
        }
        mine.get()
    })
}

pub(crate) struct Read<'a, T> {
    data: &'a T,
    _held: RwLockReadGuard<'a, ()>,
}

impl<T> std::ops::Deref for Read<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.data
    }
}

pub(crate) struct Write<'a, T> {
    data: &'a mut T,
    _held: Vec<RwLockWriteGuard<'a, ()>>,
}

impl<T> std::ops::Deref for Write<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.data
    }
}

impl<T> std::ops::DerefMut for Write<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.data
    }
}

impl<T> ManyRead<T> {
    pub(crate) const fn new(data: T) -> ManyRead<T> {
        ManyRead { slots: [const { Slot(RwLock::new(())) }; SLOTS], data: UnsafeCell::new(data) }
    }

    /// The table, shared with other readers.
    pub(crate) fn read(&self) -> Read<'_, T> {
        let held = self.slots[slot()].0.read().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a writer holds every slot alone, this one too.
        Read { data: unsafe { &*self.data.get() }, _held: held }
    }

    /// [`ManyRead::read`] if no writer has this thread's slot now.
    pub(crate) fn try_read(&self) -> Option<Read<'_, T>> {
        let held = match self.slots[slot()].0.try_read() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        // SAFETY: as in `read`.
        Some(Read { data: unsafe { &*self.data.get() }, _held: held })
    }

    /// [`ManyRead::write`] if nobody holds any of it now.
    pub(crate) fn try_write(&self) -> Option<Write<'_, T>> {
        let most = if spread() { SLOTS } else { 1 };
        let mut held = Vec::with_capacity(most);
        for s in &self.slots[..most] {
            match s.0.try_write() {
                Ok(one) => held.push(one),
                Err(std::sync::TryLockError::Poisoned(e)) => held.push(e.into_inner()),
                // (What was taken so far is let go.)
                Err(std::sync::TryLockError::WouldBlock) => return None,
            }
        }
        // SAFETY: as in `write`.
        Some(Write { data: unsafe { &mut *self.data.get() }, _held: held })
    }

    /// The table, alone.
    pub(crate) fn write(&self) -> Write<'_, T> {
        let most = if spread() { SLOTS } else { 1 };
        // (Always in the same order: two writers cannot hold each other up.)
        let held: Vec<_> = self.slots[..most].iter().map(|s| s.0.write().unwrap_or_else(|e| e.into_inner())).collect();
        // SAFETY: every slot a reader or writer could hold is held alone.
        Write { data: unsafe { &mut *self.data.get() }, _held: held }
    }
}

#[cfg(test)]
mod tests {
    use super::ManyRead;

    /// Readers on many threads see whole changes only, and a writer's change
    /// is there for the next reader.
    #[test]
    fn readers_and_writers_take_turns() {
        static TABLE: ManyRead<(u64, u64)> = ManyRead::new((0, 0));
        let threads: Vec<_> = (0..8)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..20_000u64 {
                        if t == 0 && i % 16 == 0 {
                            let mut w = TABLE.write();
                            w.0 += 1;
                            w.1 += 1;
                        } else {
                            let r = TABLE.read();
                            assert_eq!(r.0, r.1);
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(*TABLE.read(), (1250, 1250));
    }
}
