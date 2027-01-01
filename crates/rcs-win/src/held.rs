//! The keys and mouse buttons that the remote host sees as pressed. `HeldInputs` in the Apple
//! client does the same.
use rcs_protocol::InputEvent;

#[derive(Default)]
pub struct HeldInputs(Vec<InputEvent>);

impl HeldInputs {
    /// Returns whether to send the event. A release is left out if nothing was pressed, for example
    /// because it was already sent when the window lost focus.
    pub fn update(&mut self, event: &InputEvent) -> bool {
        let Some((press, pressed)) = press_of(event) else { return true };
        let index = self.0.iter().position(|held| *held == press);
        match (pressed, index) {
            (true, None) => self.0.push(press),
            // Keys repeat while they are held.
            (true, Some(_)) => {}
            (false, None) => return false,
            (false, Some(index)) => {
                self.0.remove(index);
            }
        }
        true
    }

    /// Forgets everything and returns the releases, the last pressed first.
    pub fn release(&mut self) -> Vec<InputEvent> {
        self.0.drain(..).rev().map(release_of).collect()
    }

    /// Like [`Self::release`], for the mouse only.
    pub fn release_buttons(&mut self) -> Vec<InputEvent> {
        let (buttons, keys) = self.0.drain(..).partition(is_button);
        self.0 = keys;
        let buttons: Vec<_> = buttons;
        buttons.into_iter().rev().map(release_of).collect()
    }

    pub fn has_buttons(&self) -> bool {
        self.0.iter().any(is_button)
    }
}

fn is_button(event: &InputEvent) -> bool {
    matches!(event, InputEvent::MouseButton { .. })
}

fn press_of(event: &InputEvent) -> Option<(InputEvent, bool)> {
    match *event {
        InputEvent::Key { hid_usage, pressed } => Some((InputEvent::Key { hid_usage, pressed: true }, pressed)),
        InputEvent::MouseButton { button, pressed } => {
            Some((InputEvent::MouseButton { button, pressed: true }, pressed))
        }
        _ => None,
    }
}

fn release_of(mut event: InputEvent) -> InputEvent {
    if let InputEvent::Key { pressed, .. } | InputEvent::MouseButton { pressed, .. } = &mut event {
        *pressed = false;
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcs_protocol::MouseButton;

    fn key(hid_usage: u16, pressed: bool) -> InputEvent {
        InputEvent::Key { hid_usage, pressed }
    }

    fn left(pressed: bool) -> InputEvent {
        InputEvent::MouseButton { button: MouseButton::Left, pressed }
    }

    #[test]
    fn losing_focus_releases_what_is_held_once() {
        let mut held = HeldInputs::default();
        // Alt+Tab: the release of Alt goes to another window.
        for event in [key(0xE2, true), key(4, true), key(4, true), key(5, true), key(5, false), left(true)] {
            assert!(held.update(&event));
        }
        assert!(held.update(&InputEvent::MouseMoveRelative { dx: 1, dy: 1 }));
        assert_eq!(held.release(), [left(false), key(4, false), key(0xE2, false)]);
        assert!(held.release().is_empty());
        assert!(!held.update(&key(4, false)));
        assert!(held.update(&key(4, true)));
        assert!(held.update(&key(4, false)));
    }

    #[test]
    fn a_key_that_was_never_pressed_is_not_released() {
        let mut held = HeldInputs::default();
        assert!(!held.update(&key(0xE3, false)));
        assert!(!held.update(&left(false)));
        assert!(held.release().is_empty());
    }

    #[test]
    fn the_mouse_can_be_released_alone() {
        let mut held = HeldInputs::default();
        held.update(&key(0xE1, true));
        assert!(!held.has_buttons());
        held.update(&left(true));
        assert!(held.has_buttons());
        assert_eq!(held.release_buttons(), [left(false)]);
        assert!(!held.has_buttons());
        assert_eq!(held.release(), [key(0xE1, false)]);
    }
}
