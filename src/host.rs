//! Facts UDisks2 doesn't tell us, read from `/proc` and `/sys`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Mount points that belong to the running system.
const SYSTEM_MOUNTS: [&str; 9] = [
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/etc",
    "/home",
    "/opt",
    "/usr",
    "/var",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

/// Sets hold kernel device names such as `sda1`.
#[derive(Debug, Default)]
pub struct HostInfo {
    /// Every device underneath the running system, down to the whole drive.
    pub system: HashSet<String>,
    /// Devices claimed by another block device (LVM, RAID, encryption).
    pub held: HashSet<String>,
    /// Devices the kernel has mounted.
    pub mounted: HashSet<String>,
    /// Mount points that are read-only.
    pub read_only: HashSet<String>,
    /// Drives reached over a network (iSCSI, NVMe over fabrics).
    pub network: HashSet<String>,
    /// A number that Linux gives a drive each time one is plugged in. Missing
    /// before Linux 5.15.
    pub sequences: HashMap<String, u64>,
    /// Space used, by mount point.
    pub usage: HashMap<String, Usage>,
}

impl HostInfo {
    pub fn collect(mount_points: &[String]) -> io::Result<Self> {
        // Without the list of mounts we wouldn't know the system drive. Names in
        // it don't have to be UTF-8.
        let mountinfo = fs::read("/proc/self/mountinfo")?;
        // Missing if Linux was built without swap.
        let swaps = fs::read("/proc/swaps").unwrap_or_default();
        let mut info = Self::from_system(
            Path::new("/sys"),
            &String::from_utf8_lossy(&mountinfo),
            &String::from_utf8_lossy(&swaps),
        );
        for point in mount_points {
            if let Ok(stat) = rustix::fs::statvfs(point.as_str()) {
                info.usage.insert(
                    point.clone(),
                    Usage {
                        used: stat.f_blocks.saturating_sub(stat.f_bfree) * stat.f_frsize,
                        total: stat.f_blocks * stat.f_frsize,
                    },
                );
            }
        }
        Ok(info)
    }

    fn from_system(sys: &Path, mountinfo: &str, swaps: &str) -> Self {
        let mut info = Self::default();
        for mount in parse_mounts(mountinfo) {
            for device in mounted_devices(sys, &mount) {
                if SYSTEM_MOUNTS.contains(&mount.point.as_str()) {
                    add_with_parents(sys, &device, &mut info.system);
                }
                info.mounted.insert(device);
            }
            if mount.read_only {
                info.read_only.insert(mount.point);
            }
        }
        let swaps = swaps.lines().skip(1);
        for source in swaps.filter_map(|line| line.split_whitespace().next()) {
            if source.starts_with("/dev/")
                && let Some(device) = real_name(source)
            {
                add_with_parents(sys, &device, &mut info.system);
            }
        }
        // Only one drive of a Btrfs filesystem is in the list of mounts.
        for devices in btrfs_devices(sys) {
            if devices.iter().any(|device| info.system.contains(device)) {
                for device in &devices {
                    add_with_parents(sys, device, &mut info.system);
                }
            }
            info.mounted.extend(devices);
        }

        for (name, path) in entries(&sys.join("class/block")) {
            if !entries(&path.join("holders")).is_empty() {
                info.held.insert(name.clone());
            }
            if is_network(sys, &name) {
                info.network.insert(name.clone());
            }
            if let Some(sequence) = read_sequence(&path) {
                info.sequences.insert(name, sequence);
            }
        }
        info
    }
}

/// Names and paths in a folder. Empty if it can't be read.
fn entries(folder: &Path) -> Vec<(String, PathBuf)> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect()
}

/// Last part of a path, after following links: /dev/mapper/root -> dm-0
fn real_name(path: impl AsRef<Path>) -> Option<String> {
    let path = fs::canonicalize(path).ok()?;
    Some(path.file_name()?.to_string_lossy().into_owned())
}

/// The device behind a mount, by name and by number. Either can be missing: the
/// name of the system's device can be /dev/root, which may not exist and isn't a
/// name the kernel uses, and Btrfs has numbers of its own.
fn mounted_devices(sys: &Path, mount: &Mount) -> impl Iterator<Item = String> {
    let by_name = mount.source.starts_with("/dev/");
    let by_name = by_name
        .then(|| real_name(&mount.source))
        .flatten()
        .filter(|name| sys.join("class/block").join(name).exists());
    let by_number = real_name(sys.join("dev/block").join(&mount.number));
    by_name.into_iter().chain(by_number)
}

