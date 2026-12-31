//! Turns window-system input into the engine's vocabulary.

use comet_engine::{
    Code, Key, KeyState, KeyboardEvent, Location, Modifiers, MouseButton, NamedKey, WheelDelta,
};
use winit::event::{ElementState, KeyEvent, MouseScrollDelta};
use winit::keyboard::{KeyCode, KeyLocation, ModifiersState, PhysicalKey};

pub fn keyboard(event: &KeyEvent, modifiers: ModifiersState) -> KeyboardEvent {
    KeyboardEvent {
        state: match event.state {
            ElementState::Pressed => KeyState::Down,
            ElementState::Released => KeyState::Up,
        },
        key: key(&event.logical_key),
        code: code(event.physical_key),
        location: match event.location {
            KeyLocation::Standard => Location::Standard,
            KeyLocation::Left => Location::Left,
            KeyLocation::Right => Location::Right,
            KeyLocation::Numpad => Location::Numpad,
        },
        modifiers: self::modifiers(modifiers),
        repeat: event.repeat,
        is_composing: false,
    }
}

pub fn modifiers(state: ModifiersState) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, state.shift_key());
    modifiers.set(Modifiers::CONTROL, state.control_key());
    modifiers.set(Modifiers::ALT, state.alt_key());
    modifiers.set(Modifiers::META, state.super_key());
    modifiers
}

/// Both libraries take their names from the W3C UI Events specification, so
/// names carry over directly except for the few handled here.
fn key(key: &winit::keyboard::Key) -> Key {
    use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamed};
    match key {
        WinitKey::Character(text) => Key::Character(text.to_string()),
        WinitKey::Named(WinitNamed::Space) => Key::Character(" ".into()),
        // The specification calls the Windows or Command key "Meta".
        WinitKey::Named(WinitNamed::Super) => Key::Named(NamedKey::Meta),
        WinitKey::Named(named) => Key::Named(
            format!("{named:?}")
                .parse()
                .unwrap_or(NamedKey::Unidentified),
        ),
        WinitKey::Dead(_) => Key::Named(NamedKey::Dead),
        WinitKey::Unidentified(_) => Key::Named(NamedKey::Unidentified),
    }
}

fn code(key: PhysicalKey) -> Code {
    match key {
        PhysicalKey::Code(KeyCode::SuperLeft) => Code::MetaLeft,
        PhysicalKey::Code(KeyCode::SuperRight) => Code::MetaRight,
        PhysicalKey::Code(code) => format!("{code:?}").parse().unwrap_or(Code::Unidentified),
        PhysicalKey::Unidentified(_) => Code::Unidentified,
    }
}

pub fn mouse_button(button: winit::event::MouseButton) -> MouseButton {
    match button {
        winit::event::MouseButton::Left => MouseButton::Left,
        winit::event::MouseButton::Middle => MouseButton::Middle,
        winit::event::MouseButton::Right => MouseButton::Right,
        winit::event::MouseButton::Back => MouseButton::Back,
        winit::event::MouseButton::Forward => MouseButton::Forward,
        winit::event::MouseButton::Other(number) => MouseButton::Other(number),
    }
}

pub fn wheel(delta: MouseScrollDelta) -> WheelDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => WheelDelta::Lines {
            x: x.into(),
            y: y.into(),
        },
        MouseScrollDelta::PixelDelta(delta) => WheelDelta::Pixels {
            x: delta.x,
            y: delta.y,
        },
    }
}

#[cfg(test)]
mod tests {
    use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamed};

    use super::*;

    #[test]
    fn named_keys_carry_over() {
        for (from, to) in [
            (WinitNamed::Enter, NamedKey::Enter),
            (WinitNamed::Backspace, NamedKey::Backspace),
            (WinitNamed::ArrowDown, NamedKey::ArrowDown),
            (WinitNamed::PageUp, NamedKey::PageUp),
            (WinitNamed::Escape, NamedKey::Escape),
            (WinitNamed::Super, NamedKey::Meta),
            (WinitNamed::F5, NamedKey::F5),
        ] {
            assert_eq!(key(&WinitKey::Named(from)), Key::Named(to));
        }
    }

    #[test]
    fn space_is_a_character() {
        assert_eq!(
            key(&WinitKey::Named(WinitNamed::Space)),
            Key::Character(" ".into())
        );
    }

    #[test]
    fn physical_keys_carry_over() {
        for (from, to) in [
            (KeyCode::KeyA, Code::KeyA),
            (KeyCode::Digit7, Code::Digit7),
            (KeyCode::NumpadEnter, Code::NumpadEnter),
            (KeyCode::SuperLeft, Code::MetaLeft),
        ] {
            assert_eq!(code(PhysicalKey::Code(from)), to);
        }
    }

    #[test]
    fn modifiers_carry_over() {
        assert_eq!(
            modifiers(ModifiersState::SHIFT | ModifiersState::SUPER),
            Modifiers::SHIFT | Modifiers::META
        );
    }
}
