//! Clicks through the real window, without a screen, against made-up drives.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use disker::worker::start_on;
use eframe::App as _;
use eframe::egui::{self, accesskit::Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::App;
use fake::{Fake, State};

#[path = "../../tests/fake/mod.rs"]
mod fake;

/// The app in a test window. It is there from the first frame on.
///
/// `build_eframe` of `egui_kittest` would do the same, but it turns accesskit on, and that brings in zbus 5.
struct TestApp(Option<App>);

impl std::ops::Deref for TestApp {
    type Target = App;
    fn deref(&self) -> &App {
        self.0.as_ref().unwrap()
    }
}

impl std::ops::DerefMut for TestApp {
    fn deref_mut(&mut self) -> &mut App {
        self.0.as_mut().unwrap()
    }
}

fn open(state: State) -> (Fake, Harness<'static, TestApp>) {
    let fake = Fake::start(state);
    let address = Some(fake.address.clone());
    let made = Rc::new(RefCell::new(None));
    let new = made.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let mut window = Harness::builder()
        .with_size([820.0, 700.0])
        .with_context_setup(move |ctx| {
            *new.borrow_mut() = Some(App::with_worker(ctx, start_on(address, || {})));
        })
        .build_ui_state(
            move |ui, app: &mut TestApp| {
                let app = app.0.get_or_insert_with(|| made.take().unwrap());
                app.logic(ui, &mut frame);
                // The whole window, as in the real one: `ui` has a margin.
                let window = egui::UiBuilder::new().max_rect(ui.ctx().viewport_rect());
                let mut root = egui::Ui::new(ui.ctx().clone(), egui::Id::unique("window"), window);
                app.ui(&mut root, &mut frame);
            },
            TestApp(None),
        );
    wait_for(&mut window, "Stick");
    (fake, window)
}

fn shows(window: &Harness<'_, TestApp>, text: &str) -> bool {
    window.query_all_by_label_contains(text).next().is_some()
}

fn wait_for(window: &mut Harness<'_, TestApp>, text: &str) {
    let start = Instant::now();
    while !shows(window, text) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no {text:?}, problems: {:?}, writing: {}",
            window.state().problems,
            window.state().writing.len(),
        );
        std::thread::sleep(Duration::from_millis(10));
        window.step();
    }
    // Let the layout settle, so that clicks land where things are.
    window.run_steps(3);
}

/// Clicks the last button with this name, which is the one in a dialog.
fn click(window: &mut Harness<'_, TestApp>, name: &str) {
    window
        .query_all_by_label(name)
        .rfind(|n| !n.accesskit_node().is_disabled())
        .unwrap_or_else(|| panic!("no button {name:?}"))
        .click();
    window.run_steps(3);
}

fn choose_from_menu(window: &mut Harness<'_, TestApp>, name: &str) {
    assert!(!shows(window, name), "only in the menu");
    click(window, "More");
    click(window, name);
    assert!(!shows(window, name), "the menu closes");
}

#[test]
fn powers_off_a_single_drive_without_asking() {
    let (fake, mut window) = open(State {
        mounted: ["sdx1".to_owned()].into(),
        ..State::default()
    });
    assert!(shows(&window, "In use"));
    assert!(shows(&window, env!("CARGO_PKG_VERSION")));
    click(&mut window, "Power off");
    wait_for(&mut window, "Stick is powered off. You can unplug it now.");
    wait_for(&mut window, "No drives found");
    assert_eq!(fake.calls(), ["Unmount sdx1", "PowerOff Stick"]);

    // Plugged in again: the message no longer holds.
    fake.change(|state| state.powered_off = false);
    wait_for(&mut window, "/dev/sdx1");
    assert!(!shows(&window, "You can unplug it now"));
}

