//! A stand-in for UDisks2 on a private D-Bus, so no real drive is touched.

#![allow(dead_code)] // Each user of this file needs a different part of it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use disker::model::{Drive, Interfaces};
use disker::worker::{Action, Command, Update, Worker, start_on};
use futures_util::StreamExt;
use tokio::sync::Notify;
use zbus::message::Type;
use zbus::{Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

pub const DRIVE: &str = "/org/freedesktop/UDisks2/drives/Stick";
pub const SIBLING: &str = "/org/freedesktop/UDisks2/drives/Card";
pub const BLOCKS: &str = "/org/freedesktop/UDisks2/block_devices/";
const WAIT: Duration = Duration::from_secs(10);

type Options = HashMap<String, OwnedVariant>;

#[derive(Default)]
pub struct State {
    pub mounted: HashSet<String>,
    pub unlocked: bool,
    /// Adds a second drive, sdy, in the same USB device.
    pub sibling: bool,
    /// The media was ejected.
    pub ejected: bool,
    /// The USB device was powered off.
    pub powered_off: bool,
    /// The USB device is unplugged when this method is called.
    pub unplug_at: Option<&'static str>,
    pub read_only: bool,
    /// The file that `OpenDevice` hands out instead of a real drive.
    pub drive_file: Option<PathBuf>,
    /// Programs that aren't installed, by filesystem.
    pub missing_tools: HashMap<String, String>,
    /// The old partitions are gone.
    pub erased: bool,
    /// Filesystem and label of the partition created after erasing.
    pub created: Option<(String, String)>,
    /// Error name to answer calls with, by device or by "Method device".
    pub failures: HashMap<String, &'static str>,
    pub calls: Vec<String>,
}

/// Three partitions: sdx1 (vfat), sdx2 (ext4) and sdx3 (encrypted, dm-x).
pub struct Fake {
    pub address: String,
    pub state: Arc<Mutex<State>>,
    pub worker: Worker,
    changed: Arc<Notify>,
    bus: Child,
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.bus.kill();
        let _ = self.bus.wait();
    }
}

impl Fake {
    pub fn start(state: State) -> Self {
        let mut bus = Process::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon is needed for this test");
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();

        let state = Arc::new(Mutex::new(state));
        let changed = Arc::new(Notify::new());
        let (ready, wait) = std::sync::mpsc::channel();
        std::thread::spawn({
            let (state, address) = (state.clone(), address.clone());
            let changed = changed.clone();
            move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(serve(address, state, changed, ready))
            }
        });
        wait.recv_timeout(WAIT).unwrap();
        let worker = start_on(Some(address.clone()), || {});
        Self {
            address,
            state,
            worker,
            changed,
            bus,
        }
    }

    pub fn next(&self) -> Update {
        loop {
            match self.worker.updates.recv_timeout(WAIT).unwrap() {
                Update::MissingTools(_) => {}
                update => return update,
            }
        }
    }

    pub fn drives(&self) -> Vec<Drive> {
        match self.next() {
            Update::Drives(drives) => drives,
            other => panic!("expected drives, got {other:?}"),
        }
    }

    /// Runs an action and returns the drive afterwards, if it changed.
    pub fn run(&self, action: Action) -> (Option<Drive>, Option<String>) {
        let command = Command {
            drive: DRIVE.to_owned(),
            action,
        };
        self.worker.commands.send(command).unwrap();
        let mut latest = None;
        loop {
            match self.next() {
                Update::Drives(drives) => latest = drives.into_iter().find(|d| d.id == DRIVE),
                Update::MissingTools(_) => unreachable!(),
                Update::Progress { .. } => {}
                Update::Finished { drive, error } => {
                    assert_eq!(drive, DRIVE);
                    return (latest, error);
                }
                Update::Disconnected(error) => panic!("{error}"),
            }
        }
    }

    /// Changes something and announces it, as when a drive is plugged in.
    pub fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
        self.changed.notify_one();
    }

    pub fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().calls)
    }
}

