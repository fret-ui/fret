use fret_core::input::ShortcutStroke;
use fret_core::{KeyCode, KeyStroke, Modifiers, NavDirection};

pub(crate) fn parse_stroke(text: &str) -> Option<ShortcutStroke> {
    let mut parts = text.rsplit('+');
    let key = parts.next()?;
    let mut modifiers = Modifiers::default();
    let mut primary = false;
    for part in parts {
        let flag = match part.to_ascii_lowercase().as_str() {
            "primary" => &mut primary,
            "ctrl" | "control" => &mut modifiers.ctrl,
            "alt" | "option" => &mut modifiers.alt,
            "shift" => &mut modifiers.shift,
            "meta" | "cmd" | "command" | "super" => &mut modifiers.meta,
            _ => return None,
        };
        if std::mem::replace(flag, true) {
            return None;
        }
    }
    let code = match key.to_ascii_lowercase().as_str() {
        "up" | "arrowup" => KeyCode::Arrow(NavDirection::Up),
        "down" | "arrowdown" => KeyCode::Arrow(NavDirection::Down),
        "left" | "arrowleft" => KeyCode::Arrow(NavDirection::Left),
        "right" | "arrowright" => KeyCode::Arrow(NavDirection::Right),
        "upleft" | "arrowupleft" => KeyCode::Arrow(NavDirection::UpLeft),
        "upright" | "arrowupright" => KeyCode::Arrow(NavDirection::UpRight),
        "downleft" | "arrowdownleft" => KeyCode::Arrow(NavDirection::DownLeft),
        "downright" | "arrowdownright" => KeyCode::Arrow(NavDirection::DownRight),
        "return" => KeyCode::Enter,
        "esc" => KeyCode::Escape,
        "plus" => KeyCode::Character("+".into()),
        _ if key.chars().count() == 1 => KeyCode::Character(key.into()),
        name => {
            if let Some(code) = KeyCode::from_name(name) {
                code
            } else {
                let function = name.strip_prefix('f')?.parse::<u8>().ok()?;
                if !(1..=35).contains(&function) {
                    return None;
                }
                KeyCode::Function(function)
            }
        }
    };
    Some(ShortcutStroke {
        stroke: KeyStroke::logical(code, modifiers),
        primary,
    })
}

#[cfg(test)]
mod tests {
    use fret_core::KeyCode;

    #[test]
    fn extended_key_names_parse_as_distinct_shortcuts() {
        macro_rules! check {
            ($($variant:ident),+ $(,)?) => {
                $(assert_eq!(super::parse_stroke(stringify!($variant)).unwrap().stroke.key, KeyCode::$variant);)+
            };
        }
        check!(
            Numpad0,
            Numpad1,
            Numpad2,
            Numpad3,
            Numpad4,
            Numpad5,
            Numpad6,
            Numpad7,
            Numpad8,
            Numpad9,
            NumpadAdd,
            NumpadSubtract,
            NumpadMultiply,
            NumpadDivide,
            NumpadDecimal,
            NumpadEnter,
            CapsLock,
            NumLock,
            Insert,
            PrintScreen,
            MediaPlayPause,
            MediaStop,
            MediaNext,
            MediaPrev,
            VolumeUp,
            VolumeDown,
            VolumeMute,
            GamepadSouth,
            GamepadEast,
            GamepadWest,
            GamepadNorth,
            GamepadL1,
            GamepadR1,
            GamepadL2,
            GamepadR2,
            GamepadStart,
            GamepadSelect,
            GamepadL3,
            GamepadR3
        );
    }
}
