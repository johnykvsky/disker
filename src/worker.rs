//! Background thread that talks to UDisks2 over D-Bus.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath};

use crate::actions;
use crate::format::FileSystem;
use crate::host::HostInfo;
use crate::image::{Cancel, Progress};
use crate::model::{Drive, Interfaces, Objects, Target, all_mount_points, build_drives};

pub(crate) const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";

/// Plugging in a drive sends a burst of signals; wait for it to settle.
const SETTLE: Duration = Duration::from_millis(200);
/// Upper limit on that wait, so constant activity can't block updates.
const SETTLE_MAX: Duration = Duration::from_secs(1);
/// Used space changes without a signal, so look again now and then.
const REFRESH: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(3);
const CALL_TIMEOUT: Duration = Duration::from_secs(20);

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Drives(Vec<Drive>),
    /// The disk service can't be reached. Running actions are forgotten.
    Disconnected(String),
    /// Filesystems that can't be created, and the program each one needs.
    MissingTools(HashMap<FileSystem, String>),
    /// How far writing an image to this drive has come.
    Progress {
        drive: String,
        progress: Progress,
    },
    /// An action ended. The drives after it were sent just before this.
    Finished {
        drive: String,
        error: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Command {
    /// `Drive::id`
    pub drive: String,
    pub action: Action,
}

/// Volumes are named by `Volume::id`.
#[derive(Debug, Clone)]
pub enum Action {
    Mount {
        volume: String,
        read_only: bool,
    },
    Unmount {
        volume: String,
    },
    UnmountAll,
    /// Unmounts everything on the drive, then ejects its media.
    Eject,
    /// Unmounts everything on the USB device, then cuts its power. `also`
    /// holds the ids of the other drives the user agreed to disconnect.
    PowerOff {
        also: Vec<String>,
    },
    /// Destroys everything on the drive and creates one empty partition.
    Erase {
        /// The drive as the user saw it.
        target: Target,
        filesystem: FileSystem,
        label: String,
    },
    /// Overwrites the drive with a disk image, then checks it. Cancelling the
    /// check still counts as success.
    Restore {
        /// The drive as the user saw it.
        target: Target,
        image: PathBuf,
        cancel: Cancel,
    },
}

pub struct Worker {
    pub updates: Receiver<Update>,
    pub commands: UnboundedSender<Command>,
    look_for_tools: Arc<Notify>,
}

impl Worker {
    /// Asks for a new [`Update::MissingTools`]: one may have been installed.
    pub fn look_for_tools(&self) {
        self.look_for_tools.notify_one();
    }
}

/// Starts watching drives. `wake` is called after each update is sent.
pub fn start(wake: impl Fn() + Send + 'static) -> Worker {
    start_on(None, wake)
}

/// Like [`start`], on a given D-Bus address instead of the system bus.
pub fn start_on(address: Option<String>, wake: impl Fn() + Send + 'static) -> Worker {
    let (sender, updates) = channel();
    let (commands, receiver) = unbounded_channel();
    let look_for_tools = Arc::new(Notify::new());
    let tools = look_for_tools.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let send = |update: Update| {
            let open = sender.send(update).is_ok();
            wake();
            open
        };
        match runtime {
            Ok(runtime) => runtime.block_on(run(address, receiver, &tools, send)),
            Err(error) => {
                send(Update::Disconnected(error.to_string()));
            }
        }
    });
    Worker {
        updates,
        commands,
        look_for_tools,
    }
}

/// Runs until the receiver is gone, reconnecting after errors.
async fn run(
    address: Option<String>,
    mut commands: UnboundedReceiver<Command>,
    tools: &Notify,
    send: impl Fn(Update) -> bool,
) {
    loop {
        match session(address.as_deref(), &mut commands, tools, &send).await {
            Ok(()) => return,
            Err(error) => {
                if !send(Update::Disconnected(error.to_string())) {
                    return;
                }
            }
        }
        sleep(RETRY).await;
        // Don't act later on clicks made before the connection was lost.
        while commands.try_recv().is_ok() {}
    }
}

