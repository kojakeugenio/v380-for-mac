// The Windows icon and version details. Without the resource tool the program still builds, only plainer.
fn main() {
    // Brand the embedded interface for the host app, including pages opened in a browser.
    println!("cargo:rerun-if-changed=ui");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mac = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    for entry in std::fs::read_dir("ui").unwrap() {
        let path = entry.unwrap().path();
        if !matches!(path.extension().and_then(|s| s.to_str()), Some("html" | "js")) {
            continue;
        }
        let mut text = std::fs::read_to_string(&path).unwrap();
        if mac {
            text = text.replace("v380 Viewer", "V380 for Mac");
        }
        std::fs::write(out.join(path.file_name().unwrap()), text).unwrap();
    }

    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=V380VIEWER_CLANG");
    let (Ok(_), Ok(clang)) = (
        std::env::var("CARGO_CFG_WINDOWS"),
        std::env::var("V380VIEWER_CLANG"),
    ) else {
        return;
    };
    let out = format!("{}/app.o", std::env::var("OUT_DIR").unwrap());
    let tool = std::path::Path::new(&clang).with_file_name("llvm-windres.exe");
    let done = std::process::Command::new(tool)
        .args(["--no-preprocess", "-F", "pe-x86-64", "assets/app.rc", &out])
        .status();
    if done.is_ok_and(|s| s.success()) {
        println!("cargo:rustc-link-arg-bins={out}")
    } else {
        println!("cargo:warning=no icon")
    }
}
