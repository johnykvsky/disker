//! Everything that changes a drive, done through UDisks2.
//!
//! Nothing here ever asks UDisks2 to force an unmount.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::fs::OFlags;
use tokio::sync::mpsc::UnboundedSender;
use zbus::{Connection, DynamicType, Message, Variant};

use crate::format::{FileSystem, partition_table};
use crate::host::{programs_using, sequence_of};
use crate::image::{self, Cancel, CopyError, Phase, Progress};
use crate::model::{Drive, Encryption, Target, Volume};
use crate::worker::{Action, Command, SERVICE, Update, snapshot};

type Options = HashMap<&'static str, Variant<'static>>;

const MANAGER_PATH: &str = "/org/freedesktop/UDisks2/Manager";
const MANAGER: &str = "org.freedesktop.UDisks2.Manager";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const PARTITION_TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";

/// Performs an action. The error is ready to show to the user, and empty when
/// they cancelled it themselves.
pub async fn perform(
    connection: &Connection,
    command: &Command,
    progress: &UnboundedSender<Update>,
) -> Result<(), String> {
    // Look again: what the user clicked on may have been unplugged, and
    // another drive may have taken over its device name.
    let drives = snapshot(connection).await.map_err(|e| e.to_string())?;
    let drive = drives
        .iter()
        .find(|d| d.id == command.drive)
        .ok_or("The drive is no longer connected.")?;

    match &command.action {
        Action::Mount { volume, read_only } => {
            mount(connection, find(drive, volume)?, *read_only).await
        }
        Action::Unmount { volume } => unmount(connection, find(drive, volume)?).await,
        Action::UnmountAll => unmount_all(connection, drive).await,
        Action::Eject => {
            if !drive.can_eject {
                return Err(format!("{} can't be ejected.", drive.name));
            }
            release(connection, &[drive]).await?;
            call(connection, &drive.id, DRIVE, "Eject", &Options::new())
                .await
                .map_err(|error| error.explain(&format!("Can't eject {}", drive.name)))
        }
        Action::PowerOff { also } => {
            if !drive.can_power_off {
                return Err(format!("{} can't be powered off.", drive.name));
            }
            let mut affected = vec![drive];
            for sibling in drive.siblings(&drives) {
                if sibling.system {
                    return Err(format!(
                        "{} is part of the same USB device and holds the running system.",
                        sibling.name
                    ));
                }
                if !also.contains(&sibling.id) {
                    return Err(format!(
                        "{} is part of the same USB device and was only just found. Try again to power off both.",
                        sibling.name
                    ));
                }
                affected.push(sibling);
            }
            release(connection, &affected).await?;
            call(connection, &drive.id, DRIVE, "PowerOff", &Options::new())
                .await
                .map_err(|error| error.explain(&format!("Can't power off {}", drive.name)))
        }
        Action::Erase {
            target,
            filesystem,
            label,
        } => {
            check_target(drive, target)?;
            erase(connection, drive, *filesystem, label).await
        }
        Action::Restore {
            target,
            image,
            cancel,
        } => {
            check_target(drive, target)?;
            restore(connection, drive, image, cancel, progress).await
        }
    }
}

/// Whether we may destroy what is on this drive, and whether it is still the
/// one the user agreed to.
fn check_target(drive: &Drive, target: &Target) -> Result<(), String> {
    if !drive.can_erase() {
        return Err(format!("{} can't be erased.", drive.name));
    }
    if drive.target() != *target {
        return Err(format!(
            "{} changed since you chose it. Nothing on it was changed.",
            drive.name
        ));
    }
    if drive.busy {
        return Err(format!(
            "{} is busy. Nothing on it was changed. Try again in a moment.",
            drive.name
        ));
    }
    Ok(())
}

/// Finds the same drive again. Meanwhile it may have been unplugged, and another
/// one plugged in may have got its device name.
async fn look_again(connection: &Connection, drive: &Drive) -> Result<Drive, String> {
    let now = snapshot(connection).await.map_err(|e| e.to_string())?;
    now.into_iter()
        .find(|d| d.target() == drive.target() && d.block == drive.block)
        .ok_or_else(|| format!("{} is no longer connected.", drive.name))
}

