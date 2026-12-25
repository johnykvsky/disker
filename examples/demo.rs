//! Opens the app with made-up drives, so every button is safe to press:
//! `cargo build && cargo run --example demo`

#[path = "../tests/fake/mod.rs"]
mod fake;

use fake::{Fake, State};

fn main() {
    // Images are written to this file. It is as small as the made-up drive.
    let drive = std::env::temp_dir().join(format!("disker-demo-{}", std::process::id()));
    std::fs::write(&drive, vec![0; 1_000_000]).unwrap();
    let fake = Fake::start(State {
        mounted: ["sdx1", "sdy"].map(String::from).into(),
        unlocked: true,
        sibling: true,
        drive_file: Some(drive.clone()),
        ..State::default()
    });
    // target/debug/examples/demo -> target/debug/disker
    let app = std::env::current_exe()
        .unwrap()
        .ancestors()
        .nth(2)
        .unwrap()
        .join("disker");
    std::process::Command::new(app)
        .env("DBUS_SYSTEM_BUS_ADDRESS", &fake.address)
        .status()
        .unwrap();
    let _ = std::fs::remove_file(drive);
}
