//! Rust's bundled dlltool expects the GNU assembler. Hand its files to clang from the Android NDK instead.
fn main() {
    let clang = std::env::var("V380VIEWER_CLANG").expect("V380VIEWER_CLANG");
    let args = std::env::args().skip(1).filter(|a| a != "--64");
    let done = std::process::Command::new(clang).args(["--target=x86_64-w64-mingw32", "-c", "-x", "assembler"]).args(args).status();
    std::process::exit(done.ok().and_then(|s| s.code()).unwrap_or(1));
}