async fn connect(address: Option<&str>) -> zbus::Result<Connection> {
    match address {
        Some(address) => Builder::address(address).build().await,
        None => Connection::system().await,
    }
}

/// Returns `Ok` only when nobody is listening any more.
async fn session(
    address: Option<&str>,
    commands: &mut UnboundedReceiver<Command>,
    tools: &Notify,
    send: &impl Fn(Update) -> bool,
) -> Result<(), Error> {
    // Signals get their own connection: a full signal queue stops its
    // connection from reading, which must not hold up method replies.
    let calls = connect(address).await?;
    let signals = connect(address).await?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVICE)
        .path_namespace(ROOT)
        .build()?;
    let mut changes = MessageStream::for_match_rule(rule, &signals, None).await?;

    let mut last = None;
    let mut running = JoinSet::new();
    let mut finished = Vec::new();
    let (progress, mut progress_updates) = unbounded_channel();
    tools.notify_one();
    loop {
        match snapshot(&calls).await {
            Ok(drives) => {
                if last.as_ref() != Some(&drives) {
                    if !send(Update::Drives(drives.clone())) {
                        return Ok(());
                    }
                    last = Some(drives);
                }
            }
            // The service can be slow to answer while a drive is written to.
            // Giving up here would stop the writing.
            Err(_) if !running.is_empty() && !calls.is_closed() => {}
            Err(error) => return Err(error),
        }

        // An action's progress must not arrive after its result.
        if !finished.is_empty() {
            while let Ok(update) = progress_updates.try_recv() {
                if !send(update) {
                    return Ok(());
                }
            }
        }
        for update in finished.drain(..) {
            if !send(update) {
                return Ok(());
            }
        }

        // Progress is passed on without looking at the drives each time.
        let refresh = sleep(REFRESH);
        tokio::pin!(refresh);
        loop {
            tokio::select! {
                Some(update) = progress_updates.recv() => {
                    if !send(update) {
                        return Ok(());
                    }
                    continue;
                }
                command = commands.recv() => {
                    let Some(command) = command else { return Ok(()) };
                    let calls = calls.clone();
                    let progress = progress.clone();
                    running.spawn(async move {
                        let error = actions::perform(&calls, &command, &progress).await.err();
                        Update::Finished { drive: command.drive, error }
                    });
                }
                () = tools.notified() => {
                    let calls = calls.clone();
                    running.spawn(async move {
                        Update::MissingTools(actions::missing_tools(&calls).await)
                    });
                    continue;
                }
                Some(result) = running.join_next() => finished.push(result?),
                change = changes.next() => {
                    change.ok_or("Lost the connection to the system bus")??;
                    let _ = timeout(SETTLE_MAX, async {
                        while let Ok(Some(_)) = timeout(SETTLE, changes.next()).await {}
                    })
                    .await;
                }
                () = &mut refresh => {}
            }
            break;
        }
    }
}

pub(crate) async fn snapshot(connection: &Connection) -> Result<Vec<Drive>, Error> {
    let call = connection.call_method(
        Some(SERVICE),
        ROOT,
        Some("org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    );
    let reply = timeout(CALL_TIMEOUT, call)
        .await
        .map_err(|_| "The disk service (UDisks2) is not responding")??;
    let objects: HashMap<OwnedObjectPath, Interfaces> = reply.body().deserialize()?;
    let objects: Objects = objects
        .into_iter()
        .map(|(path, interfaces)| (path.as_str().to_owned(), interfaces))
        .collect();
    let host = HostInfo::collect(&all_mount_points(&objects))
        .map_err(|e| format!("The list of mounted drives can't be read: {e}"))?;
    Ok(build_drives(&objects, &host))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a running UDisks2 service"]
    fn reads_drives_from_the_real_service() {
        let update = start(|| {})
            .updates
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
        let Update::Drives(drives) = update else {
            panic!("{update:?}");
        };
        assert!(drives.iter().all(|d| d.device.starts_with("/dev/")));
    }
}
