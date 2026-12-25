//! Runs actions against a stand-in for UDisks2.

mod fake;

use std::fs;
use std::path::PathBuf;

use disker::format::FileSystem;
use disker::image::{Cancel, Phase};
use disker::model::Target;
use disker::worker::{Action, Command, Update};
use fake::{BLOCKS, DRIVE, Fake, SIBLING, State};

fn volume(name: &str) -> String {
    format!("{BLOCKS}{name}")
}

#[test]
fn mounts_normally_and_read_only() {
    let fake = Fake::start(State::default());
    assert!(fake.drives()[0].safe_to_unplug());

    let mount = |name: &str, read_only| Action::Mount {
        volume: volume(name),
        read_only,
    };
    let (drive, error) = fake.run(mount("sdx1", false));
    assert_eq!(error, None);
    assert!(!drive.unwrap().safe_to_unplug());
    fake.run(mount("sdx2", true));
    fake.run(Action::Unmount {
        volume: volume("sdx1"),
    });
    let (drive, error) = fake.run(mount("sdx1", true));
    assert_eq!(error, None);
    assert!(drive.unwrap().volumes[0].is_mounted());
    assert_eq!(
        fake.calls(),
        [
            "Mount sdx1",
            "Mount sdx2 options=ro,noload",
            "Unmount sdx1",
            "Mount sdx1 options=ro",
        ]
    );
}

#[test]
fn unmount_all_also_locks_and_makes_it_safe() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "sdx2", "dmx"].map(String::from).into(),
        unlocked: true,
        ..State::default()
    });
    assert!(!fake.drives()[0].safe_to_unplug());
    let (drive, error) = fake.run(Action::UnmountAll);
    assert_eq!(error, None);
    assert!(drive.unwrap().safe_to_unplug());
    assert_eq!(
        fake.calls(),
        ["Unmount sdx1", "Unmount sdx2", "Unmount dmx", "Lock sdx3"]
    );
}

#[test]
fn a_busy_volume_is_reported_and_never_forced() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "sdx2"].map(String::from).into(),
        failures: [("sdx1".to_owned(), "DeviceBusy")].into(),
        ..State::default()
    });
    fake.drives();
    let (drive, error) = fake.run(Action::UnmountAll);
    assert!(error.unwrap().contains("still being used"));
    let drive = drive.unwrap();
    assert!(!drive.safe_to_unplug());
    assert!(drive.volumes[0].is_mounted());
    assert!(!drive.volumes[1].is_mounted(), "the other one is unmounted");
    assert_eq!(fake.calls(), ["Unmount sdx1", "Unmount sdx2"]);
}

#[test]
fn cancelled_password_and_missing_volumes() {
    let fake = Fake::start(State {
        failures: [("sdx1".to_owned(), "NotAuthorizedDismissed")].into(),
        ..State::default()
    });
    fake.drives();
    let (_, error) = fake.run(Action::Mount {
        volume: volume("sdx1"),
        read_only: false,
    });
    assert_eq!(error.as_deref(), Some(""), "cancelling needs no message");
    fake.calls();

    let (_, error) = fake.run(Action::Unmount {
        volume: volume("sdz1"),
    });
    assert!(error.unwrap().contains("no longer there"));
    assert!(fake.calls().is_empty());
}

#[test]
fn power_off_unmounts_first() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "dmx"].map(String::from).into(),
        unlocked: true,
        ..State::default()
    });
    fake.drives();
    let (_, error) = fake.run(Action::PowerOff { also: vec![] });
    assert_eq!(error, None);
    assert_eq!(
        fake.calls(),
        ["Unmount sdx1", "Unmount dmx", "Lock sdx3", "PowerOff Stick"]
    );
}

