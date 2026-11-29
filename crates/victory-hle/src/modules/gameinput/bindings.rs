//! Mouse and keyboard bindings: which keys and mouse buttons press which
//! buttons of the stand-in pad, and which keys capture and free the mouse.
//!
//! The file format is the one of the vibr fork's `VICTORY_MNK_BINDINGS`
//! (`Input = key, key`, from ItsMK1/VIctory-MnK-patches), with more key names,
//! left/right modifiers, keys for the right stick (`Look*`) and the mouse keys
//! (`ToggleMouse`, `ReleaseMouse`). [`DEFAULT`] is the built-in layout (the
//! PC-style table from the Belobug fork); `mouse_bindings` names a file of
//! one's own, read again when it changes ([`current`]).
//!
//! Also the test hook `VICTORY_MNK_TEST` ([`Script`]): inputs held for given
//! seconds of the run, the mouse moved by given pixels, with or without focus.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// The built-in layout, also written to a named bindings file that is not there yet.
pub(super) const DEFAULT: &str = include_str!("bindings.ini");

/// The mouse buttons: left, right, middle, back, forward.
pub(super) const MOUSE_BUTTONS: usize = 5;

/// A key (virtual key, left/right modifiers as `Host::keys` reports them) or a mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Input {
    Key(u8),
    Mouse(u8),
}

const BUTTONS: &[(&str, u32)] = &[
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("LB", LEFT_SHOULDER),
    ("RB", RIGHT_SHOULDER),
    ("LS", LEFT_STICK),
    ("RS", RIGHT_STICK),
    ("Menu", MENU),
    ("View", VIEW),
    ("DpadUp", UP),
    ("DpadDown", DOWN),
    ("DpadLeft", LEFT),
    ("DpadRight", RIGHT),
];