#[test]
fn asks_before_powering_off_several_drives() {
    let (fake, mut window) = open(State {
        sibling: true,
        ..State::default()
    });
    click(&mut window, "Power off");
    wait_for(&mut window, "shares its USB device with");
    click(&mut window, "Cancel");
    assert!(!shows(&window, "shares its USB device with"));
    assert!(fake.calls().is_empty());

    click(&mut window, "Power off");
    wait_for(&mut window, "shares its USB device with");
    click(&mut window, "Power off");
    wait_for(&mut window, "is powered off");
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn shows_and_dismisses_a_problem() {
    let (fake, mut window) = open(State {
        mounted: ["sdx1".to_owned()].into(),
        failures: [("sdx1".to_owned(), "DeviceBusy")].into(),
        ..State::default()
    });
    click(&mut window, "Eject");
    wait_for(&mut window, "still being used");
    assert!(!shows(&window, "was ejected"));
    assert_eq!(fake.calls(), ["Unmount sdx1"]);
    click(&mut window, "Dismiss");
    assert!(!shows(&window, "still being used"));
}

#[test]
fn unmounts_and_ejects() {
    let (fake, mut window) = open(State {
        mounted: ["sdx1".to_owned()].into(),
        ..State::default()
    });
    click(&mut window, "Unmount all");
    wait_for(&mut window, "Safe to unplug");
    click(&mut window, "Eject");
    wait_for(&mut window, "was ejected. You can take it out now.");
    assert!(shows(&window, "Nothing is inserted"));
    assert_eq!(fake.calls(), ["Unmount sdx1", "Eject Stick"]);
}

#[test]
fn acts_on_the_chosen_partition() {
    let (fake, mut window) = open(State {
        mounted: ["sdx1".to_owned()].into(),
        ..State::default()
    });
    let disabled = |window: &Harness<'_, TestApp>, name: &str| {
        window.get_by_label(name).accesskit_node().is_disabled()
    };
    assert!(shows(&window, "/dev/sdx1"));
    assert!(disabled(&window, "Mount read-only"));
    assert!(!disabled(&window, "Open folder"));

    click(&mut window, "Partition 2");
    assert!(shows(&window, "/dev/sdx2"));
    assert!(!shows(&window, "/dev/sdx1"));
    assert!(disabled(&window, "Open folder"));
    click(&mut window, "Mount");
    wait_for(&mut window, "Mounted at");
    assert!(shows(&window, "/dev/sdx2"), "stays on the same partition");
    click(&mut window, "Unmount");
    wait_for(&mut window, "Not mounted");
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls.iter().all(|call| call.contains("sdx2")), "{calls:?}");
}

#[test]
fn erases_only_after_agreeing() {
    let (fake, mut window) = open(State {
        mounted: ["sdx1".to_owned()].into(),
        ..State::default()
    });
    choose_from_menu(&mut window, "Erase drive…");
    wait_for(&mut window, "Everything on this drive will be deleted:");
    let button = |window: &Harness<'_, TestApp>| {
        window
            .get_by_label("Erase drive")
            .accesskit_node()
            .is_disabled()
    };
    assert!(button(&window), "can't erase before agreeing");

    click(&mut window, "Cancel");
    assert!(!shows(&window, "Everything on this drive"));
    choose_from_menu(&mut window, "Erase drive…");
    click(&mut window, "Delete everything on Stick");
    assert!(!button(&window));
    click(&mut window, "FAT32");

    window
        .get_by_role_and_label(Role::TextInput, "Name")
        .focus();
    window.run_steps(2);
    window
        .get_by_role_and_label(Role::TextInput, "Name")
        .type_text("a/b");
    window.run_steps(3);
    assert!(shows(&window, "The name can't contain /"));
    assert!(button(&window), "can't erase with a bad name");
    for _ in 0..2 {
        window.key_press(egui::Key::Backspace);
    }
    window.run_steps(3);
    assert!(fake.calls().is_empty());

    click(&mut window, "Erase drive");
    wait_for(&mut window, "It now has one empty FAT32 partition.");
    assert_eq!(
        fake.calls(),
        [
            "Unmount sdx1",
            "Format sdx dos",
            "CreatePartitionAndFormat sdx vfat label=A update-partition-type=true",
        ]
    );
}

#[test]
fn erase_dialog_closes_when_the_drive_is_unplugged() {
    let (fake, mut window) = open(State::default());
    choose_from_menu(&mut window, "Erase drive…");
    wait_for(&mut window, "Everything on this drive will be deleted:");
    fake.change(|state| state.powered_off = true);
    wait_for(&mut window, "No drives found");
    assert!(!shows(&window, "Everything on this drive"));

    // The same drive coming back must not bring the dialog back.
    fake.change(|state| state.powered_off = false);
    wait_for(&mut window, "/dev/sdx1");
    assert!(!shows(&window, "Everything on this drive"));
}

/// Puts an image in the open dialog, as the file picker would.
fn choose(window: &mut Harness<'_, TestApp>, path: &std::path::Path) {
    let (sender, picker) = std::sync::mpsc::channel();
    window.state_mut().restore.as_mut().unwrap().picker = Some(picker);
    let image = disker::image::open(path).map(|(_, image)| image);
    sender.send(image).unwrap();
    window.run_steps(3);
}