async fn serve(
    address: String,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
    ready: std::sync::mpsc::Sender<()>,
) {
    let connection = zbus::connection::Builder::address(address.as_str())
        .build()
        .await
        .unwrap();
    let mut messages = MessageStream::from(&connection);
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &("org.freedesktop.UDisks2", 0u32),
        )
        .await
        .unwrap();
    ready.send(()).unwrap();

    loop {
        let message = tokio::select! {
            message = messages.next() => message,
            () = changed.notified() => {
                connection
                    .emit_signal(
                        None::<&str>,
                        "/org/freedesktop/UDisks2",
                        "org.freedesktop.DBus.ObjectManager",
                        "InterfacesAdded",
                        &(),
                    )
                    .await
                    .unwrap();
                continue;
            }
        };
        let Some(Ok(message)) = message else { return };
        if message.message_type() != Type::MethodCall {
            continue;
        }
        let header = message.header();
        let member = header.member().unwrap().to_string();
        if member == "GetManagedObjects" {
            let body = objects(&state.lock().unwrap());
            connection.reply(&header, &body).await.unwrap();
            continue;
        }
        if member == "CanFormat" {
            let body = message.body();
            let filesystem: String = body.deserialize().unwrap();
            let tool = state
                .lock()
                .unwrap()
                .missing_tools
                .get(&filesystem)
                .cloned();
            let answer = (tool.is_none(), tool.unwrap_or_default());
            connection.reply(&header, &(answer,)).await.unwrap();
            continue;
        }
        let device = header
            .path()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned();
        let result = handle(&mut state.lock().unwrap(), &member, &device, &message);
        match result {
            Ok(()) if member == "Mount" => connection.reply(&header, &"/mnt").await.unwrap(),
            Ok(()) if member == "OpenDevice" => {
                let file = state.lock().unwrap().drive_file.clone().unwrap();
                let file = File::options().read(true).write(true).open(file).unwrap();
                let file = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(file));
                connection.reply(&header, &file).await.unwrap();
            }
            Ok(()) => connection.reply(&header, &()).await.unwrap(),
            Err(name) => {
                let name = format!("org.freedesktop.UDisks2.Error.{name}");
                connection
                    .reply_error(&header, name.as_str(), &"details")
                    .await
                    .unwrap();
            }
        }
    }
}

fn handle(
    state: &mut State,
    member: &str,
    device: &str,
    message: &Message,
) -> Result<(), &'static str> {
    let body = message.body();
    let (details, options): (String, Options) = match member {
        "Format" | "OpenDevice" => body.deserialize().unwrap(),
        "CreatePartitionAndFormat" => {
            let (start, size, kind, name, table_options, filesystem, options): (
                u64,
                u64,
                String,
                String,
                Options,
                String,
                Options,
            ) = body.deserialize().unwrap();
            assert!(kind.is_empty() && name.is_empty() && table_options.is_empty());
            assert_eq!((start, size), (1_048_576, 0));
            (filesystem, options)
        }
        _ => (String::new(), body.deserialize().unwrap()),
    };
    let mut call = format!("{member} {device}");
    if !details.is_empty() {
        call += &format!(" {details}");
    }
    let options: BTreeMap<String, String> = options
        .into_iter()
        .map(|(key, value)| {
            let value: Variant<'static> = value.into();
            let text = match bool::try_from(&value) {
                Ok(flag) => flag.to_string(),
                Err(_) => match i32::try_from(&value) {
                    Ok(number) => number.to_string(),
                    Err(_) => String::try_from(&value).unwrap(),
                },
            };
            (key, text)
        })
        .collect();
    for (key, value) in &options {
        call += &format!(" {key}={value}");
    }
    state.calls.push(call);
    if state.unplug_at == Some(member) {
        state.powered_off = true;
    }
    let failure = state
        .failures
        .get(device)
        .or_else(|| state.failures.get(&format!("{member} {device}")));
    if let Some(error) = failure {
        return Err(error);
    }
    match member {
        "Mount" => {
            state.mounted.insert(device.to_owned());
        }
        "Unmount" => {
            if !state.mounted.remove(device) {
                return Err("NotMounted");
            }
        }
        "Lock" => state.unlocked = false,
        "OpenDevice" | "Rescan" => {}
        "Format" => {
            assert!(
                !state.mounted.iter().any(|name| name.starts_with("sdx")),
                "formatted while mounted"
            );
            state.erased = true;
            state.created = None;
        }
        "CreatePartitionAndFormat" => {
            assert!(state.erased);
            state.created = Some((details, options["label"].clone()));
        }
        "Eject" => state.ejected = true,
        "PowerOff" => state.powered_off = true,
        other => panic!("unexpected call to {other}"),
    }
    Ok(())
}