/// The pad's analogue inputs a key holds fully.
const AXES: [&str; 10] = [
    "LT",
    "RT",
    "MoveLeft",
    "MoveRight",
    "MoveDown",
    "MoveUp",
    "LookLeft",
    "LookRight",
    "LookDown",
    "LookUp",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Bindings {
    buttons: Vec<(Input, u32)>,
    axes: [Vec<Input>; 10],
    /// Captures the mouse, or frees it.
    pub(super) toggle: Vec<Input>,
    /// Frees the mouse (the title's pause menu and map want the cursor).
    pub(super) release: Vec<Input>,
}

/// The named keys besides letters, digits, F-keys and `0x..` codes.
const NAMES: &[(&str, &[u8])] = &[
    ("ESC", &[0x1B]),
    ("ESCAPE", &[0x1B]),
    ("ENTER", &[0x0D]),
    ("RETURN", &[0x0D]),
    ("TAB", &[0x09]),
    ("SPACE", &[0x20]),
    ("BACKSPACE", &[0x08]),
    ("BACK", &[0x08]),
    // `Host::keys` reports the left and right keys, never the generic ones
    ("SHIFT", &[0xA0, 0xA1]),
    ("LSHIFT", &[0xA0]),
    ("RSHIFT", &[0xA1]),
    ("CTRL", &[0xA2, 0xA3]),
    ("CONTROL", &[0xA2, 0xA3]),
    ("LCTRL", &[0xA2]),
    ("RCTRL", &[0xA3]),
    ("ALT", &[0xA4, 0xA5]),
    ("LALT", &[0xA4]),
    ("RALT", &[0xA5]),
    ("CAPSLOCK", &[0x14]),
    ("CAPS", &[0x14]),
    ("LEFT", &[0x25]),
    ("UP", &[0x26]),
    ("RIGHT", &[0x27]),
    ("DOWN", &[0x28]),
    ("INSERT", &[0x2D]),
    ("DELETE", &[0x2E]),
    ("DEL", &[0x2E]),
    ("HOME", &[0x24]),
    ("END", &[0x23]),
    ("PAGEUP", &[0x21]),
    ("PGUP", &[0x21]),
    ("PAGEDOWN", &[0x22]),
    ("PGDN", &[0x22]),
    ("BACKTICK", &[0xC0]),
    ("TILDE", &[0xC0]),
    ("GRAVE", &[0xC0]),
    ("MINUS", &[0xBD]),
    ("EQUALS", &[0xBB]),
    ("LBRACKET", &[0xDB]),
    ("RBRACKET", &[0xDD]),
    ("SEMICOLON", &[0xBA]),
    ("QUOTE", &[0xDE]),
    ("COMMA", &[0xBC]),
    ("PERIOD", &[0xBE]),
    ("SLASH", &[0xBF]),
    ("BACKSLASH", &[0xDC]),
];

/// The inputs a key name stands for (two for a generic modifier).
pub(super) fn inputs(name: &str) -> Option<Vec<Input>> {
    let name = name.trim().to_ascii_uppercase();
    let one = |vk: u8| Some(vec![Input::Key(vk)]);
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() {
        return one(name.as_bytes()[0]);
    }
    if let Some(n) = name.strip_prefix("MOUSE") {
        return match n.parse::<u8>() {
            Ok(n @ 1..=5) => Some(vec![Input::Mouse(n - 1)]),
            _ => None,
        };
    }
    if let Some(n) = name.strip_prefix("NUMPAD") {
        return match n.parse::<u8>() {
            Ok(n @ 0..=9) => one(0x60 + n),
            _ => None,
        };
    }
    if let Some(n) = name.strip_prefix('F')
        && let Ok(n @ 1..=24) = n.parse::<u8>()
    {
        return one(0x6F + n);
    }
    if let Some(hex) = name.strip_prefix("0X") {
        let vk = u8::from_str_radix(hex, 16)
            .ok()
            .filter(|v| *v > 0 && *v < 255)?;
        return Some(match vk {
            // the mouse buttons and the generic modifiers, as above
            0x01 | 0x02 => vec![Input::Mouse(vk - 1)],
            0x04..=0x06 => vec![Input::Mouse(vk - 2)],
            0x10 => vec![Input::Key(0xA0), Input::Key(0xA1)],
            0x11 => vec![Input::Key(0xA2), Input::Key(0xA3)],
            0x12 => vec![Input::Key(0xA4), Input::Key(0xA5)],
            _ => vec![Input::Key(vk)],
        });
    }
    NAMES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, vks)| vks.iter().map(|&vk| Input::Key(vk)).collect())
}

/// The bindings in `text`, or the first line that is none.
pub(super) fn parse(text: &str) -> Result<Bindings, String> {
    let mut b = Bindings::default();
    for (i, line) in text.lines().enumerate() {
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let err = || format!("line {}: {line}", i + 1);
        let (out, keys) = line.split_once('=').ok_or_else(err)?;
        let out = out.trim();
        // the vibr fork's sensitivity: the `mouse_sensitivity` setting now
        if out.eq_ignore_ascii_case("Sensitivity") {
            continue;
        }
        let mut list = Vec::new();
        for key in keys.split(',').filter(|k| !k.trim().is_empty()) {
            list.extend(inputs(key).ok_or_else(err)?);
        }
        let is = |name: &str| name.eq_ignore_ascii_case(out);
        if let Some(&(_, bit)) = BUTTONS.iter().find(|(name, _)| is(name)) {
            b.buttons.extend(list.into_iter().map(|k| (k, bit)));
        } else if let Some(at) = AXES.iter().position(|name| is(name)) {
            b.axes[at].extend(list);
        } else if is("ToggleMouse") {
            b.toggle.extend(list);
        } else if is("ReleaseMouse") {
            b.release.extend(list);
        } else {
            return Err(err());
        }
    }
    Ok(b)
}

/// What is held: keys (virtual keys) and mouse buttons.
#[derive(Clone, Copy)]
pub(super) struct Held<'a> {
    pub(super) keys: &'a [u8],
    pub(super) mouse: [bool; MOUSE_BUTTONS],
}