/// The devices of each mounted Btrfs filesystem.
fn btrfs_devices(sys: &Path) -> Vec<Vec<String>> {
    entries(&sys.join("fs/btrfs"))
        .into_iter()
        .map(|(_, path)| {
            let devices = entries(&path.join("devices")).into_iter();
            devices.map(|(name, _)| name).collect()
        })
        .collect()
}

fn read_sequence(device: &Path) -> Option<u64> {
    let text = fs::read_to_string(device.join("diskseq")).ok()?;
    text.trim().parse().ok()
}

/// Like [`HostInfo::sequences`], for a drive that is already open.
pub fn sequence_of(drive: &File) -> Option<u64> {
    let number = rustix::fs::fstat(drive).ok()?.st_rdev;
    let (major, minor) = (rustix::fs::major(number), rustix::fs::minor(number));
    read_sequence(Path::new(&format!("/sys/dev/block/{major}:{minor}")))
}

struct Mount {
    /// Of the device, such as `8:1`.
    number: String,
    point: String,
    source: String,
    read_only: bool,
}

/// Parses `/proc/self/mountinfo`; see proc_pid_mountinfo(5).
fn parse_mounts(mountinfo: &str) -> Vec<Mount> {
    let is_read_only = |options: &str| options.split(',').any(|o| o == "ro");
    mountinfo
        .lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let mut left = left.split(' ').skip(2);
            let mut right = right.split(' ').skip(1);
            let number = left.next()?.to_owned();
            let (point, options) = (left.nth(1)?, left.next()?);
            let source = right.next()?;
            Some(Mount {
                number,
                point: unescape(point),
                source: unescape(source),
                read_only: is_read_only(options) || right.next().is_some_and(is_read_only),
            })
        })
        .collect()
}

/// The kernel writes spaces and a few other characters as `\040`.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'\\')
            .then(|| text.get(i + 1..i + 4))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 4 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Names of programs with something open below one of these mount points.
///
/// Only sees what the current user may see, so an empty list doesn't mean
/// that nothing is using it.
pub fn programs_using(mount_points: &[String]) -> Vec<String> {
    let inside = |path: &Path| mount_points.iter().any(|point| path.starts_with(point));
    let mut programs = Vec::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let process = entry.path();
        let link = |name: &str| fs::read_link(process.join(name)).is_ok_and(|p| inside(&p));
        let uses = link("cwd")
            || link("root")
            || link("exe")
            || fs::read_dir(process.join("fd"))
                .into_iter()
                .flatten()
                .flatten()
                .any(|fd| fs::read_link(fd.path()).is_ok_and(|p| inside(&p)))
            || fs::read_to_string(process.join("maps")).is_ok_and(|maps| {
                maps.lines()
                    .filter_map(|line| line.find('/').map(|start| &line[start..]))
                    .any(|path| inside(Path::new(path)))
            });
        if uses {
            let name = fs::read_to_string(process.join("comm")).unwrap_or_default();
            programs.push(format!("{} ({pid})", name.trim()));
        }
    }
    programs.sort();
    programs
}

/// Adds a device, the drive a partition is on, and everything it is built from.
fn add_with_parents(sys: &Path, name: &str, found: &mut HashSet<String>) {
    let class = sys.join("class/block").join(name);
    if !class.exists() || !found.insert(name.to_owned()) {
        return;
    }
    if class.join("partition").exists()
        && let Ok(real) = fs::canonicalize(&class)
        && let Some(parent) = real.parent().and_then(Path::file_name)
    {
        add_with_parents(sys, &parent.to_string_lossy(), found);
    }
    for slave in fs::read_dir(class.join("slaves"))
        .into_iter()
        .flatten()
        .flatten()
    {
        add_with_parents(sys, &slave.file_name().to_string_lossy(), found);
    }
}