/// Stops the copying thread if the action itself is dropped before it ends.
struct CancelOnDrop(Option<Cancel>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(cancel) = &self.0 {
            cancel.cancel();
        }
    }
}

async fn restore(
    connection: &Connection,
    drive: &Drive,
    path: &Path,
    cancel: &Cancel,
    progress: &UnboundedSender<Update>,
) -> Result<(), String> {
    let (source, image) = image::open(path)?;
    if image.size > drive.size {
        return Err(format!("{} doesn't fit on {}.", image.name(), drive.name));
    }
    let real_path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if drive
        .volumes
        .iter()
        .flat_map(|v| &v.mount_points)
        .any(|point| real_path.starts_with(point))
    {
        return Err(format!(
            "{} is stored on {} itself. Copy it somewhere else first.",
            image.name(),
            drive.name
        ));
    }

    release(connection, &[drive]).await?;
    let what = format!("Can't write to {}", drive.name);
    let target = open_drive(connection, &drive.block)
        .await
        .map_err(|error| error.explain(&what))?;
    // The password question may have been open for a while, and UDisks2 opened
    // whatever has the device name now.
    look_again(connection, drive).await?;
    if sequence_of(&target) != drive.sequence {
        return Err(format!(
            "Another drive took the place of {}. Nothing was written to it.",
            drive.name
        ));
    }
    if cancel.is_cancelled() {
        return Err(String::new());
    }
    let _awake = stay_awake(connection).await;

    let mut guard = CancelOnDrop(Some(cancel.clone()));
    let (cancel, sender, id) = (cancel.clone(), progress.clone(), drive.id.clone());
    let copying = tokio::task::spawn_blocking(move || {
        let mut last: Option<(Phase, Instant)> = None;
        let mut report = |progress: Progress| {
            let is_new = last.is_none_or(|(phase, time)| {
                phase != progress.phase || time.elapsed() >= Duration::from_millis(100)
            });
            if is_new || progress.done == progress.total {
                last = Some((progress.phase, Instant::now()));
                let _ = sender.send(Update::Progress {
                    drive: id.clone(),
                    progress,
                });
            }
        };
        image::write(&source, &target, image.size, &cancel, &mut report)
            .map_err(|error| (Phase::Writing, error))?;
        image::check(&source, &target, image.size, &cancel, &mut report)
            .map_err(|error| (Phase::Checking, error))
        // The drive is closed here, before anything else is done with it.
    });
    let result = copying
        .await
        .unwrap_or_else(|error| Err((Phase::Writing, CopyError::Drive(error.into()))));

    // The window reads this flag to tell whether the user skipped the check.
    guard.0 = None;

    if let Err((Phase::Writing, _)) = result
        && look_again(connection, drive).await.is_ok()
    {
        // Half an image can look like a working drive. Leave an empty one.
        let empty = ("empty", Options::new());
        let _ = call(connection, &drive.block, BLOCK, "Format", &empty).await;
    }
    // Makes Linux look for the new partitions.
    let _ = call(connection, &drive.block, BLOCK, "Rescan", &Options::new()).await;

    let name = &drive.name;
    match result {
        Ok(()) | Err((Phase::Checking, CopyError::Cancelled)) => Ok(()),
        Err((Phase::Writing, error)) => {
            let reason = match error {
                CopyError::Cancelled => "Writing was cancelled.".to_owned(),
                CopyError::Image(error) => format!("The image couldn't be read: {error}."),
                CopyError::Drive(error) => format!("Writing to {name} failed: {error}."),
                CopyError::Different => unreachable!("only found when checking"),
            };
            Err(format!(
                "{reason} What was on {name} is gone. Erase it to use it again."
            ))
        }
        Err((Phase::Checking, error)) => {
            let reason = match error {
                CopyError::Image(error) => {
                    format!("the image couldn't be read again to check it: {error}")
                }
                CopyError::Drive(error) => format!("reading it back failed: {error}"),
                _ => "what is on it differs from the image".to_owned(),
            };
            Err(format!(
                "{name} was written, but {reason}. Don't rely on it. Try again, or use another drive."
            ))
        }
    }
}

