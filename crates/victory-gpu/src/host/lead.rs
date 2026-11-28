//! How far the title may run ahead of the card while the card reads title
//! memory in place (renderer ports 1 and 5, `crate::port`,
//! `crate::port_cbv`; unified memory, `crate::inplace`).
//!
//! What goes wrong without it: the title keeps per-frame data (the ring of
//! constants in its 174 MB graphics buffer: bone matrices, blend weights,
//! the constant buffers of its draws) in memory it writes again a frame or
//! two later. It does not wait on its fences for that (the fence line,
//! [`super::signals`]: no wait without an event, no event asked for at a
//! value not reached); on the console its frame pacing keeps it close
//! enough to the card. Here it is paced by our frame clock (`crate::frame`,
//! a timer) and by the line of submissions (`crate::queue::behind`: a
//! present returns once the frame before is prepared), and nothing holds
//! it back from the card: the frame's last fence signal was set 110-124 ms
//! after the title's present call at 61-67 ms a frame, so the card ran
//! frame N while the title wrote frame N + 2.
//!
//! With copies that was harmless: what a submission reads of title memory
//! was taken when it was prepared (constants filled into upload memory,
//! changed ranges sent up to a host copy), and the frame before is prepared
//! by the time the present returns. Read in place, the card reads what is
//! there when it runs, which is after the title wrote the next frames into
//! the same ring: skinned meshes took other matrices and their triangles
//! stretched across the screen.
//!
//! What is done: when the title's present `N` returns, the card has run
//! everything sent up to the present `N - lead` ([`lead`], 1 by default):
//! what copies guaranteed for their snapshot (the frame before prepared),
//! the card gives for its reads. Only while anything is in place; the wait
//! is for the card, not for the landing (in place nothing is copied back).
//!
//! `VICTORY_INPLACE_LEAD=ring` ([`ring`]): the same bound, asked for at the
//! title's first write into renderer port 1's heap after its present
//! instead of at the present itself.

use super::*;

pub(crate) mod ring;

/// What `VICTORY_INPLACE_LEAD` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// `off`: no bound.
    Off,
    /// A number: the present waits for the card to run the frame this many
    /// presents before.
    Frames(u64),
    /// `ring`: as 1, waited for at the title's first write into port 1's
    /// heap after the present ([`ring`]).
    Ring,
}

/// `VICTORY_INPLACE_LEAD`: presents the card may be behind the title's
/// present call while title memory is read in place: 1 (the default: when
/// present `N` returns, frame `N - 1` has run on the card, as copies had it
/// prepared), 0 (frame `N` itself), 2 or more (looser); `ring` (or `guard`):
/// as 1, but the present returns at once and the title waits, if at all, at
/// its first write into renderer port 1's heap ([`ring`]); `off`: no bound,
/// as before (and the stretched meshes with renderer ports 1 and 5).
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| parse_mode(std::env::var("VICTORY_INPLACE_LEAD").ok().as_deref()))
}

fn parse_mode(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("off" | "none") => Mode::Off,
        Some("ring" | "guard") => Mode::Ring,
        Some(n) => Mode::Frames(n.parse::<u64>().map_or(1, |n| n.min(8))),
        None => Mode::Frames(1),
    }
}

/// The frames of [`mode`] (the ring lead's are 1).
fn lead() -> Option<u64> {
    match mode() {
        Mode::Off => None,
        Mode::Frames(n) => Some(n),
        Mode::Ring => Some(1),
    }
}

/// Frames recorded ([`frame_sent`]): the highest one, and by frame (the
/// last [`RING`]) the frame and the host fence's value behind what was
/// sent with it.
const RING: usize = 16;
struct Sent {
    highest: u64,
    values: [(u64, u64); RING],
}
static SENT: Mutex<Sent> = Mutex::new(Sent { highest: 0, values: [(0, 0); RING] });
static SENT_MOVED: std::sync::Condvar = std::sync::Condvar::new();