impl Held<'_> {
    pub(super) fn any(&self, inputs: &[Input]) -> bool {
        inputs.iter().any(|i| match *i {
            Input::Key(vk) => self.keys.contains(&vk),
            Input::Mouse(n) => self.mouse[usize::from(n)],
        })
    }
}

impl Bindings {
    /// The pad that `held` presses.
    pub(super) fn pad(&self, held: Held) -> PadState {
        let axis = |at: usize| f32::from(u8::from(held.any(&self.axes[at])));
        PadState {
            buttons: self
                .buttons
                .iter()
                .filter(|(input, _)| held.any(std::slice::from_ref(input)))
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: axis(0),
            right_trigger: axis(1),
            left_x: axis(3) - axis(2),
            left_y: axis(5) - axis(4),
            right_x: axis(7) - axis(6),
            right_y: axis(9) - axis(8),
        }
    }

    /// Whether any binding uses mouse button `n`.
    #[cfg(test)]
    fn uses_mouse(&self, n: usize) -> bool {
        let is = |i: &Input| *i == Input::Mouse(n as u8);
        self.buttons.iter().any(|(i, _)| is(i)) || self.axes.iter().flatten().any(is)
    }
}

/// The built-in bindings.
pub(super) fn default() -> Arc<Bindings> {
    static DEFAULT_BINDINGS: std::sync::LazyLock<Arc<Bindings>> =
        std::sync::LazyLock::new(|| Arc::new(parse(DEFAULT).expect("the built-in bindings parse")));
    Arc::clone(&DEFAULT_BINDINGS)
}

/// The file the `mouse_bindings` setting (`VICTORY_MNK_BINDINGS`) names: `None` for the
/// built-in layout (`default` or nothing); a relative path is in the data folder.
pub(super) fn file_of(setting: Option<&str>, folder: Option<PathBuf>) -> Option<PathBuf> {
    let text = setting?.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    if text.is_empty() || text.eq_ignore_ascii_case("default") {
        return None;
    }
    let path = PathBuf::from(text);
    // (a Windows path from a Linux test is relative to `Path`; `C:\` counts as absolute here)
    let absolute =
        path.is_absolute() || text.as_bytes().get(1) == Some(&b':') || text.starts_with('\\');
    Some(match folder {
        Some(folder) if !absolute => folder.join(path),
        _ => path,
    })
}

struct Loaded {
    file: Option<PathBuf>,
    stamp: Option<SystemTime>,
    checked: Instant,
    bindings: Arc<Bindings>,
}

/// How often the setting and the file's time are looked at again.
const RECHECK: Duration = Duration::from_secs(1);

/// The bindings now: the named file's (read again when the setting or the file changes; a
/// file that does not read keeps the ones before, the built-in at first), else the built-in.
/// A named file that is not there is written with the built-in layout, to edit.
pub(super) fn current() -> Arc<Bindings> {
    static NOW: Mutex<Option<Loaded>> = Mutex::new(None);
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = now.as_ref()
        && l.checked.elapsed() < RECHECK
    {
        return Arc::clone(&l.bindings);
    }
    let setting = victory_settings::var("VICTORY_MNK_BINDINGS");
    let file = file_of(setting.as_deref(), victory_settings::folder());
    let stamp = file
        .as_ref()
        .and_then(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok());
    if let Some(l) = now.as_mut()
        && l.file == file
        && l.stamp == stamp
    {
        l.checked = Instant::now();
        return Arc::clone(&l.bindings);
    }
    let before = now
        .as_ref()
        .map_or_else(default, |l| Arc::clone(&l.bindings));
    let (bindings, stamp) = match &file {
        None => {
            if now.is_some() {
                tracing::info!("mouse and keyboard: the built-in bindings");
            }
            (default(), None)
        }
        Some(f) if stamp.is_none() => {
            match std::fs::write(f, DEFAULT) {
                Ok(()) => {
                    tracing::info!(file = %f.display(), "mouse and keyboard: bindings file written with the defaults")
                }
                Err(e) => {
                    tracing::warn!(file = %f.display(), %e, "mouse and keyboard: bindings file not found nor written; the built-in bindings")
                }
            }
            let stamp = std::fs::metadata(f).and_then(|m| m.modified()).ok();
            (default(), stamp)
        }
        Some(f) => match std::fs::read_to_string(f)
            .map_err(|e| e.to_string())
            .and_then(|t| parse(&t))
        {
            Ok(b) => {
                tracing::info!(file = %f.display(), "mouse and keyboard: bindings read");
                (Arc::new(b), stamp)
            }
            Err(e) => {
                tracing::warn!(file = %f.display(), "mouse and keyboard: bindings not read ({e}); the ones before kept");
                (before, stamp)
            }
        },
    };
    *now = Some(Loaded {
        file,
        stamp,
        checked: Instant::now(),
        bindings: Arc::clone(&bindings),
    });
    bindings
}