#[test]
fn writes_an_image_after_agreeing() {
    let folder = std::env::temp_dir().join(format!("disker-window-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (drive, image, large) = (
        folder.join("drive"),
        folder.join("small.iso"),
        folder.join("large.iso"),
    );
    std::fs::write(&drive, vec![0; 1_000_000]).unwrap();
    std::fs::write(&image, [7; 300_000]).unwrap();
    std::fs::write(&large, vec![7; 1_000_001]).unwrap();
    let (fake, mut window) = open(State {
        drive_file: Some(drive.clone()),
        ..State::default()
    });
    let disabled = |window: &Harness<'_, TestApp>, name: &str| {
        window.get_by_label(name).accesskit_node().is_disabled()
    };

    choose_from_menu(&mut window, "Restore image…");
    wait_for(&mut window, "Everything on this drive will be deleted:");
    assert!(disabled(&window, "Delete everything on Stick"));
    choose(&mut window, &large);
    assert!(shows(&window, "larger than the drive"));
    assert!(disabled(&window, "Delete everything on Stick"));

    choose(&mut window, &image);
    assert!(shows(&window, "small.iso (300 kB)"));
    assert!(shows(&window, "may not start from this image"));
    assert!(disabled(&window, "Write image"));
    click(&mut window, "Delete everything on Stick");
    // Another image needs agreeing again.
    choose(&mut window, &image);
    assert!(disabled(&window, "Write image"));
    click(&mut window, "Delete everything on Stick");
    assert!(fake.calls().is_empty());

    click(&mut window, "Write image");
    wait_for(
        &mut window,
        "small.iso was written. The check found no errors.",
    );
    assert_eq!(std::fs::read(&drive).unwrap()[..300_000], [7; 300_000]);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn closing_the_window_waits_for_writing() {
    let (_fake, mut window) = open(State::default());
    let close = |window: &mut Harness<'_, TestApp>| {
        let viewport = window.input().viewport_id;
        let info = window.input_mut().viewports.entry(viewport).or_default();
        info.events.push(egui::ViewportEvent::Close);
        window.step();
        window.output().viewport_output[&viewport]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    };
    assert!(!close(&mut window), "nothing to wait for");

    let writing = super::Writing {
        image: "test.iso".to_owned(),
        cancel: Default::default(),
        progress: None,
        since: Instant::now(),
    };
    let app = window.state_mut();
    app.writing.insert(fake::DRIVE.to_owned(), writing);
    assert!(close(&mut window));
    wait_for(&mut window, "An image is still being written.");

    // While the window is minimised, only `logic` runs.
    let mut input = egui::RawInput::default();
    let info = input.viewports.entry(egui::ViewportId::ROOT).or_default();
    info.minimized = Some(true);
    info.events.push(egui::ViewportEvent::Close);
    let ctx = window.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let output = ctx.run_logic(&input, |ctx| {
        eframe::App::logic(&mut **window.state_mut(), ctx, &mut frame);
    });
    let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
    assert!(commands.contains(&egui::ViewportCommand::CancelClose));
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));

    // Erasing takes several steps, too.
    window.state_mut().writing.clear();
    assert!(!close(&mut window));
    window.state_mut().erasing.insert(fake::DRIVE.to_owned());
    assert!(close(&mut window));
    wait_for(&mut window, "This drive is still being erased.");
}

#[test]
fn a_tool_installed_meanwhile_is_noticed() {
    let (fake, mut window) = open(State {
        missing_tools: [("ntfs".to_owned(), "mkntfs".to_owned())].into(),
        ..State::default()
    });
    choose_from_menu(&mut window, "Erase drive…");
    wait_for(&mut window, "Needs mkntfs, which isn't installed");
    click(&mut window, "Cancel");
    fake.state.lock().unwrap().missing_tools.clear();
    choose_from_menu(&mut window, "Erase drive…");
    wait_for(&mut window, "Mostly for Windows");
}

#[test]
fn chooses_and_remembers_the_theme() {
    #[derive(Default)]
    struct Memory(std::collections::HashMap<String, String>);
    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    let (_fake, mut window) = open(State::default());
    let theme = |window: &Harness<'_, TestApp>| window.ctx.theme();
    assert_eq!(theme(&window), egui::Theme::Dark);
    click(&mut window, "Theme");
    click(&mut window, "Light");
    assert_eq!(theme(&window), egui::Theme::Light);

    let mut memory = Memory::default();
    eframe::App::save(&mut **window.state_mut(), &mut memory);
    let saved = eframe::get_value(&memory, super::THEME);
    assert_eq!(saved, Some(egui::ThemePreference::Light));
}

#[test]
fn describes_progress() {
    let progress = |done| super::Progress {
        phase: disker::image::Phase::Writing,
        done,
        total: 3_000_000_000,
    };
    let text = super::dialogs::progress_text;
    assert_eq!(text(progress(0), 60.0), "0 B of 3.0 GB");
    assert_eq!(
        text(progress(1_000_000_000), 100.0),
        "1.0 GB of 3.0 GB · 10.0 MB/s · about 4 min left"
    );
    assert!(text(progress(2_990_000_000), 100.0).ends_with("less than a minute left"));
}
