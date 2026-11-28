//! The settings menu (`victory_settings::menu`) and the title's input.
//!
//! While the menu is open the title gets none: pads at rest, no keys. A
//! controller opens and closes it with View and Menu held together, and
//! works it with the d-pad, A, B and X; the keyboard with F9, the arrows,
//! Enter, Esc and Delete. Both are read here, at the poll of the host's
//! input, and not from the title window's messages: the title's thread may
//! not look at those for a while.
//!
//! So that the title does not see the two buttons of the combination on
//! their way down, View and Menu reach it a moment late ([`DELAY`]): if the
//! other one follows within that moment, neither does.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use victory_settings::menu::{self, Key};

use super::{A, B, DOWN, KeyState, LEFT, MENU, PADS, PadState, RIGHT, UP, VIEW, X};

const COMBINATION: u32 = VIEW | MENU;
/// How long the combination is held before it counts.
const HOLD: Duration = Duration::from_millis(300);
/// How late View and Menu reach the title.
const DELAY: Duration = Duration::from_millis(100);
/// A held direction counts again after this long, then this often.
const REPEAT: (Duration, Duration) = (Duration::from_millis(400), Duration::from_millis(120));

/// The menu's keys, each a bit of what is held: the opening key first,
/// then the four directions.
const ORDER: [Key; 8] =
    [Key::Toggle, Key::Up, Key::Down, Key::Left, Key::Right, Key::Accept, Key::Back, Key::Reset];

fn bit(key: Key) -> u32 {
    1 << ORDER.iter().position(|k| *k == key).unwrap_or(0)
}

const BUTTONS: [(u32, Key); 7] = [
    (UP, Key::Up),
    (DOWN, Key::Down),
    (LEFT, Key::Left),
    (RIGHT, Key::Right),
    (A, Key::Accept),
    (B, Key::Back),
    (X, Key::Reset),
];

/// Virtual keys: the arrows, Enter and Space, Esc and Backspace, Delete, F9.
const KEYS: [(u8, Key); 10] = [
    (0x26, Key::Up),
    (0x28, Key::Down),
    (0x25, Key::Left),
    (0x27, Key::Right),
    (0x0D, Key::Accept),
    (0x20, Key::Accept),
    (0x1B, Key::Back),
    (0x08, Key::Back),
    (0x2E, Key::Reset),
    (0x78, Key::Toggle),
];

/// View and Menu of one pad.
#[derive(Default)]
struct Combination {
    /// Since when both are down.
    both_since: Option<Instant>,
    /// It counted already, for this holding.
    counted: bool,
    /// Both were down: the title sees neither until both are up.
    hidden: bool,
    /// Changes on their way to the title: when, and the two buttons then.
    late: VecDeque<(Instant, u32)>,
    /// What the title sees now.
    passed: u32,
}

impl Combination {
    /// Takes the two buttons as they are (`raw`). What the title may see of
    /// them, and whether the combination has just been held long enough.
    fn step(&mut self, raw: u32, now: Instant) -> (u32, bool) {
        let mut counts = false;
        if raw == COMBINATION {
            self.hidden = true;
            let since = *self.both_since.get_or_insert(now);
            if !self.counted && now.duration_since(since) >= HOLD {
                self.counted = true;
                counts = true;
            }
        } else {
            self.both_since = None;
            self.counted = false;
            if raw == 0 {
                self.hidden = false;
            }
        }
        if self.hidden {
            self.late.clear();
            self.passed = 0;
            return (0, counts);
        }
        if self.late.back().map_or(self.passed, |last| last.1) != raw {
            self.late.push_back((now, raw));
        }
        while let Some(&(at, buttons)) = self.late.front()
            && now.duration_since(at) >= DELAY
        {
            self.passed = buttons;
            self.late.pop_front();
        }
        (self.passed, counts)
    }
}

/// Between the host's input and the title.
#[derive(Default)]
struct Gate {
    combinations: [Combination; PADS],
    /// The menu's keys ([`bit`]) down at the last poll, on any pad or the
    /// keyboard.
    held: u32,
    /// A direction held, and when it next counts.
    repeat: Option<(Key, Instant)>,
    /// Anything was down at the last poll, as the host has it.
    busy: bool,
    /// The menu has closed and something is still down from it.
    draining: bool,
}