/// One step of the test hook: an input held, or the mouse moved this many pixels a poll.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Inject {
    Input(Input),
    Look(i32, i32),
}

/// `VICTORY_MNK_TEST=<from>-<to>:<what>,...` (seconds from input's start): `<what>` a key or
/// mouse button name as in the bindings file, or `Look=<dx>/<dy>` (pixels a poll, the cursor
/// as if it moved that much). Applied with or without focus, and each reading of the pad that
/// changes is logged while the hook is set.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Script(Vec<(Duration, Duration, Inject)>);

/// What the hook holds at one moment.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Injected {
    pub(super) keys: Vec<u8>,
    pub(super) mouse: [bool; MOUSE_BUTTONS],
    pub(super) look: (i32, i32),
}

impl Script {
    pub(super) fn parse(text: &str) -> Result<Script, String> {
        let mut steps = Vec::new();
        for entry in text.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let err = || format!("VICTORY_MNK_TEST: not understood: {entry}");
            let (at, what) = entry.split_once(':').ok_or_else(err)?;
            let secs = |t: &str| {
                t.trim()
                    .parse::<f64>()
                    .ok()
                    .and_then(|s| Duration::try_from_secs_f64(s).ok())
            };
            let (from, to) = match at.split_once('-') {
                Some((f, t)) => (secs(f).ok_or_else(err)?, secs(t).ok_or_else(err)?),
                None => {
                    let f = secs(at).ok_or_else(err)?;
                    (f, f + Duration::from_millis(200))
                }
            };
            let what = what.trim();
            if let Some(rest) = what
                .strip_prefix("Look=")
                .or_else(|| what.strip_prefix("look="))
            {
                let (dx, dy) = rest.split_once('/').ok_or_else(err)?;
                let px = |v: &str| v.trim().parse::<i32>().ok();
                steps.push((
                    from,
                    to,
                    Inject::Look(px(dx).ok_or_else(err)?, px(dy).ok_or_else(err)?),
                ));
            } else {
                for input in inputs(what).ok_or_else(err)? {
                    steps.push((from, to, Inject::Input(input)));
                }
            }
        }
        Ok(Script(steps))
    }

    pub(super) fn at(&self, t: Duration) -> Injected {
        let mut held = Injected::default();
        for (_, _, step) in self
            .0
            .iter()
            .filter(|(from, to, _)| (*from..*to).contains(&t))
        {
            match *step {
                Inject::Input(Input::Key(vk)) => held.keys.push(vk),
                Inject::Input(Input::Mouse(n)) => held.mouse[usize::from(n)] = true,
                Inject::Look(dx, dy) => {
                    held.look.0 += dx;
                    held.look.1 += dy;
                }
            }
        }
        held
    }
}

/// The test hook, from the run's start; `None` unless `VICTORY_MNK_TEST` is set.
pub(super) fn script() -> Option<&'static (Instant, Script)> {
    static SCRIPT: std::sync::LazyLock<Option<(Instant, Script)>> =
        std::sync::LazyLock::new(|| {
            let text = std::env::var("VICTORY_MNK_TEST").ok()?;
            match Script::parse(&text) {
                Ok(s) => {
                    tracing::info!(steps = s.0.len(), "mouse and keyboard test hook on");
                    Some((Instant::now(), s))
                }
                Err(e) => {
                    tracing::warn!("{e}");
                    None
                }
            }
        });
    SCRIPT.as_ref()
}

