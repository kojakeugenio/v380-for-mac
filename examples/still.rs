//! Save one camera picture, as the phone's widget does: cargo run --example still <settings folder> <output folder>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let began = std::time::Instant::now();
    match v380viewer::app::still(a[1].as_ref(), a[2].as_ref()) {
        Ok(p) => println!("{} in {:?}", p.display(), began.elapsed()),
        Err(e) => println!("failed in {:?}: {}", began.elapsed(), e.text),
    }
}