/// Opens the whole drive for reading and writing. Asks for a password. While
/// it is open, nothing else can mount it.
async fn open_drive(connection: &Connection, block: &str) -> Result<File, CallError> {
    let flags = (OFlags::EXCL | OFlags::CLOEXEC).bits() as i32;
    let body = ("rw", Options::from([("flags", Variant::from(flags))]));
    let reply = request(connection, block, BLOCK, "OpenDevice", &body).await?;
    let drive: zbus::OwnedFd = reply.body().deserialize()?;
    Ok(File::from(std::os::fd::OwnedFd::from(drive)))
}

/// Keeps the computer from going to sleep until the result is dropped.
async fn stay_awake(connection: &Connection) -> Option<zbus::OwnedFd> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "Inhibit",
            &("sleep:idle", "Disker", "Writing a disk image", "block"),
        )
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

/// Everything that can be checked is checked before the first change.
async fn erase(
    connection: &Connection,
    drive: &Drive,
    filesystem: FileSystem,
    label: &str,
) -> Result<(), String> {
    if !filesystem.fits(drive.size) {
        return Err(format!(
            "{} is too large for {}.",
            drive.name,
            filesystem.name()
        ));
    }
    let label = filesystem.check_label(label)?;
    let what = format!("Can't erase {}", drive.name);
    if let Some(tool) = missing_tool(connection, filesystem)
        .await
        .map_err(|error| error.explain(&what))?
    {
        return Err(format!(
            "{} needs the program {tool}, which isn't installed. Nothing was erased.",
            filesystem.name()
        ));
    }

    // UDisks2 may not refuse to format a drive that is in use, so this check
    // is what protects mounted data.
    release(connection, &[drive]).await?;

    let table = (partition_table(drive.size), Options::new());
    call(connection, &drive.block, BLOCK, "Format", &table)
        .await
        .map_err(|error| error.explain(&what))?;

    let mut options = Options::from([
        ("label", Variant::from(label)),
        ("update-partition-type", Variant::from(true)),
    ]);
    if filesystem == FileSystem::Ext4 {
        // Otherwise only root could write to it.
        options.insert("take-ownership", Variant::from(true));
    }
    const START: u64 = 1024 * 1024;
    const FILL_THE_DRIVE: u64 = 0;
    let partition = (
        START,
        FILL_THE_DRIVE,
        "", // default type; set to match the filesystem afterwards
        "",
        Options::new(),
        filesystem.id(),
        options,
    );
    call(
        connection,
        &drive.block,
        PARTITION_TABLE,
        "CreatePartitionAndFormat",
        &partition,
    )
    .await
    .map_err(|error| {
        let error = match error.explain("Reason") {
            reason if reason.is_empty() => "Reason: cancelled.".to_owned(),
            reason => reason,
        };
        format!(
            "{} was erased, but the new partition couldn't be created. Erase it again to make it usable. {error}",
            drive.name
        )
    })
}

/// The program needed to create this filesystem, if it isn't installed.
async fn missing_tool(
    connection: &Connection,
    filesystem: FileSystem,
) -> Result<Option<String>, CallError> {
    let reply = request(
        connection,
        MANAGER_PATH,
        MANAGER,
        "CanFormat",
        &filesystem.id(),
    )
    .await?;
    let ((available, tool),): ((bool, String),) = reply.body().deserialize()?;
    Ok((!available).then_some(tool))
}

pub async fn missing_tools(connection: &Connection) -> HashMap<FileSystem, String> {
    let mut missing = HashMap::new();
    for filesystem in FileSystem::ALL {
        // On an error, erasing checks again and explains.
        if let Ok(Some(tool)) = missing_tool(connection, filesystem).await {
            missing.insert(filesystem, tool);
        }
    }
    missing
}

/// Unmounts and locks everything on a drive.
async fn unmount_all(connection: &Connection, drive: &Drive) -> Result<(), String> {
    // One busy volume shouldn't keep the others mounted.
    let mut errors = Vec::new();
    for volume in drive.volumes.iter().filter(|v| v.can_unmount()) {
        errors.extend(unmount(connection, volume).await.err());
    }
    if errors.is_empty() {
        return Ok(());
    }
    errors.retain(|e| !e.is_empty());
    Err(errors.join("\n"))
}