impl Gate {
    /// Takes the pads and the keyboard as the host has them; View and Menu
    /// in `pads` become what the title may see. The menu's keys from them,
    /// with the menu `open` or not.
    fn keys(&mut self, pads: &mut [Option<PadState>; PADS], keys: &[KeyState], open: bool, now: Instant) -> Vec<Key> {
        let mut out = Vec::new();
        let mut all = 0;
        for (pad, combination) in pads.iter_mut().zip(&mut self.combinations) {
            let Some(pad) = pad else {
                *combination = Combination::default();
                continue;
            };
            all |= pad.buttons;
            let (passed, counts) = combination.step(pad.buttons & COMBINATION, now);
            pad.buttons = pad.buttons & !COMBINATION | passed;
            if counts {
                out.push(Key::Toggle);
            }
        }
        self.busy = all != 0 || !keys.is_empty();
        let on_pads = BUTTONS.iter().filter(|(button, _)| all & button != 0).map(|(_, key)| *key);
        let on_keys = KEYS.iter().filter(|(vk, _)| keys.iter().any(|k| k.virtual_key == *vk)).map(|(_, key)| *key);
        let down = on_pads.chain(on_keys).fold(0, |down, key| down | bit(key));
        let fresh = down & !self.held;
        self.held = down;
        if fresh & bit(Key::Toggle) != 0 && out.is_empty() {
            out.push(Key::Toggle);
        }
        if !open || !out.is_empty() {
            self.repeat = None;
            return out;
        }
        out.extend(ORDER[1..].iter().filter(|key| fresh & bit(**key) != 0));
        let direction = ORDER[1..5].iter().copied().find(|key| down & bit(*key) != 0);
        self.repeat = match (direction, self.repeat) {
            (Some(key), Some((held, at))) if held == key => {
                if now >= at {
                    out.push(key);
                    Some((key, now + REPEAT.1))
                } else {
                    Some((held, at))
                }
            }
            (Some(key), _) => Some((key, now + REPEAT.0)),
            (None, _) => None,
        };
        out
    }

    /// Whether the title gets nothing this poll: the menu is `open`, or it
    /// closed and what closed it is still down.
    fn blanks(&mut self, open: bool) -> bool {
        if open {
            self.draining = true;
        } else if !self.busy {
            self.draining = false;
        }
        self.draining
    }
}