#[test]
fn power_off_and_eject_stop_when_something_is_busy() {
    let fake = Fake::start(State {
        mounted: ["sdx1".to_owned()].into(),
        failures: [("sdx1".to_owned(), "DeviceBusy")].into(),
        ..State::default()
    });
    fake.drives();
    for action in [Action::PowerOff { also: vec![] }, Action::Eject] {
        let (_, error) = fake.run(action);
        assert!(error.unwrap().contains("still being used"));
        assert_eq!(fake.calls(), ["Unmount sdx1"]);
    }
}

#[test]
fn power_off_needs_consent_for_other_drives_in_the_device() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "sdy"].map(String::from).into(),
        sibling: true,
        ..State::default()
    });
    fake.drives();
    let (_, error) = fake.run(Action::PowerOff { also: vec![] });
    assert!(error.unwrap().contains("same USB device"));
    assert!(fake.calls().is_empty());

    let also = vec![SIBLING.to_owned()];
    let (_, error) = fake.run(Action::PowerOff { also });
    assert_eq!(error, None);
    assert_eq!(
        fake.calls(),
        ["Unmount sdx1", "Unmount sdy", "PowerOff Stick"]
    );
}

#[test]
fn eject_leaves_other_drives_alone() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "sdy"].map(String::from).into(),
        sibling: true,
        ..State::default()
    });
    fake.drives();
    let (drive, error) = fake.run(Action::Eject);
    assert_eq!(error, None);
    assert!(!drive.unwrap().has_media());
    assert_eq!(fake.calls(), ["Unmount sdx1", "Eject Stick"]);
}

#[test]
fn announced_changes_show_up_without_waiting_for_the_refresh() {
    let fake = Fake::start(State::default());
    fake.drives();
    let start = std::time::Instant::now();
    fake.change(|state| state.powered_off = true);
    assert!(fake.drives().is_empty());
    assert!(
        start.elapsed().as_secs() < 5,
        "the refresh takes 10 seconds"
    );
}

/// The made-up drive, as a user sees it.
fn target() -> Target {
    Target {
        id: DRIVE.to_owned(),
        device: "/dev/sdx".to_owned(),
        size: 1_000_000,
        sequence: None,
    }
}

fn erase(filesystem: FileSystem, label: &str) -> Action {
    Action::Erase {
        target: target(),
        filesystem,
        label: label.to_owned(),
    }
}

#[test]
fn erase_unmounts_and_leaves_one_named_partition() {
    let fake = Fake::start(State {
        mounted: ["sdx1", "dmx", "sdy"].map(String::from).into(),
        unlocked: true,
        sibling: true,
        ..State::default()
    });
    fake.drives();
    let (drive, error) = fake.run(erase(FileSystem::Fat32, "music"));
    assert_eq!(error, None);
    let drive = drive.unwrap();
    assert_eq!(drive.volumes.len(), 1);
    assert_eq!(drive.volumes[0].name, "MUSIC");
    assert!(drive.volumes[0].can_mount());
    assert_eq!(
        fake.calls(),
        [
            "Unmount sdx1",
            "Unmount dmx",
            "Lock sdx3",
            "Format sdx dos",
            "CreatePartitionAndFormat sdx vfat label=MUSIC update-partition-type=true",
        ],
        "the other drive in the device is left alone"
    );

    fake.run(erase(FileSystem::Ext4, ""));
    assert_eq!(
        fake.calls()[1],
        "CreatePartitionAndFormat sdx ext4 label= take-ownership=true update-partition-type=true"
    );
}