/// Unmounts everything on these drives, then checks that nothing uses them
/// and that they are still the same drives.
async fn release(connection: &Connection, drives: &[&Drive]) -> Result<(), String> {
    for drive in drives {
        unmount_all(connection, drive).await?;
    }
    for drive in drives {
        if look_again(connection, drive).await?.in_use() {
            return Err(format!(
                "{} is still in use, so it was left connected.",
                drive.name
            ));
        }
    }
    Ok(())
}

fn find<'a>(drive: &'a Drive, id: &str) -> Result<&'a Volume, String> {
    drive
        .volumes
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| "The partition is no longer there.".to_owned())
}

async fn mount(connection: &Connection, volume: &Volume, read_only: bool) -> Result<(), String> {
    if volume.system {
        return Err(format!("{} belongs to the running system.", volume.name));
    }
    let filesystem = volume
        .filesystem
        .as_deref()
        .ok_or_else(|| format!("{} has no filesystem that can be mounted.", volume.name))?;

    let mut options = Options::new();
    if read_only {
        // ext3 and ext4 would otherwise still write to the drive, to replay
        // their journal.
        let value = match volume.filesystem_type.as_str() {
            "ext3" | "ext4" => "ro,noload",
            _ => "ro",
        };
        options.insert("options", Variant::from(value));
    }
    call(connection, filesystem, FILESYSTEM, "Mount", &options)
        .await
        .map_err(|error| error.explain(&format!("Can't mount {}", volume.name)))
}

async fn unmount(connection: &Connection, volume: &Volume) -> Result<(), String> {
    if volume.system {
        return Err(format!("{} belongs to the running system.", volume.name));
    }
    // Each call removes one mount point.
    if let Some(filesystem) = &volume.filesystem {
        for _ in &volume.mount_points {
            let options = Options::new();
            match call(connection, filesystem, FILESYSTEM, "Unmount", &options).await {
                Ok(()) => {}
                Err(error) if error.is("NotMounted") => break,
                Err(error) if error.is("DeviceBusy") => {
                    return Err(busy_message(
                        &volume.name,
                        &programs_using(&volume.mount_points),
                    ));
                }
                Err(error) => {
                    return Err(error.explain(&format!("Can't unmount {}", volume.name)));
                }
            }
        }
    }
    if volume.encryption == Encryption::Unlocked {
        call(connection, &volume.id, ENCRYPTED, "Lock", &Options::new())
            .await
            .map_err(|error| error.explain(&format!("Can't lock {}", volume.name)))?;
    }
    Ok(())
}

fn busy_message(name: &str, programs: &[String]) -> String {
    if programs.is_empty() {
        format!(
            "{name} is still being used by a program. Close any files or windows open on it, then try again."
        )
    } else {
        format!(
            "{name} is still being used by {}. Close it, then try again.",
            programs.join(", ")
        )
    }
}

struct CallError {
    /// Last part of the D-Bus error name, such as `DeviceBusy`.
    kind: String,
    message: String,
}

impl CallError {
    fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }

    fn explain(&self, what: &str) -> String {
        match self.kind.as_str() {
            "NotAuthorizedDismissed" => String::new(),
            "NotAuthorized" | "NotAuthorizedCanObtain" => {
                format!("{what}: you don't have permission.")
            }
            "DeviceBusy" => format!("{what}: it is still being used."),
            _ => format!("{what}: {}", self.message),
        }
    }
}

impl From<zbus::Error> for CallError {
    fn from(error: zbus::Error) -> Self {
        match error {
            zbus::Error::MethodError(name, detail, _) => Self {
                kind: name.rsplit('.').next().unwrap_or_default().to_owned(),
                message: detail.unwrap_or_else(|| name.to_string()),
            },
            error => Self {
                kind: String::new(),
                message: error.to_string(),
            },
        }
    }
}

async fn call<B>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Result<(), CallError>
where
    B: serde::Serialize + DynamicType,
{
    request(connection, path, interface, method, body)
        .await
        .map(|_| ())
}

async fn request<B>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Result<Message, CallError>
where
    B: serde::Serialize + DynamicType,
{
    // No timeout: writing out data to a slow stick can take minutes, and the
    // user may be typing a password.
    Ok(connection
        .call_method(Some(SERVICE), path, Some(interface), method, body)
        .await?)
}
