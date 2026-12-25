//! Opening v380 Viewer when the user signs in to Windows.
use crate::util::*;
use windows::{
    core::*,
    Win32::{Foundation::*, System::Registry::*},
};

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

/// Start `command` with Windows, or stop doing so. Only for the user who is signed in, so it needs no administrator.
pub fn set(name: &str, command: Option<&str>) -> Res<()> {
    let name = HSTRING::from(name);
    let done = match command {
        Some(c) => {
            let text: Vec<u16> = c.encode_utf16().chain([0]).collect();
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    &name,
                    REG_SZ.0,
                    Some(text.as_ptr().cast()),
                    text.len() as u32 * 2,
                )
            }
        }
        None => match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, &name) } {
            ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
            e => e,
        },
    };
    if done == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(other(
            "Windows did not let v380 Viewer change what starts with it.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(name: &str) -> Option<String> {
        let (mut text, mut size) = ([0u16; 300], 600u32);
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..size as usize / 2 - 1]))
    }
    #[test]
    fn on_and_off() {
        let name = format!("V380Viewer-test-{}", hex(&random::<4>()));
        set(&name, None).unwrap();
        set(&name, Some("\"C:\\A b\\V380Viewer.exe\" --background")).unwrap();
        assert_eq!(
            read(&name).as_deref(),
            Some("\"C:\\A b\\V380Viewer.exe\" --background")
        );
        set(&name, None).unwrap();
        assert_eq!(read(&name), None);
    }
}