/// The host's input as the title gets it; the menu takes its part.
pub(super) fn filter(
    mut pads: [Option<PadState>; PADS],
    mut keys: Vec<KeyState>,
) -> ([Option<PadState>; PADS], Vec<KeyState>) {
    static GATE: Mutex<Option<Gate>> = Mutex::new(None);
    let mut gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let gate = gate.get_or_insert_with(Gate::default);
    for key in gate.keys(&mut pads, &keys, menu::is_open(), Instant::now()) {
        menu::key(key);
    }
    if gate.blanks(menu::is_open()) {
        for pad in pads.iter_mut().flatten() {
            *pad = PadState::default();
        }
        keys.clear();
    }
    (pads, keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(buttons: u32) -> [Option<PadState>; PADS] {
        [Some(PadState { buttons, ..Default::default() }), None, None, None]
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// One poll: the keys for the menu and the buttons the title may see.
    fn poll(gate: &mut Gate, buttons: u32, open: bool, at: Instant) -> (Vec<Key>, u32) {
        let mut pads = pad(buttons);
        let keys = gate.keys(&mut pads, &[], open, at);
        (keys, pads[0].unwrap().buttons)
    }

    #[test]
    fn view_and_menu_held_together_toggle_once_and_stay_from_the_title() {
        let (mut gate, t) = (Gate::default(), Instant::now());
        // Menu first, View 16 ms later: the title has seen neither
        assert_eq!(poll(&mut gate, MENU, false, t), (vec![], 0));
        assert_eq!(poll(&mut gate, MENU | VIEW, false, t + ms(16)), (vec![], 0));
        assert_eq!(poll(&mut gate, MENU | VIEW | A, false, t + ms(200)), (vec![], A));
        assert_eq!(poll(&mut gate, MENU | VIEW, false, t + ms(320)), (vec![Key::Toggle], 0));
        assert_eq!(poll(&mut gate, MENU | VIEW, true, t + ms(900)), (vec![], 0), "once a holding");
        // one let go, then the other: still nothing for the title
        assert_eq!(poll(&mut gate, VIEW, true, t + ms(1000)), (vec![], 0));
        assert_eq!(poll(&mut gate, VIEW, true, t + ms(1500)), (vec![], 0));
        assert_eq!(poll(&mut gate, 0, true, t + ms(1600)), (vec![], 0));
        // and again, to close
        assert_eq!(poll(&mut gate, MENU | VIEW, true, t + ms(2000)), (vec![], 0));
        assert_eq!(poll(&mut gate, MENU | VIEW, true, t + ms(2300)), (vec![Key::Toggle], 0));
    }

    #[test]
    fn view_or_menu_alone_reaches_the_title_a_moment_late() {
        let (mut gate, t) = (Gate::default(), Instant::now());
        assert_eq!(poll(&mut gate, MENU | B, false, t).1, B, "other buttons at once");
        assert_eq!(poll(&mut gate, MENU, false, t + ms(50)).1, 0);
        assert_eq!(poll(&mut gate, MENU, false, t + ms(100)).1, MENU);
        // a tap shorter than the delay is as long for the title as it was
        assert_eq!(poll(&mut gate, 0, false, t + ms(120)).1, MENU);
        assert_eq!(poll(&mut gate, VIEW, false, t + ms(140)).1, MENU);
        assert_eq!(poll(&mut gate, 0, false, t + ms(160)).1, MENU);
        assert_eq!(poll(&mut gate, 0, false, t + ms(220)).1, 0);
        assert_eq!(poll(&mut gate, 0, false, t + ms(240)).1, VIEW);
        assert_eq!(poll(&mut gate, 0, false, t + ms(260)).1, 0);
    }

    #[test]
    fn the_pad_works_an_open_menu_and_a_held_direction_repeats() {
        let (mut gate, t) = (Gate::default(), Instant::now());
        // held before the menu opened: not a press in it
        assert_eq!(poll(&mut gate, A, false, t).0, vec![]);
        assert_eq!(poll(&mut gate, A, true, t + ms(8)).0, vec![]);
        assert_eq!(poll(&mut gate, 0, true, t + ms(16)).0, vec![]);
        assert_eq!(poll(&mut gate, A | X, true, t + ms(24)).0, vec![Key::Accept, Key::Reset]);
        assert_eq!(poll(&mut gate, B, true, t + ms(32)).0, vec![Key::Back]);
        assert_eq!(poll(&mut gate, DOWN, true, t + ms(100)).0, vec![Key::Down]);
        assert_eq!(poll(&mut gate, DOWN, true, t + ms(400)).0, vec![]);
        assert_eq!(poll(&mut gate, DOWN, true, t + ms(500)).0, vec![Key::Down]);
        assert_eq!(poll(&mut gate, DOWN, true, t + ms(560)).0, vec![]);
        assert_eq!(poll(&mut gate, DOWN, true, t + ms(620)).0, vec![Key::Down]);
        assert_eq!(poll(&mut gate, 0, true, t + ms(700)).0, vec![]);
        assert_eq!(poll(&mut gate, RIGHT, true, t + ms(710)).0, vec![Key::Right]);
        // closed: the pad is the title's again
        assert_eq!(poll(&mut gate, DOWN | A, false, t + ms(900)), (vec![], DOWN | A));
    }

    #[test]
    fn the_keyboard_opens_and_works_the_menu() {
        let (mut gate, t) = (Gate::default(), Instant::now());
        let mut poll = |vks: &[u8], open: bool, at: u64| {
            let keys: Vec<KeyState> = vks.iter().map(|vk| KeyState { virtual_key: *vk, ..Default::default() }).collect();
            gate.keys(&mut pad(0), &keys, open, t + ms(at))
        };
        assert_eq!(poll(&[0x78], false, 0), vec![Key::Toggle]);
        assert_eq!(poll(&[0x78], true, 8), vec![], "a held F9 opens it once");
        assert_eq!(poll(&[], true, 16), vec![]);
        assert_eq!(poll(&[0x28], true, 24), vec![Key::Down]);
        assert_eq!(poll(&[0x28], true, 430), vec![Key::Down], "a held arrow repeats");
        assert_eq!(poll(&[b'W', 0x0D], true, 500), vec![Key::Accept]);
        assert_eq!(poll(&[0x2E], true, 510), vec![Key::Reset]);
        assert_eq!(poll(&[0x1B], true, 520), vec![Key::Back]);
        assert_eq!(poll(&[0x28, 0x0D], false, 600), vec![], "closed: the title's keys");
        assert_eq!(poll(&[0x78], false, 700), vec![Key::Toggle]);
    }

    #[test]
    fn the_title_gets_nothing_until_what_closed_the_menu_is_let_go() {
        let (mut gate, t) = (Gate::default(), Instant::now());
        poll(&mut gate, 0, false, t);
        assert!(!gate.blanks(false));
        poll(&mut gate, 0, true, t);
        assert!(gate.blanks(true));
        // B closed it and is still down; so is a key
        poll(&mut gate, B, false, t + ms(8));
        assert!(gate.blanks(false));
        let key = KeyState { virtual_key: 0x1B, ..Default::default() };
        gate.keys(&mut pad(0), &[key], false, t + ms(16));
        assert!(gate.blanks(false));
        poll(&mut gate, 0, false, t + ms(24));
        assert!(!gate.blanks(false));
        poll(&mut gate, B, false, t + ms(32));
        assert!(!gate.blanks(false), "a new press is the title's");
    }
}
