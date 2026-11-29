//! Controllers for Steam Deck mode: the d-pad and left stick move the
//! focus, A presses, B goes back, the shoulder buttons change page, Start
//! plays. They arrive as the keys egui already moves its focus with.

use eframe::egui::{self, Key, Modifiers};
use gilrs::{Axis, Button, EventType, Gilrs};

/// What the launcher does with a button besides keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    PrevPage,
    NextPage,
    Back,
    Play,
}

pub struct Pad {
    gilrs: Option<Gilrs>,
    /// The stick's last direction, so that a held stick moves once.
    stick: (i8, i8),
    pub connected: bool,
}

impl Pad {
    pub fn new() -> Pad {
        let gilrs = Gilrs::new().ok();
        let connected = gilrs
            .as_ref()
            .is_some_and(|g| g.gamepads().next().is_some());
        Pad {
            gilrs,
            stick: (0, 0),
            connected,
        }
    }

    /// Turns what the controllers did into key events for egui; returns
    /// the launcher's own actions.
    pub fn poll(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(g) = self.gilrs.as_mut() else {
            return actions;
        };
        let mut keys = Vec::new();
        while let Some(ev) = g.next_event() {
            match ev.event {
                EventType::ButtonPressed(b, _) => match b {
                    Button::DPadUp => keys.push(Key::ArrowUp),
                    Button::DPadDown => keys.push(Key::ArrowDown),
                    Button::DPadLeft => keys.push(Key::ArrowLeft),
                    Button::DPadRight => keys.push(Key::ArrowRight),
                    Button::South => keys.push(Key::Enter),
                    Button::East => actions.push(Action::Back),
                    Button::LeftTrigger | Button::LeftTrigger2 => actions.push(Action::PrevPage),
                    Button::RightTrigger | Button::RightTrigger2 => actions.push(Action::NextPage),
                    Button::Start => actions.push(Action::Play),
                    _ => {}
                },
                EventType::AxisChanged(axis, v, _) => {
                    let dir = if v > 0.6 {
                        1
                    } else if v < -0.6 {
                        -1
                    } else {
                        0
                    };
                    match axis {
                        Axis::LeftStickX if dir != self.stick.0 => {
                            self.stick.0 = dir;
                            if dir != 0 {
                                keys.push(if dir > 0 {
                                    Key::ArrowRight
                                } else {
                                    Key::ArrowLeft
                                });
                            }
                        }
                        // gilrs: up is positive.
                        Axis::LeftStickY if dir != self.stick.1 => {
                            self.stick.1 = dir;
                            if dir != 0 {
                                keys.push(if dir > 0 {
                                    Key::ArrowUp
                                } else {
                                    Key::ArrowDown
                                });
                            }
                        }
                        _ => {}
                    }
                }
                EventType::Connected => self.connected = true,
                EventType::Disconnected => self.connected = g.gamepads().next().is_some(),
                _ => {}
            }
        }
        // Nothing focused yet: the first move focuses the first widget.
        if !keys.is_empty() && ctx.memory(|m| m.focused()).is_none() {
            keys.retain(|k| *k == Key::Enter);
            keys.insert(0, Key::Tab);
        }
        for key in keys {
            for pressed in [true, false] {
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        actions
    }
}
