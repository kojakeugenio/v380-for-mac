//! Opening V380 for Mac when the user logs in to the Mac.
use crate::util::*;
use std::path::{Path, PathBuf};
pub const NAME: &str = "com.v380formac.app";

/// Open the program at `program` quietly when the user logs in, or stop doing so.
pub fn set(program: Option<&Path>) -> Res<()> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| other("V380 for Mac could not find your home folder."))?;
    write(&PathBuf::from(home).join("Library/LaunchAgents"), program)
}
fn write(folder: &Path, program: Option<&Path>) -> Res<()> {
    let failed = |e| {
        other(format!(
            "V380 for Mac could not change what opens at login: {e}"
        ))
    };
    let file = folder.join(format!("{NAME}.plist"));
    let Some(program) = program else {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
            _ => Ok(()),
        };
    };
    let path = program
        .to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let text = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{NAME}</string>
  <key>AssociatedBundleIdentifiers</key><string>{NAME}</string>
  <key>ProgramArguments</key><array><string>{path}</string><string>--background</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
"#
    );
    // macOS tells the user each time this file changes, so leave it alone when it is right already.
    if std::fs::read(&file).is_ok_and(|now| now == text.as_bytes()) {
        return Ok(());
    }
    std::fs::create_dir_all(folder)
        .and_then(|_| std::fs::write(&file, text))
        .map_err(failed)
}
#[cfg(test)]
mod tests {
    #[test]
    fn on_and_off() {
        use super::*;
        let folder = std::env::temp_dir().join(format!("v380formac-{}", hex(&random::<6>())));
        write(&folder, None).unwrap();
        write(&folder, Some(Path::new("/Applications/A & <b>.app/x"))).unwrap();
        let file = folder.join(format!("{NAME}.plist"));
        let read = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.0", "raw", "-o", "-"])
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&read.stdout).trim(),
            "/Applications/A & <b>.app/x"
        );
        write(&folder, None).unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