fn objects(state: &State) -> HashMap<OwnedObjectPath, Interfaces> {
    let mut all: HashMap<OwnedObjectPath, Interfaces> = HashMap::new();
    let mut set = |path: &str, interface: &str, name: &str, value: Variant<'static>| {
        all.entry(OwnedObjectPath::try_from(path).unwrap())
            .or_default()
            .entry(format!("org.freedesktop.UDisks2.{interface}"))
            .or_default()
            .insert(name.to_owned(), value.try_into_owned().unwrap());
    };
    let path = |p: &str| Variant::from(OwnedObjectPath::try_from(p).unwrap());
    let bytes = |s: String| [s.as_bytes(), b"\0"].concat();

    if state.powered_off {
        return HashMap::new();
    }
    let mut drives = vec![(DRIVE, "Stick")];
    if state.sibling {
        drives.push((SIBLING, "Card"));
    }
    for (drive, model) in drives {
        set(drive, "Drive", "Model", model.to_owned().into());
        set(drive, "Drive", "ConnectionBus", "usb".to_owned().into());
        set(drive, "Drive", "SiblingId", "/usb1".to_owned().into());
        for name in ["CanPowerOff", "Ejectable", "MediaRemovable"] {
            set(drive, "Drive", name, true.into());
        }
    }
    if state.ejected {
        let block = format!("{BLOCKS}sdx");
        set(
            &block,
            "Block",
            "Device",
            bytes("/dev/sdx".to_owned()).into(),
        );
        set(&block, "Block", "Drive", path(DRIVE));
        return all;
    }

    let mut blocks = vec![
        ("sdx", ""),
        ("sdx1", "vfat"),
        ("sdx2", "ext4"),
        ("sdx3", "crypto_LUKS"),
    ];
    if state.erased {
        blocks.truncate(1);
        if let Some((filesystem, label)) = &state.created {
            blocks.push(("sdx1", filesystem));
            let block = format!("{BLOCKS}sdx1");
            set(&block, "Block", "IdLabel", label.clone().into());
        }
    } else if state.unlocked {
        blocks.push(("dmx", "ext4"));
    }
    if state.sibling {
        blocks.push(("sdy", "vfat"));
    }
    for (number, (name, id_type)) in blocks.into_iter().enumerate() {
        let block = format!("{BLOCKS}{name}");
        let is_dm = name == "dmx";
        let owner = match name {
            "dmx" => "/",
            "sdy" => SIBLING,
            _ => DRIVE,
        };
        set(
            &block,
            "Block",
            "Device",
            bytes(format!("/dev/{name}")).into(),
        );
        set(&block, "Block", "Size", 1_000_000u64.into());
        set(&block, "Block", "IdType", id_type.to_owned().into());
        set(&block, "Block", "Drive", path(owner));
        set(&block, "Block", "ReadOnly", state.read_only.into());
        if is_dm {
            let backing = path(&format!("{BLOCKS}sdx3"));
            set(&block, "Block", "CryptoBackingDevice", backing);
        } else if owner == DRIVE && number > 0 {
            set(&block, "Partition", "Table", path(&format!("{BLOCKS}sdx")));
            set(&block, "Partition", "Number", (number as u32).into());
            set(&block, "Partition", "Offset", (number as u64).into());
        }
        if matches!(id_type, "vfat" | "exfat" | "ntfs" | "ext4") {
            let points: Vec<Vec<u8>> = state
                .mounted
                .get(name)
                .map(|name| bytes(format!("/nonexistent/{name}")))
                .into_iter()
                .collect();
            set(&block, "Filesystem", "MountPoints", points.into());
        }
        if id_type == "crypto_LUKS" {
            set(
                &block,
                "Encrypted",
                "HintEncryptionType",
                "LUKS".to_owned().into(),
            );
        }
    }
    all
}
