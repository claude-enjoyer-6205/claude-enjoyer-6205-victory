# Controls: mouse and keyboard

The title only reads gamepads. Mouse and keyboard play drives a virtual pad
from keys, mouse buttons and mouse movement, merged with any real controller:
both work at once, and for each stick axis and trigger the one pushed
further wins (buttons from both).

## Turning it on

F9 opens the settings menu; **Controls**:

| Setting | Values | Default | What it does |
|---|---|---|---|
| `mouse_keyboard` | on, off | off | Mouse and keyboard play: the bindings below, the mouse captured while playing, merged with any controller. |
| `mouse_sensitivity` | 0.1 to 5 | 1.0 | How far a mouse movement turns the right stick (1.0 is five times the first release's speed). |
| `mouse_invert_y` | on, off | off | Moving the mouse forward looks down. |
| `mouse_bindings` | `default`, or a file | default | `default`: the built-in keys below. A file path: its bindings (a relative path is in the data folder). Left/Right in the menu switches to `bindings.ini`. |
| `kbm_controls` | on, off | on | With `mouse_keyboard` off: the keyboard's stand-in pad uses the bindings too, and the mouse looks only after F2 or `~`. |

All of them apply at once, in the game. They are lines of `settings.cfg` in
the data folder too (`mouse_keyboard = on`), and each has a `VICTORY_*`
switch ([settings.md](settings.md)).

## The mouse

With `mouse_keyboard` on, the mouse is captured while the game window has the
focus: the cursor is hidden and kept at the window's centre, and its
movement turns the right stick. It is freed, the cursor shown, when:

- the settings menu (F9) is open (captured again when it closes);
- the window loses the focus (captured again when it gets it back);
- F2 or `` ` `` / `~` is pressed (the toggle; press again to capture);
- Esc or P is pressed (the title's pause menu and map, which want the
  cursor): click on the window, or F2, to capture it again. The click is not
  passed on as a trigger pull.

Small movements are lifted just past the stick's dead zone so that slow
aiming still turns, and the turn stops 40 ms after the mouse does.

## Default bindings

| Key or button | Pad | | Key or button | Pad |
|---|---|-|---|---|
| W / S / A / D | left stick | | Tab | LB |
| mouse (captured), I / K / J / L | right stick | | Q | RB |
| left mouse button | RT | | Ctrl (left, right) | LS (L3) |
| right mouse button | LT | | middle button, C, Caps Lock, H | RS (R3) |
| Shift (left, right), Enter | A | | Up arrow, M | d-pad up |
| R, Backspace | B | | Down arrow, Z | d-pad down |
| Space, X | X | | Left arrow, G | d-pad left |
| F | Y | | Right arrow, E | d-pad right |
| Esc, P | Menu | | V | View |
| F2, `` ` `` / `~` | mouse capture on/off | | Esc, P | free the mouse |

In the game: Shift sprints, Space jumps, F enters and leaves vehicles, Tab
opens the weapon wheel, M the phone, P or Esc pauses, V changes the camera,
E interacts, the right mouse button aims (brakes in a vehicle) and the left
one shoots (accelerates).

None of the runtime's own keys is bound: F3 (overlay), F9 (settings menu),
F10, F11 and Alt+Enter (fullscreen). While the settings menu is open the game
gets no keys and no mouse.

## Your own bindings

Set `mouse_bindings` to a file (in the menu, Left/Right to `bindings.ini`).
If the file is not there it is written with the defaults, ready to edit.
Saved changes apply within a second; a file with a mistake is ignored
(the log names the line) and the bindings before it stay.

One line per pad input, `Input = key, key, ...`:

```
MoveUp = W
RT = Mouse1
A = Shift, Enter
ToggleMouse = F2, Backtick
```

- **Inputs:** `A B X Y LB RB LS RS Menu View DpadUp DpadDown DpadLeft
  DpadRight` (buttons), `LT RT` (triggers), `MoveUp MoveDown MoveLeft
  MoveRight` (left stick), `LookUp LookDown LookLeft LookRight` (right stick
  from keys), `ToggleMouse` (capture on/off), `ReleaseMouse` (free it).
- **Keys:** `A`-`Z`, `0`-`9`, `F1`-`F24`, `Esc`, `Enter`, `Tab`, `Space`,
  `Backspace`, `Shift`, `LShift`, `RShift`, `Ctrl`, `LCtrl`, `RCtrl`, `Alt`,
  `LAlt`, `RAlt`, `CapsLock`, `Up`, `Down`, `Left`, `Right`, `Insert`,
  `Delete`, `Home`, `End`, `PageUp`, `PageDown`, `Backtick`, `Minus`,
  `Equals`, `LBracket`, `RBracket`, `Semicolon`, `Quote`, `Comma`, `Period`,
  `Slash`, `Backslash`, `Numpad0`-`Numpad9`, `Mouse1` (left), `Mouse2`
  (right), `Mouse3` (middle), `Mouse4`, `Mouse5`, or a Windows virtual key
  code such as `0xA2`.
- A file replaces the whole built-in layout: an input it does not name is
  bound to nothing. Lines may repeat (they add up); `#` or `;` starts a
  comment; case does not matter.
- A `bindings.ini` from the vibr fork (`VICTORY_MNK_BINDINGS`) reads as it
  is; its `Sensitivity` line is ignored (the `mouse_sensitivity` setting
  applies).

The built-in layout is
[`crates/victory-hle/src/modules/gameinput/bindings.ini`](../crates/victory-hle/src/modules/gameinput/bindings.ini).

## Test hook

`VICTORY_MNK_TEST=<from>-<to>:<what>,...` holds inputs for the given seconds
from input's start, with or without the focus, and logs each change of the
pad the title reads (`mnk test: pad reading`). `<what>` is a key or mouse
button name as above, or `Look=<dx>/<dy>`: the mouse moved that many pixels
each 8 ms poll. One time alone (`30:F`) holds 0.2 s. Mouse and keyboard
must be on (`mouse_keyboard` or `kbm_controls`). For example:

```
VICTORY_MNK_TEST=40-42:W,43-44:Mouse1,45-46:Look=15/0,47:Space
```

Where it came from: [CREDITS.md](../CREDITS.md).