/// What the test hook holds now (nothing when it is off).
pub(super) fn injected() -> Injected {
    script()
        .map(|(start, s)| s.at(start.elapsed()))
        .unwrap_or_default()
}

/// Logs the pad the title reads each time it changes, while the test hook is on.
pub(super) fn trace(pad: &PadState) {
    static LAST: Mutex<Option<PadState>> = Mutex::new(None);
    let Some((start, _)) = script() else { return };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref() != Some(pad) {
        *last = Some(*pad);
        tracing::info!(
            secs = format_args!("{:.2}", start.elapsed().as_secs_f32()),
            buttons = format_args!("{:#x}", pad.buttons),
            lt = pad.left_trigger,
            rt = pad.right_trigger,
            lx = pad.left_x,
            ly = pad.left_y,
            rx = format_args!("{:.3}", pad.right_x),
            ry = format_args!("{:.3}", pad.right_y),
            "mnk test: pad reading"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(keys: &[u8]) -> Held<'_> {
        Held {
            keys,
            mouse: [false; MOUSE_BUTTONS],
        }
    }

    #[test]
    fn the_built_in_layout_is_the_pc_table() {
        let b = parse(DEFAULT).unwrap();
        let keys = [
            b'W', 0xA0, 0x20, b'R', b'F', 0x09, b'Q', 0xA2, b'C', b'E', b'Z', b'V', 0x1B,
        ];
        let pad = b.pad(held(&keys));
        assert_eq!(
            pad.buttons,
            A | X
                | B
                | Y
                | LEFT_SHOULDER
                | RIGHT_SHOULDER
                | LEFT_STICK
                | RIGHT_STICK
                | RIGHT
                | DOWN
                | VIEW
                | MENU
        );
        assert_eq!(
            (pad.left_y, pad.left_trigger, pad.right_trigger),
            (1.0, 0.0, 0.0)
        );
        // the mouse buttons are the triggers and R3
        let mouse = b.pad(Held {
            keys: &[],
            mouse: [true, true, true, false, false],
        });
        assert_eq!(
            (mouse.right_trigger, mouse.left_trigger, mouse.buttons),
            (1.0, 1.0, RIGHT_STICK)
        );
        // keys for the right stick, opposite keys cancel
        let look = b.pad(held(&[b'L', b'I', b'A', b'D']));
        assert_eq!((look.right_x, look.right_y, look.left_x), (1.0, 1.0, 0.0));
        // none of the runtime's own keys (F3, F9, F10, F11) is bound; F2 and ` are the toggle
        for vk in [0x72, 0x78, 0x79, 0x7A] {
            assert!(
                b.buttons.iter().all(|&(k, _)| k != Input::Key(vk)),
                "{vk:#x}"
            );
            assert!(
                b.axes.iter().flatten().all(|&k| k != Input::Key(vk)),
                "{vk:#x}"
            );
        }
        assert_eq!(b.toggle, [Input::Key(0x71), Input::Key(0xC0)]);
        assert_eq!(b.release, [Input::Key(0x1B), Input::Key(b'P')]);
        assert!(b.uses_mouse(0) && b.uses_mouse(2) && !b.uses_mouse(3));
    }

    #[test]
    fn key_names_and_codes() {
        assert_eq!(
            inputs("shift"),
            Some(vec![Input::Key(0xA0), Input::Key(0xA1)])
        );
        assert_eq!(inputs(" LCtrl "), Some(vec![Input::Key(0xA2)]));
        assert_eq!(inputs("f12"), Some(vec![Input::Key(0x7B)]));
        assert_eq!(inputs("F"), Some(vec![Input::Key(b'F')]));
        assert_eq!(inputs("Mouse4"), Some(vec![Input::Mouse(3)]));
        assert_eq!(inputs("Numpad5"), Some(vec![Input::Key(0x65)]));
        assert_eq!(inputs("0xA2"), Some(vec![Input::Key(0xA2)]));
        assert_eq!(
            inputs("0x10"),
            Some(vec![Input::Key(0xA0), Input::Key(0xA1)])
        );
        assert_eq!(inputs("0x02"), Some(vec![Input::Mouse(1)]));
        assert_eq!(inputs("0x05"), Some(vec![Input::Mouse(3)]));
        for bad in [
            "", "Mouse6", "Mouse0", "F25", "0x00", "0xFF", "NotAKey", "Numpad10",
        ] {
            assert_eq!(inputs(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_vibr_file_reads_and_bad_lines_are_refused() {
        // the vibr fork's shipped bindings.ini, as it is
        let vibr = "# comment\nSensitivity = 0.135\nMoveUp = W\nMoveDown = S\nMoveLeft = A\n\
                    MoveRight = D\nRT = Mouse1\nLT = Mouse2\nA = Shift, Enter\nB = R, Backspace\n\
                    X = Space\nY = F\nLB = Tab\nRB = Q\nLS = Ctrl\nRS = Mouse3\nMenu = Esc\n\
                    View = V\nDpadUp = Up\nDpadDown = Down\nDpadLeft = Left\nDpadRight = Right\n";
        let b = parse(vibr).unwrap();
        assert_eq!(b.pad(held(&[0xA1])).buttons, A);
        assert!(b.toggle.is_empty() && b.release.is_empty());
        assert_eq!(parse("rt = notakey").unwrap_err(), "line 1: rt = notakey");
        assert!(parse("Jump = Space").is_err());
        assert!(parse("A Space").is_err());
        // an empty right side unbinds; repeated lines add up; case does not matter
        let b = parse("a =\nmenu = esc ; pause\nMENU = p").unwrap();
        assert_eq!(b.pad(held(&[b'P'])).buttons, MENU);
        assert_eq!(b.pad(held(&[0x1B])).buttons, MENU);
    }

    #[test]
    fn the_setting_names_a_file() {
        let folder = Some(PathBuf::from("/data"));
        assert_eq!(file_of(None, folder.clone()), None);
        assert_eq!(file_of(Some(" default "), folder.clone()), None);
        assert_eq!(file_of(Some(""), folder.clone()), None);
        assert_eq!(
            file_of(Some("bindings.ini"), folder.clone()),
            Some(PathBuf::from("/data/bindings.ini"))
        );
        assert_eq!(
            file_of(Some("\"/x/b.ini\""), folder.clone()),
            Some(PathBuf::from("/x/b.ini"))
        );
        assert_eq!(
            file_of(Some(r"C:\keys.ini"), folder.clone()),
            Some(PathBuf::from(r"C:\keys.ini"))
        );
        assert_eq!(
            file_of(Some("bindings.ini"), None),
            Some(PathBuf::from("bindings.ini"))
        );
    }

    #[test]
    fn the_test_hook_holds_inputs_for_their_seconds() {
        let s =
            Script::parse("1-2:W, 1.5-3:Mouse1, 2:Shift, 4-5:Look=12/-3, 4.5-5:Look=1/1").unwrap();
        let at = |t: f64| s.at(Duration::from_secs_f64(t));
        assert_eq!(at(0.5), Injected::default());
        assert_eq!(at(1.2).keys, [b'W']);
        assert_eq!(at(1.6).mouse, [true, false, false, false, false]);
        assert_eq!(at(2.1).keys, [0xA0, 0xA1]);
        assert_eq!(at(2.3).keys, Vec::<u8>::new());
        assert_eq!(at(4.2).look, (12, -3));
        assert_eq!(at(4.7).look, (13, -2));
        assert_eq!(at(5.0), Injected::default());
        for bad in ["W", "1-x:W", "1:Nope", "1:Look=3", "1:Look=a/b"] {
            assert!(Script::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Script::parse("").unwrap(), Script::default());
    }
}
