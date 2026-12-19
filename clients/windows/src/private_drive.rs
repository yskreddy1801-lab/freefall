//! Discrete, private-only Drive commands. Never retain a hold across model
//! commands or allow a global shortcut, clipboard action or delayed batch.
use freefall_client_core::plan::PlannedEvent;

/// Raw keyboard batches must additionally prove a live non-password focus.
pub fn requires_keyboard_focus(events: &[PlannedEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            PlannedEvent::Unicode { .. } | PlannedEvent::KeyDown { .. } | PlannedEvent::KeyUp { .. }
        )
    })
}

pub fn validate(events: &[PlannedEvent]) -> Result<(), String> {
    use PlannedEvent::*;
    if events.is_empty() || events.len() > 7 {
        return Err("private Drive needs a bounded discrete command".into());
    }
    match events {
        [MouseMove { .. }] | [MouseMove { .. }, Scroll { .. }] => Ok(()),
        [MouseMove { .. }, clicks @ ..] if !clicks.is_empty() && clicks.len() % 2 == 0 => {
            if clicks.chunks_exact(2).all(|pair| {
                matches!(
                    pair,
                    [MouseDown { button: down }, MouseUp { button: up }] if down == up
                )
            }) {
                Ok(())
            } else {
                Err("private Drive refuses drag or retained mouse holds".into())
            }
        }
        [Unicode { text }]
            if !text.is_empty() && text.chars().count() <= 2000 && !text.chars().any(char::is_control) =>
        {
            Ok(())
        }
        [KeyDown { key }, KeyUp { key: up }]
            if key == up
                && matches!(
                    key.as_str(),
                    "left"
                        | "right"
                        | "up"
                        | "down"
                        | "home"
                        | "end"
                        | "pageup"
                        | "pagedown"
                        | "backspace"
                        | "delete"
                        | "tab"
                        | "escape"
                ) =>
        {
            Ok(())
        }
        _ => Err("private Drive refuses chords, global shortcuts, holds, and control text".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::lines::Button;

    #[test]
    fn allows_only_discrete_target_actions() {
        use PlannedEvent::*;
        let point = MouseMove { x: 10.0, y: 10.0 };
        let down = MouseDown { button: Button::Left };
        let up = MouseUp { button: Button::Left };
        assert!(validate(&[point.clone(), down.clone(), up.clone()]).is_ok());
        let text = [Unicode { text: "hello".into() }];
        assert!(validate(&text).is_ok());
        assert!(requires_keyboard_focus(&text));
        assert!(requires_keyboard_focus(&[KeyDown { key: "tab".into() }]));
        assert!(!requires_keyboard_focus(&[point.clone(), down.clone(), up.clone()]));
        assert!(validate(&[point.clone(), down.clone(), point, up]).is_err());
        assert!(validate(&[down]).is_err());
        assert!(validate(&[Unicode { text: "hello\n".into() }]).is_err());
        assert!(validate(&[KeyDown { key: "alt".into() }, KeyUp { key: "alt".into() }]).is_err());
        assert!(validate(&[Sleep { ms: 1 }]).is_err());
    }
}