/// Every reason to refuse must be found before anything is changed.
#[test]
fn erase_refuses_without_touching_the_drive() {
    let fake = Fake::start(State {
        missing_tools: [("ntfs".to_owned(), "mkntfs".to_owned())].into(),
        ..State::default()
    });
    fake.drives();
    let mut other_size = erase(FileSystem::ExFat, "");
    if let Action::Erase { target, .. } = &mut other_size {
        target.size += 1;
    }
    let mut other_device = erase(FileSystem::ExFat, "");
    if let Action::Erase { target, .. } = &mut other_device {
        target.device = "/dev/sdz".to_owned();
    }
    let mut plugged_in_again = erase(FileSystem::ExFat, "");
    if let Action::Erase { target, .. } = &mut plugged_in_again {
        target.sequence = Some(1);
    }
    for (action, reason) in [
        (other_size, "changed since"),
        (other_device, "changed since"),
        (plugged_in_again, "changed since"),
        (erase(FileSystem::Ntfs, ""), "mkntfs"),
        (erase(FileSystem::ExFat, "much too long"), "at most 11"),
    ] {
        let (_, error) = fake.run(action);
        assert!(error.unwrap().contains(reason), "{reason}");
        assert!(fake.calls().is_empty(), "{reason}");
    }

    fake.change(|state| state.read_only = true);
    let (_, error) = fake.run(erase(FileSystem::ExFat, ""));
    assert!(error.unwrap().contains("can't be erased"));
    assert!(fake.calls().is_empty());
}

#[test]
fn erase_never_formats_a_busy_drive() {
    let fake = Fake::start(State {
        mounted: ["sdx2".to_owned()].into(),
        failures: [("sdx2".to_owned(), "DeviceBusy")].into(),
        ..State::default()
    });
    fake.drives();
    let (_, error) = fake.run(erase(FileSystem::ExFat, ""));
    assert!(error.unwrap().contains("still being used"));
    assert_eq!(fake.calls(), ["Unmount sdx2"]);
}

#[test]
fn erase_explains_when_it_stops_halfway() {
    let fake = Fake::start(State {
        failures: [("CreatePartitionAndFormat sdx".to_owned(), "Failed")].into(),
        ..State::default()
    });
    fake.drives();
    let (drive, error) = fake.run(erase(FileSystem::ExFat, ""));
    let error = error.unwrap();
    assert!(error.contains("was erased, but"), "{error}");
    assert!(drive.unwrap().volumes.is_empty());
}

/// A made-up drive that is really a file, and an image to put on it.
struct Files {
    folder: PathBuf,
    drive: PathBuf,
    image: PathBuf,
}

