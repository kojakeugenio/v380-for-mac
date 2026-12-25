//! Run the engine without a window, for checks: cargo run --example serve <folder> [pause]
use std::time::Duration;
fn main() {
    let folder = std::env::args().nth(1).expect("folder");
    let (app, address) = v380viewer::app::App::start(folder.as_ref()).unwrap();
    println!("{address}");
    if std::env::args().nth(2).is_some() {
        // as when a phone app goes to the background and returns
        std::thread::sleep(Duration::from_secs(12));
        app.set_active(false);
        println!("paused");
        std::thread::sleep(Duration::from_secs(4));
        app.set_active(true);
        println!("resumed");
    }
    loop {
        std::thread::park()
    }
}