/// Since the last frame-rate line: presents that waited for the card, the
/// microseconds they waited; waits given up (no recording of the frame, or
/// the card not there in time).
static STATS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The present of title frame `frame` (`crate::queue`'s count) has been given
/// to the host, and with it everything given before it: the value of the
/// host's fence behind the last flight sent is the frame's.
pub(crate) fn frame_sent(frame: u64) {
    if lead().is_none() {
        return;
    }
    // (Not late: every submission was waited for, the value is reached.)
    let value = super::line().target;
    let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    sent.values[frame as usize % RING] = (frame, value);
    sent.highest = sent.highest.max(frame);
    drop(sent);
    SENT_MOVED.notify_all();
}

/// The title's present of frame `frame` returns: while anything of title
/// memory is in place, first the card runs what was sent up to the present
/// [`lead`] frames before.
pub(crate) fn bound(frame: u64) {
    let Some(lead) = lead() else {
        if crate::title_memory::backend().any_in_place() {
            said_off();
        }
        return;
    };
    if mode() == Mode::Ring {
        ring::bound(frame);
        return;
    }
    if !crate::title_memory::backend().any_in_place() {
        return;
    }
    said(lead);
    let Some(want) = frame.checked_sub(lead).filter(|&f| f > 0) else {
        return;
    };
    let began = std::time::Instant::now();
    let Some(value) = sent_value(want) else { return };
    match wait_card(value, "a present waits for the card (title memory in place)") {
        Ok(false) => {}
        Ok(true) => {
            STATS[0].fetch_add(1, Ordering::Relaxed);
            STATS[1].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        Err(why) => given_up(want, why),
    }
}

/// The host fence's value behind what was sent with the present of frame
/// `want`, once that present has been given to the host (`None`: not in
/// time, or not known).
fn sent_value(want: u64) -> Option<u64> {
    let began = std::time::Instant::now();
    // The frame's present may still be in the line of submissions (only with
    // `VICTORY_SUBMIT_FRAMES` above 1): until it has been given to the host.
    let deadline = began + std::time::Duration::from_secs(1);
    let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    while sent.highest < want {
        let now = std::time::Instant::now();
        if now >= deadline {
            drop(sent);
            given_up(want, "its present was not given to the host in time");
            return None;
        }
        sent = SENT_MOVED.wait_timeout(sent, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
    }
    match sent.values[want as usize % RING] {
        (f, value) if f == want => Some(value),
        // Not recorded (a present that did not reach the host): the
        // newest before it is what is known.
        _ => sent.values.iter().filter(|(f, _)| *f <= want && *f > 0).max_by_key(|(f, _)| *f).map(|&(_, value)| value),
    }
}

/// The value the host's fence has reached.
fn completed() -> u64 {
    // SAFETY: a plain query.
    host().map_or(u64::MAX, |host| unsafe { host.fence.GetCompletedValue() })
}

/// Waits until the host's fence reaches `value` (sent to the host: the card
/// gets there on its own, whatever any thread of ours does), at most 2 s.
/// `Ok(false)`: it was there already; `Ok(true)`: it got there; `Err`: why
/// not.
fn wait_card(value: u64, span: &'static str) -> Result<bool, &'static str> {
    let Some(host) = host() else { return Ok(false) };
    // SAFETY: a plain query.
    if unsafe { host.fence.GetCompletedValue() } >= value {
        return Ok(false);
    }
    let _waiting = crate::timeline::span(span);
    // SAFETY: a plain event of our own, closed below.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return Err("no event");
    };
    // SAFETY: the host's fence and our event.
    let reached = unsafe {
        host.fence.SetEventOnCompletion(value, event).is_ok()
            && WaitForSingleObject(event, 2000) == windows::Win32::Foundation::WAIT_OBJECT_0
    };
    // SAFETY: our event, nothing waits on it any more.
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(event);
    }
    // SAFETY: a plain query.
    if !reached && unsafe { host.fence.GetCompletedValue() } < value {
        return Err("the card did not get there within 2 s");
    }
    Ok(true)
}

fn given_up(frame: u64, why: &str) {
    let n = STATS[2].fetch_add(1, Ordering::Relaxed);
    if n < 4 || n.is_power_of_two() {
        tracing::warn!(frame, why, "title memory in place: a present goes on without the card having run the frame it may write over");
    }
}

/// Said once, the first time title memory is in place at a present.
fn said(lead: u64) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            lead,
            "title memory is read in place: a present returns once the card has run the frame this many presents before \
             (VICTORY_INPLACE_LEAD; the title rewrites its per-frame data without waiting on fences)"
        );
    });
}

/// Said once, at the first present, if the bound is off.
fn said_off() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "VICTORY_INPLACE_LEAD=off: with title memory in place the title may write the next frames' data while the card \
             still reads it (stretched meshes with renderer ports 1 and 5)"
        );
    });
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if mode() == Mode::Ring {
        ring::line(frames);
        return;
    }
    if lead().is_none() || !crate::title_memory::backend().any_in_place() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64).collect();
    tracing::info!(
        "title memory in place, per frame: {:.2} presents waited for the card to run the frame {} before ({:.1} ms a frame, \
         VICTORY_INPLACE_LEAD), {:.2} gave up",
        s[0] / frames,
        lead().unwrap_or(0),
        s[1] / 1000.0 / frames,
        s[2] / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_numbers_off_and_ring() {
        assert_eq!(parse_mode(None), Mode::Frames(1));
        assert_eq!(parse_mode(Some("0")), Mode::Frames(0));
        assert_eq!(parse_mode(Some(" 2 ")), Mode::Frames(2));
        assert_eq!(parse_mode(Some("99")), Mode::Frames(8));
        assert_eq!(parse_mode(Some("off")), Mode::Off);
        assert_eq!(parse_mode(Some("ring")), Mode::Ring);
        assert_eq!(parse_mode(Some("guard")), Mode::Ring);
        assert_eq!(parse_mode(Some("what")), Mode::Frames(1));
    }
}
