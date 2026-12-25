//! The settings of V380's older cameras that v380 Viewer can change: light, night vision and flipping the picture.
//! Like turning, these are short commands that go next to the video (`Steer::order`). The camera does not answer them.
use crate::util::*;
use serde_json::{json, Value};

const TURN_PICTURE: u32 = 190;
const LIGHT: u32 = 196;
const NIGHT_VISION: u32 = 197;
const UPSIDE_DOWN: u32 = 1000;
const ON: u32 = 1001;
const OFF: u32 = 1002;
const AUTO: u32 = 1003;

/// What the page can offer for an older camera. It does not say how its light and night vision are set now.
pub fn overview() -> Value {
    json!({"older": true, "light": null, "night_vision": null})
}
/// The command that changes a setting. The values are those of later cameras, so the page needs to know only one kind.
pub fn change(name: &str, value: &Value) -> Res<[u8; 16]> {
    let (command, codes) = match name {
        "light" => (LIGHT, [AUTO, ON, OFF]),
        // Automatic, black and white, colour. For the camera, on means colour.
        "night_vision" => (NIGHT_VISION, [AUTO, OFF, ON]),
        _ => {
            return Err(bad(
                "v380 Viewer cannot change that setting on an older V380 camera.",
            ))
        }
    };
    let code = value
        .as_u64()
        .and_then(|v| codes.get(v as usize))
        .ok_or_else(|| bad("That option is not available."))?;
    Ok(live(command, *code, true))
}
pub fn act(name: &str) -> Res<[u8; 16]> {
    match name {
        "flip" => Ok(live(TURN_PICTURE, UPSIDE_DOWN, false)),
        _ => Err(bad("v380 Viewer cannot do that with an older V380 camera.")),
    }
}
/// A command as it goes next to the video. `keep`: the camera is to remember it.
fn live(command: u32, code: u32, keep: bool) -> [u8; 16] {
    let mut out = [0; 16];
    out[..4].copy_from_slice(&command.to_le_bytes());
    out[4..8].copy_from_slice(&code.to_le_bytes());
    out[9] = keep as u8;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_what_the_cameras_know() {
        let light = |code: u8| [0xc4, 0, 0, 0, code, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        let night = |code: u8| [0xc5, 0, 0, 0, code, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        // On the page: 0 automatic, 1 on, 2 off.
        for (value, code) in [(0, 0xeb), (1, 0xe9), (2, 0xea)] {
            assert_eq!(change("light", &json!(value)).unwrap(), light(code));
        }
        // On the page: 0 automatic, 1 black and white, 2 colour.
        for (value, code) in [(0, 0xeb), (1, 0xea), (2, 0xe9)] {
            assert_eq!(change("night_vision", &json!(value)).unwrap(), night(code));
        }
        assert_eq!(
            act("flip").unwrap(),
            [0xbe, 0, 0, 0, 0xe8, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }
    #[test]
    fn nothing_else_is_sent() {
        for value in [json!(3), json!(-1), json!("1"), json!(null), json!(true)] {
            assert!(change("light", &value).is_err(), "{value}");
        }
        assert!(change("onvif", &json!(false)).is_err());
        for name in ["reboot", "format_sd", "calibrate", "guard", ""] {
            assert!(act(name).is_err(), "{name}");
        }
    }
}