impl Files {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("disker-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (drive, image) = (folder.join("drive"), folder.join("test.iso"));
        fs::write(&drive, vec![0xee; 1_000_000]).unwrap();
        fs::write(&image, [7; 300_000]).unwrap();
        Self {
            folder,
            drive,
            image,
        }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn restore(image: PathBuf, cancel: Cancel) -> Action {
    Action::Restore {
        target: target(),
        image,
        cancel,
    }
}

#[test]
fn restore_unmounts_writes_and_checks() {
    let files = Files::new("restore");
    let fake = Fake::start(State {
        mounted: ["sdx1".to_owned()].into(),
        drive_file: Some(files.drive.clone()),
        ..State::default()
    });
    fake.drives();
    let cancel = Cancel::default();
    let command = Command {
        drive: DRIVE.to_owned(),
        action: restore(files.image.clone(), cancel.clone()),
    };
    fake.worker.commands.send(command).unwrap();
    let mut finished_phases = Vec::new();
    loop {
        match fake.next() {
            Update::Progress { progress, .. } if progress.done == progress.total => {
                assert_eq!(progress.total, 300_000);
                finished_phases.push(progress.phase);
            }
            Update::Finished { error, .. } => {
                assert_eq!(error, None);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(finished_phases, [Phase::Writing, Phase::Checking]);
    assert!(!cancel.is_cancelled(), "finishing isn't cancelling");
    let written = fs::read(&files.drive).unwrap();
    assert!(written[..300_000].iter().all(|b| *b == 7));
    assert!(written[300_000..].iter().all(|b| *b == 0xee));
    let flags = 0o200 | 0o2000000; // O_EXCL and O_CLOEXEC
    assert_eq!(
        fake.calls(),
        [
            "Unmount sdx1".to_owned(),
            format!("OpenDevice sdx rw flags={flags}"),
            "Rescan sdx".to_owned(),
        ]
    );
}

#[test]
fn restore_refuses_without_touching_the_drive() {
    let files = Files::new("refuse");
    let fake = Fake::start(State {
        drive_file: Some(files.drive.clone()),
        ..State::default()
    });
    fake.drives();
    let large = files.folder.join("large.iso");
    fs::write(&large, vec![1; 1_000_001]).unwrap();
    let packed = files.folder.join("packed.iso");
    fs::write(&packed, b"PK\x03\x04").unwrap();
    for (image, reason) in [
        (large, "doesn't fit"),
        (packed, "compressed"),
        (files.folder.join("none.iso"), "Can't read"),
    ] {
        let (_, error) = fake.run(restore(image, Cancel::default()));
        assert!(error.unwrap().contains(reason), "{reason}");
        assert!(fake.calls().is_empty(), "{reason}");
    }
    let mut other_size = restore(files.image.clone(), Cancel::default());
    if let Action::Restore { target, .. } = &mut other_size {
        target.size += 1;
    }
    let (_, error) = fake.run(other_size);
    assert!(error.unwrap().contains("changed since"));
    assert!(fake.calls().is_empty());
}

#[test]
fn restore_stops_for_busy_drives_refused_passwords_and_cancelling() {
    let files = Files::new("stop");
    let cancelled = Cancel::default();
    cancelled.cancel();
    for (mounted, failure, cancel, expected) in [
        (
            true,
            Some(("sdx1", "DeviceBusy")),
            Cancel::default(),
            "still being used",
        ),
        (
            false,
            Some(("OpenDevice sdx", "NotAuthorizedDismissed")),
            Cancel::default(),
            "",
        ),
        (false, None, cancelled, ""),
    ] {
        let fake = Fake::start(State {
            mounted: mounted.then(|| "sdx1".to_owned()).into_iter().collect(),
            failures: failure
                .map(|(call, error)| (call.to_owned(), error))
                .into_iter()
                .collect(),
            drive_file: Some(files.drive.clone()),
            ..State::default()
        });
        fake.drives();
        let (_, error) = fake.run(restore(files.image.clone(), cancel));
        let error = error.unwrap();
        assert!(error.contains(expected) && error.is_empty() == expected.is_empty());
        let content = fs::read(&files.drive).unwrap();
        assert!(content.iter().all(|b| *b == 0xee), "nothing was written");
        assert!(!fake.calls().iter().any(|c| c.starts_with("Format")));
    }
}

#[test]
fn failed_restore_leaves_an_empty_drive() {
    let files = Files::new("failed");
    let fake = Fake::start(State {
        drive_file: Some("/dev/full".into()),
        ..State::default()
    });
    fake.drives();
    let (drive, error) = fake.run(restore(files.image.clone(), Cancel::default()));
    let error = error.unwrap();
    assert!(
        error.contains("failed") && error.contains("Erase it"),
        "{error}"
    );
    assert!(drive.unwrap().volumes.is_empty());
    assert_eq!(fake.calls()[1..], ["Format sdx empty", "Rescan sdx"]);
}

/// Another drive could have its device name by then.
#[test]
fn never_writes_when_the_drive_was_unplugged_meanwhile() {
    let files = Files::new("unplugged");
    for (unplug_at, action, calls) in [
        ("Unmount", erase(FileSystem::ExFat, ""), 1),
        (
            "Unmount",
            restore(files.image.clone(), Cancel::default()),
            1,
        ),
        (
            "OpenDevice",
            restore(files.image.clone(), Cancel::default()),
            2,
        ),
    ] {
        let fake = Fake::start(State {
            mounted: ["sdx1".to_owned()].into(),
            unplug_at: Some(unplug_at),
            drive_file: Some(files.drive.clone()),
            ..State::default()
        });
        fake.drives();
        let (_, error) = fake.run(action);
        assert!(error.unwrap().contains("no longer connected"));
        assert_eq!(fake.calls().len(), calls, "nothing after {unplug_at}");
        let content = fs::read(&files.drive).unwrap();
        assert!(content.iter().all(|b| *b == 0xee), "nothing was written");
    }
}