fn is_network(sys: &Path, name: &str) -> bool {
    // nvme0n1 -> nvme0
    if let Some(rest) = name.strip_prefix("nvme") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let transport = sys.join(format!("class/nvme/nvme{digits}/transport"));
        return fs::read_to_string(transport)
            .is_ok_and(|t| matches!(t.trim(), "tcp" | "rdma" | "fc"));
    }
    // iSCSI devices sit below a "sessionN" directory.
    fs::canonicalize(sys.join("class/block").join(name)).is_ok_and(|path| {
        path.components().any(|c| {
            c.as_os_str()
                .to_str()
                .and_then(|c| c.strip_prefix("session"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn reads_mount_options_and_escaped_names() {
        let mounts = parse_mounts(
            r"25 22 8:1 / /run/media/me/MY\040DISK rw,nosuid - iso9660 /dev/sda1 ro,mode=0400
26 22 8:2 / /mnt/plain rw,errors=remount-ro - ext4 /dev/sda2 rw,errors=remount-ro",
        );
        assert_eq!(mounts[0].point, "/run/media/me/MY DISK");
        assert!(mounts[0].read_only);
        assert!(!mounts[1].read_only);
    }

    #[test]
    fn names_programs_with_open_files() {
        let dir = std::env::temp_dir().join(format!("disker-open-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let points = [fs::canonicalize(&dir)
            .unwrap()
            .to_string_lossy()
            .into_owned()];
        let file = fs::File::create(dir.join("open")).unwrap();
        let pid = format!("({})", std::process::id());
        assert!(programs_using(&points).iter().any(|p| p.ends_with(&pid)));
        drop(file);
        assert!(!programs_using(&points).iter().any(|p| p.ends_with(&pid)));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A made-up /sys: partitions 1 and 2 on each drive, numbered 8:1 and so on.
    struct Sys(PathBuf);

    impl Sys {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("disker-sys-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for dir in ["class/block", "dev/block"] {
                fs::create_dir_all(root.join(dir)).unwrap();
            }
            let sys = Self(root);
            let mut number = 0;
            for drive in ["sda", "sdb"] {
                for name in ["", "1", "2"] {
                    let path = if name.is_empty() {
                        drive.to_owned()
                    } else {
                        format!("{drive}/{drive}{name}")
                    };
                    sys.device(&path, number);
                    if !name.is_empty() {
                        fs::write(sys.0.join("devices").join(path).join("partition"), name)
                            .unwrap();
                    }
                    number += 1;
                }
            }
            sys
        }

        fn device(&self, path: &str, number: u32) {
            let device = self.0.join("devices").join(path);
            fs::create_dir_all(&device).unwrap();
            let name = device.file_name().unwrap();
            symlink(&device, self.0.join("class/block").join(name)).unwrap();
            symlink(&device, self.0.join(format!("dev/block/8:{number}"))).unwrap();
        }

        fn info(&self, mountinfo: &str) -> HostInfo {
            HostInfo::from_system(&self.0, mountinfo, "")
        }
    }

    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn set<const N: usize>(names: [&str; N]) -> HashSet<String> {
        names.map(String::from).into()
    }

    #[test]
    fn finds_the_system_by_device_number() {
        let sys = Sys::new("number");
        let info = sys.info(
            "\
22 1 8:2 / / rw,noatime shared:1 - ext4 /dev/root rw
23 22 0:5 / /dev rw - devtmpfs dev rw
25 22 8:4 / /run/media/me/DATA rw - exfat /dev/none rw
26 22 0:50 / /mnt rw - ext4 /dev/null rw",
        );
        assert_eq!(info.system, set(["sda", "sda2"]));
        // /dev/null exists everywhere but, like /dev/root, is no device in /sys.
        assert_eq!(info.mounted, set(["sda2", "sdb1"]));
    }

    #[test]
    fn knows_all_drives_of_a_btrfs_filesystem() {
        let sys = Sys::new("btrfs");
        for device in ["sda1", "sdb1"] {
            fs::create_dir_all(sys.0.join("fs/btrfs/uuid/devices").join(device)).unwrap();
        }
        fs::create_dir_all(sys.0.join("fs/btrfs/features")).unwrap();
        let info = sys.info("25 22 0:40 / /mnt rw - btrfs /dev/none rw");
        assert_eq!(info.mounted, set(["sda1", "sdb1"]));
        assert!(info.system.is_empty());
        // The system is on it.
        let info = sys.info("25 22 8:1 / / rw - btrfs /dev/none rw");
        assert_eq!(info.system, set(["sda", "sda1", "sdb", "sdb1"]));
    }

    /// Root on an encrypted partition: dm-0 -> sda2 -> sda.
    #[test]
    fn follows_layers_down_to_the_drive() {
        let sys = Sys::new("layers");
        sys.device("dm-0", 9);
        fs::create_dir_all(sys.0.join("devices/dm-0/slaves/sda2")).unwrap();
        fs::create_dir_all(sys.0.join("devices/sda/sda2/holders/dm-0")).unwrap();
        fs::write(sys.0.join("devices/sdb/diskseq"), "17\n").unwrap();
        let info = sys.info("22 1 8:9 / / rw - ext4 /dev/none rw");
        assert_eq!(info.system, set(["dm-0", "sda2", "sda"]));
        assert_eq!(info.held, set(["sda2"]));
        assert_eq!(info.sequences, [("sdb".to_owned(), 17)].into());
    }

    /// Reads the real /proc and /sys, changes nothing.
    #[test]
    fn works_on_this_computer() {
        let info = HostInfo::collect(&["/".to_owned()]).unwrap();
        assert!(info.usage["/"].total > 0);
        assert_eq!(sequence_of(&File::open("/dev/null").unwrap()), None);
    }
}
