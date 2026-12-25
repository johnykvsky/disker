//! Turns a snapshot of UDisks2 objects into the drives and volumes we show.
//!
//! This is plain data in, plain data out, so it can be tested without hardware.

use std::collections::HashMap;

use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::host::{HostInfo, Usage};

pub type Properties = HashMap<String, OwnedVariant>;
/// Full D-Bus interface name to properties.
pub type Interfaces = HashMap<String, Properties>;
/// Object path to interfaces, as returned by `GetManagedObjects`.
pub type Objects = HashMap<String, Interfaces>;

const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const PARTITION_TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const SWAPSPACE: &str = "org.freedesktop.UDisks2.Swapspace";
const JOB: &str = "org.freedesktop.UDisks2.Job";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Internal,
    /// USB drives and memory cards.
    External,
}

/// What the user agreed to change. If any of it is different now, it may be
/// another drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub device: String,
    pub size: u64,
    /// Different each time a drive is plugged in.
    pub sequence: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    /// UDisks2 object path of the drive.
    pub id: String,
    pub name: String,
    pub serial: String,
    pub connection: String,
    pub group: Group,
    pub device: String,
    /// UDisks2 object path of the block device for the whole drive.
    pub block: String,
    /// Write-protected, for example by the switch on a memory card.
    pub read_only: bool,
    /// Zero when a card reader has no card in it.
    pub size: u64,
    /// The running system lives on this drive.
    pub system: bool,
    /// Another block device, such as RAID, is built on the whole drive.
    pub held: bool,
    pub can_power_off: bool,
    /// Has media that can be taken out while the drive stays connected.
    pub can_eject: bool,
    /// Different each time a drive is plugged in, so even two drives of the
    /// same kind can be told apart. `None` before Linux 5.15.
    pub sequence: Option<u64>,
    /// Drives in the same USB device share this. Empty if there is none.
    pub sibling_id: String,
    /// One of those other drives is in use, so the device can't be unplugged.
    pub sibling_in_use: bool,
    /// The disk service is working on it. While a volume is being unmounted
    /// it already looks unmounted, but data may still be being written.
    pub busy: bool,
    pub volumes: Vec<Volume>,
}

impl Drive {
    pub fn has_media(&self) -> bool {
        self.size > 0
    }

    pub fn target(&self) -> Target {
        Target {
            id: self.id.clone(),
            device: self.device.clone(),
            size: self.size,
            sequence: self.sequence,
        }
    }

    pub fn in_use(&self) -> bool {
        self.system || self.held || self.volumes.iter().any(|v| v.in_use)
    }

    pub fn safe_to_unplug(&self) -> bool {
        self.group == Group::External
            && self.has_media()
            && !self.in_use()
            && !self.busy
            && !self.sibling_in_use
    }

    /// Only ever true for USB drives and memory cards.
    pub fn can_erase(&self) -> bool {
        self.group == Group::External && self.has_media() && !self.system && !self.read_only
    }

    /// Other drives in the same USB device, which lose power together with
    /// this one. Empty card slots are left out.
    pub fn siblings<'a>(&'a self, drives: &'a [Drive]) -> impl Iterator<Item = &'a Drive> {
        drives.iter().filter(|other| {
            !self.sibling_id.is_empty()
                && other.sibling_id == self.sibling_id
                && other.id != self.id
                && other.has_media()
        })
    }

    pub fn can_unmount_any(&self) -> bool {
        self.volumes.iter().any(Volume::can_unmount)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encryption {
    None,
    Locked,
    Unlocked,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    /// UDisks2 object path of the block device.
    pub id: String,
    pub name: String,
    pub device: String,
    /// Human-readable filesystem or content type.
    pub content: String,
    pub size: u64,
    /// Where it starts on the drive.
    pub offset: u64,
    pub encryption: Encryption,
    /// UDisks2 object path of the filesystem. For an encrypted volume this is
    /// the unlocked device, not the volume itself.
    pub filesystem: Option<String>,
    /// Filesystem type as UDisks2 names it, such as `ext4`.
    pub filesystem_type: String,
    pub mount_points: Vec<String>,
    pub read_only: bool,
    pub usage: Option<Usage>,
    /// Active swap space.
    pub swap_active: bool,
    /// Part of the running system.
    pub system: bool,
    /// Mounted, unlocked, active swap, or claimed by another device such as LVM.
    pub in_use: bool,
}

impl Volume {
    pub fn is_mounted(&self) -> bool {
        !self.mount_points.is_empty()
    }

    pub fn can_mount(&self) -> bool {
        self.filesystem.is_some() && !self.is_mounted() && !self.system
    }

    /// Unmounting also locks an encrypted volume.
    pub fn can_unmount(&self) -> bool {
        !self.system && (self.is_mounted() || self.encryption == Encryption::Unlocked)
    }
}

/// Reads one property, or `None` if it is missing or has another type.
fn get<T>(objects: &Objects, path: &str, interface: &str, name: &str) -> Option<T>
where
    T: TryFrom<Variant<'static>>,
{
    let value = objects.get(path)?.get(interface)?.get(name)?;
    let value: Variant<'static> = value.try_clone().ok()?.into();
    T::try_from(value).ok()
}

fn text(objects: &Objects, path: &str, interface: &str, name: &str) -> String {
    get::<String>(objects, path, interface, name)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn flag(objects: &Objects, path: &str, interface: &str, name: &str) -> bool {
    get(objects, path, interface, name).unwrap_or(false)
}

fn number(objects: &Objects, path: &str, interface: &str, name: &str) -> u64 {
    get(objects, path, interface, name).unwrap_or(0)
}

fn object(objects: &Objects, path: &str, interface: &str, name: &str) -> String {
    get::<OwnedObjectPath>(objects, path, interface, name)
        .map(|p| p.as_str().to_owned())
        .unwrap_or_default()
}

/// UDisks2 sends file names as NUL-terminated bytes.
fn file_name(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn has(objects: &Objects, path: &str, interface: &str) -> bool {
    objects.get(path).is_some_and(|i| i.contains_key(interface))
}

fn device(objects: &Objects, path: &str) -> String {
    file_name(&get::<Vec<u8>>(objects, path, BLOCK, "Device").unwrap_or_default())
}

/// `/dev/sdb1` -> `sdb1`
pub fn kernel_name(device: &str) -> &str {
    device.rsplit('/').next().unwrap_or(device)
}

pub fn mount_points(objects: &Objects, path: &str) -> Vec<String> {
    get::<Vec<Vec<u8>>>(objects, path, FILESYSTEM, "MountPoints")
        .unwrap_or_default()
        .iter()
        .map(|p| file_name(p))
        .collect()
}

pub fn all_mount_points(objects: &Objects) -> Vec<String> {
    objects
        .keys()
        .flat_map(|path| mount_points(objects, path))
        .collect()
}

pub fn build_drives(objects: &Objects, host: &HostInfo) -> Vec<Drive> {
    let mut drives: Vec<(String, Drive)> = objects
        .keys()
        .filter(|path| has(objects, path, DRIVE))
        .filter_map(|path| {
            let drive = build_drive(objects, host, path)?;
            Some((text(objects, path, DRIVE, "SortKey"), drive))
        })
        .collect();
    drives.sort_by(|(key_a, a), (key_b, b)| {
        (a.group, key_a, &a.device).cmp(&(b.group, key_b, &b.device))
    });
    let mut drives: Vec<Drive> = drives.into_iter().map(|(_, drive)| drive).collect();
    let siblings: Vec<bool> = drives
        .iter()
        .map(|d| d.siblings(&drives).any(|s| s.in_use() || s.busy))
        .collect();
    for (drive, in_use) in drives.iter_mut().zip(siblings) {
        drive.sibling_in_use = in_use;
    }
    drives
}

fn build_drive(objects: &Objects, host: &HostInfo, path: &str) -> Option<Drive> {
    if is_optical(objects, path) {
        return None;
    }

    // A drive can have several block devices (eMMC boot areas, for example).
    // The main one is the largest.
    let block = objects
        .keys()
        .filter(|p| has(objects, p, BLOCK))
        .filter(|p| !has(objects, p, PARTITION) && !has(objects, p, LOOP))
        .filter(|p| object(objects, p, BLOCK, "Drive") == path)
        .max_by_key(|p| (number(objects, p, BLOCK, "Size"), std::cmp::Reverse(*p)))?;

    let device = device(objects, block);
    let kernel = kernel_name(&device);
    if flag(objects, block, BLOCK, "HintIgnore") || host.network.contains(kernel) {
        return None;
    }

    let bus = text(objects, path, DRIVE, "ConnectionBus");
    let group = match bus.as_str() {
        "usb" => Group::External,
        // Storage soldered into the computer (eMMC) has the same name as a card.
        "sdio" if flag(objects, path, DRIVE, "MediaRemovable") => Group::External,
        _ => Group::Internal,
    };
    let connection = match bus.as_str() {
        "usb" => "USB",
        "sdio" if group == Group::External => "Card reader",
        "ieee1394" => "FireWire",
        _ if kernel.starts_with("nvme") => "NVMe",
        _ if kernel.starts_with("mmcblk") => "Built-in flash",
        _ => "Internal",
    };

    let volumes = build_volumes(objects, host, block);
    let busy = has_job(objects, path) || has_job_on_block(objects, block);
    let system = host.system.contains(kernel) || volumes.iter().any(|v| v.system);

    Some(Drive {
        id: path.to_owned(),
        block: block.to_owned(),
        read_only: flag(objects, block, BLOCK, "ReadOnly"),
        name: drive_name(
            &text(objects, path, DRIVE, "Vendor"),
            &text(objects, path, DRIVE, "Model"),
        ),
        serial: text(objects, path, DRIVE, "Serial"),
        connection: connection.to_owned(),
        group,
        size: number(objects, block, BLOCK, "Size"),
        can_power_off: !system && flag(objects, path, DRIVE, "CanPowerOff"),
        can_eject: !system
            && flag(objects, path, DRIVE, "Ejectable")
            && flag(objects, path, DRIVE, "MediaRemovable")
            && number(objects, block, BLOCK, "Size") > 0,
        sequence: host.sequences.get(kernel).copied(),
        sibling_in_use: false, // set once all drives are known
        sibling_id: text(objects, path, DRIVE, "SiblingId"),
        held: host.held.contains(kernel) || host.mounted.contains(kernel),
        device,
        system,
        busy,
        volumes,
    })
}

/// Whether a job is running on exactly this object.
fn has_job(objects: &Objects, path: &str) -> bool {
    objects.keys().any(|job| {
        get::<Vec<OwnedObjectPath>>(objects, job, JOB, "Objects")
            .unwrap_or_default()
            .iter()
            .any(|target| target.as_str() == path)
    })
}

/// Whether a job is running on a block device or anything on top of it.
fn has_job_on_block(objects: &Objects, block: &str) -> bool {
    has_job(objects, block)
        || objects
            .keys()
            .filter(|p| {
                object(objects, p, PARTITION, "Table") == block
                    || object(objects, p, BLOCK, "CryptoBackingDevice") == block
            })
            .any(|p| p != block && has_job_on_block(objects, p))
}

fn is_optical(objects: &Objects, path: &str) -> bool {
    flag(objects, path, DRIVE, "Optical")
        || get::<Vec<String>>(objects, path, DRIVE, "MediaCompatibility")
            .unwrap_or_default()
            .iter()
            .any(|media| media.starts_with("optical"))
}

fn drive_name(vendor: &str, model: &str) -> String {
    match (vendor, model) {
        ("", "") => "Unknown drive".to_owned(),
        ("", name) | (name, "") => name.to_owned(),
        _ if model.to_lowercase().starts_with(&vendor.to_lowercase()) => model.to_owned(),
        _ => format!("{vendor} {model}"),
    }
}

fn build_volumes(objects: &Objects, host: &HostInfo, block: &str) -> Vec<Volume> {
    let mut partitions: Vec<(u64, &String)> = objects
        .keys()
        .filter(|p| has(objects, p, PARTITION))
        .filter(|p| object(objects, p, PARTITION, "Table") == block)
        // An extended partition only holds other partitions.
        .filter(|p| !flag(objects, p, PARTITION, "IsContainer"))
        .map(|p| (number(objects, p, PARTITION, "Offset"), p))
        .collect();
    partitions.sort();

    let mut volumes = Vec::new();

    // The drive itself can hold a filesystem without any partitions. Sticks
    // written from an ISO can have both, and then the drive may be the part
    // that is mounted.
    let whole = build_volume(objects, host, block);
    let has_content = has(objects, block, FILESYSTEM)
        || has(objects, block, ENCRYPTED)
        || has(objects, block, SWAPSPACE)
        || (!has(objects, block, PARTITION_TABLE)
            && !text(objects, block, BLOCK, "IdType").is_empty());
    if (partitions.is_empty() && has_content) || !whole.mount_points.is_empty() {
        volumes.push(whole);
    }
    volumes.extend(
        partitions
            .iter()
            .map(|(_, path)| build_volume(objects, host, path)),
    );
    volumes
}

fn build_volume(objects: &Objects, host: &HostInfo, path: &str) -> Volume {
    let encrypted = has(objects, path, ENCRYPTED);
    let cleartext = objects
        .keys()
        .filter(|_| encrypted)
        .find(|p| object(objects, p, BLOCK, "CryptoBackingDevice") == path);
    let encryption = match (encrypted, cleartext) {
        (false, _) => Encryption::None,
        (true, None) => Encryption::Locked,
        (true, Some(_)) => Encryption::Unlocked,
    };
    // For an unlocked volume, describe what is inside it.
    let inner = cleartext.map_or(path, String::as_str);

    let device = device(objects, path);
    let kernel = kernel_name(&device);
    let mount_points = mount_points(objects, inner);
    let swap_active = flag(objects, inner, SWAPSPACE, "Active");
    let system = host.system.contains(kernel);
    let inner_device = self::device(objects, inner);
    let usage = mount_points.iter().find_map(|p| host.usage.get(p).copied());

    let label = text(objects, inner, BLOCK, "IdLabel");
    let partition_name = text(objects, path, PARTITION, "Name");
    let name = if !label.is_empty() {
        label
    } else if !partition_name.is_empty() {
        partition_name
    } else if has(objects, path, PARTITION) {
        let number: u32 = get(objects, path, PARTITION, "Number").unwrap_or(0);
        format!("Partition {number}")
    } else {
        "Whole drive".to_owned()
    };

    let content = if encryption == Encryption::Locked {
        "Encrypted".to_owned()
    } else {
        content_name(
            &text(objects, inner, BLOCK, "IdType"),
            &text(objects, inner, BLOCK, "IdVersion"),
        )
    };

    Volume {
        id: path.to_owned(),
        name,
        content,
        size: number(objects, path, BLOCK, "Size"),
        offset: number(objects, path, PARTITION, "Offset"),
        encryption,
        in_use: system
            || swap_active
            || !mount_points.is_empty()
            || encryption == Encryption::Unlocked
            || host.held.contains(kernel)
            || host.mounted.contains(kernel)
            || host.mounted.contains(kernel_name(&inner_device)),
        filesystem: has(objects, inner, FILESYSTEM).then(|| inner.to_owned()),
        filesystem_type: text(objects, inner, BLOCK, "IdType"),
        read_only: mount_points.iter().any(|p| host.read_only.contains(p)),
        mount_points,
        usage,
        swap_active,
        system,
        device,
    }
}

fn content_name(id_type: &str, id_version: &str) -> String {
    match id_type {
        "" => "Unknown content",
        "vfat" if !id_version.is_empty() => id_version,
        "vfat" => "FAT",
        "exfat" => "exFAT",
        "ntfs" => "NTFS",
        "btrfs" => "Btrfs",
        "xfs" => "XFS",
        "swap" => "Swap",
        "iso9660" => "ISO 9660",
        "LVM2_member" => "LVM",
        "linux_raid_member" => "RAID member",
        other => other,
    }
    .to_owned()
}

/// Decimal units, matching what is printed on drives.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "kB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    // 999.95 would otherwise be printed as "1000 kB".
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 || value >= 99.95 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVES: &str = "/org/freedesktop/UDisks2/drives/";
    const BLOCKS: &str = "/org/freedesktop/UDisks2/block_devices/";

    #[derive(Default)]
    struct Fixture {
        objects: Objects,
        host: HostInfo,
    }

    fn cstr(s: &str) -> Vec<u8> {
        [s.as_bytes(), b"\0"].concat()
    }

    fn path(s: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(s).unwrap()
    }

    impl Fixture {
        fn set<T>(&mut self, path: &str, interface: &str, name: &str, value: T)
        where
            T: Into<Variant<'static>>,
        {
            let value: Variant<'static> = value.into();
            self.objects
                .entry(path.to_owned())
                .or_default()
                .entry(interface.to_owned())
                .or_default()
                .insert(name.to_owned(), value.try_into_owned().unwrap());
        }

        fn interface(&mut self, block: &str, interface: &str) {
            self.objects
                .entry(format!("{BLOCKS}{block}"))
                .or_default()
                .entry(interface.to_owned())
                .or_default();
        }

        fn drive(&mut self, id: &str, bus: &str, block: &str, size: u64) {
            let drive = format!("{DRIVES}{id}");
            self.set(&drive, DRIVE, "Vendor", "Acme".to_owned());
            self.set(&drive, DRIVE, "Model", id.to_owned());
            self.set(&drive, DRIVE, "ConnectionBus", bus.to_owned());
            self.block(block, size, "");
            self.set(&format!("{BLOCKS}{block}"), BLOCK, "Drive", path(&drive));
        }

        fn block(&mut self, name: &str, size: u64, id_type: &str) {
            let block = format!("{BLOCKS}{name}");
            self.set(&block, BLOCK, "Device", cstr(&format!("/dev/{name}")));
            self.set(&block, BLOCK, "Size", size);
            self.set(&block, BLOCK, "IdType", id_type.to_owned());
        }

        fn partition(&mut self, name: &str, table: &str, number: u32, id_type: &str) {
            self.block(name, 1_000, id_type);
            let block = format!("{BLOCKS}{name}");
            self.set(
                &block,
                PARTITION,
                "Table",
                path(&format!("{BLOCKS}{table}")),
            );
            self.set(&block, PARTITION, "Number", number);
            self.set(&block, PARTITION, "Offset", u64::from(number) * 1_000);
            self.interface(table, PARTITION_TABLE);
        }

        fn mounted(&mut self, name: &str, mount_point: &str) {
            let points = if mount_point.is_empty() {
                Vec::new()
            } else {
                vec![cstr(mount_point)]
            };
            self.set(
                &format!("{BLOCKS}{name}"),
                FILESYSTEM,
                "MountPoints",
                points,
            );
        }

        fn build(&self) -> Vec<Drive> {
            build_drives(&self.objects, &self.host)
        }
    }

    #[test]
    fn groups_drives_by_reported_bus() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.drive("card", "sdio", "mmcblk0", 100);
        f.set(&format!("{DRIVES}card"), DRIVE, "MediaRemovable", true);
        f.drive("ssd", "", "nvme0n1", 100);
        let drives = f.build();
        let groups: Vec<_> = drives
            .iter()
            .map(|d| (d.device.as_str(), d.group))
            .collect();
        assert_eq!(groups[0], ("/dev/nvme0n1", Group::Internal));
        assert!(groups[1..].iter().all(|(_, g)| *g == Group::External));
        assert_eq!(groups.len(), 3);
        assert_eq!(drives[0].name, "Acme ssd");

        let mut f = Fixture::default();
        f.drive("emmc", "sdio", "mmcblk0", 100);
        let emmc = &f.build()[0];
        assert_eq!(emmc.connection, "Built-in flash");
        assert!(!emmc.can_erase() && !emmc.safe_to_unplug());
    }

    #[test]
    fn hides_loop_optical_network_and_ignored_drives() {
        let mut f = Fixture::default();
        f.block("loop0", 100, "squashfs");
        f.interface("loop0", LOOP);
        f.drive("dvd", "usb", "sr0", 100);
        f.set(
            &format!("{DRIVES}dvd"),
            DRIVE,
            "MediaCompatibility",
            vec!["optical_cd".to_owned()],
        );
        f.drive("iscsi", "", "sdc", 100);
        f.host.network.insert("sdc".into());
        f.drive("ignored", "usb", "sdd", 100);
        f.set(&format!("{BLOCKS}sdd"), BLOCK, "HintIgnore", true);
        assert_eq!(f.build(), []);
    }

    #[test]
    fn one_mounted_partition_keeps_the_drive_in_use() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda2", "sda", 2, "exfat");
        f.partition("sda1", "sda", 1, "vfat");
        f.mounted("sda1", "");
        f.mounted("sda2", "/run/media/me/DATA");
        let used = Usage { used: 5, total: 10 };
        f.host.usage.insert("/run/media/me/DATA".into(), used);

        let drive = &f.build()[0];
        assert!(drive.in_use());
        assert_eq!(drive.volumes[0].device, "/dev/sda1");
        assert!(!drive.volumes[0].in_use);
        assert_eq!(drive.volumes[1].mount_points, ["/run/media/me/DATA"]);
        assert_eq!(drive.volumes[1].usage, Some(used));

        f.mounted("sda2", "");
        assert!(!f.build()[0].in_use());
    }

    #[test]
    fn hides_extended_partition_container() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda1", "sda", 1, "");
        f.set(&format!("{BLOCKS}sda1"), PARTITION, "IsContainer", true);
        f.partition("sda5", "sda", 5, "ext4");
        let drives = f.build();
        assert_eq!(drives[0].volumes.len(), 1);
        assert_eq!(drives[0].volumes[0].name, "Partition 5");
    }

    #[test]
    fn unpartitioned_filesystem_is_one_volume() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        assert!(f.build()[0].volumes.is_empty());
        f.block("sda", 100, "exfat");
        f.mounted("sda", "");
        let volumes = &f.build()[0].volumes;
        assert_eq!(volumes.len(), 1);
        assert_eq!(volumes[0].name, "Whole drive");
        assert_eq!(volumes[0].content, "exFAT");
    }

    #[test]
    fn iso_stick_mounted_as_a_whole_is_in_use() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda1", "sda", 1, "iso9660");
        f.mounted("sda1", "");
        f.mounted("sda", "/run/media/me/ISO");
        assert!(f.build()[0].in_use());
    }

    #[test]
    fn encrypted_volume_shows_its_contents_once_unlocked() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda1", "sda", 1, "crypto_LUKS");
        f.interface("sda1", ENCRYPTED);
        let locked = f.build()[0].volumes[0].clone();
        assert_eq!(locked.encryption, Encryption::Locked);
        assert_eq!(locked.content, "Encrypted");
        assert!(!locked.in_use);

        f.block("dm_2d0", 100, "ext4");
        f.set(
            &format!("{BLOCKS}dm_2d0"),
            BLOCK,
            "CryptoBackingDevice",
            path(&format!("{BLOCKS}sda1")),
        );
        let unlocked = f.build()[0].volumes[0].clone();
        assert_eq!(unlocked.encryption, Encryption::Unlocked);
        assert_eq!(unlocked.content, "ext4");
        assert!(
            unlocked.in_use,
            "unlocked but unmounted still counts as in use"
        );
    }

    #[test]
    fn system_and_held_devices_are_in_use() {
        let mut f = Fixture::default();
        f.drive("ssd", "", "nvme0n1", 100);
        f.partition("nvme0n1p1", "nvme0n1", 1, "LVM2_member");
        f.host.held.insert("nvme0n1p1".into());
        let drives = f.build();
        assert!(drives[0].in_use());
        assert!(!drives[0].system);
        f.host.system.insert("nvme0n1".into());
        assert!(f.build()[0].system);
    }

    #[test]
    fn not_safe_until_the_unmount_job_ends() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda1", "sda", 1, "vfat");
        f.mounted("sda1", "");
        assert!(f.build()[0].safe_to_unplug());

        let job = "/org/freedesktop/UDisks2/jobs/1";
        f.set(job, JOB, "Objects", vec![path(&format!("{BLOCKS}sda1"))]);
        assert!(!f.build()[0].in_use());
        assert!(!f.build()[0].safe_to_unplug());

        // Jobs on other drives don't matter.
        f.set(job, JOB, "Objects", vec![path(&format!("{BLOCKS}sdb1"))]);
        assert!(f.build()[0].safe_to_unplug());
    }

    #[test]
    fn unplugging_is_never_called_safe_for_internal_or_held_drives() {
        let mut f = Fixture::default();
        f.drive("ssd", "", "sdb", 100);
        assert!(!f.build()[0].safe_to_unplug());

        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.host.held.insert("sda".into());
        assert!(!f.build()[0].safe_to_unplug());

        // The kernel says it is mounted, but UDisks2 hasn't noticed yet.
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.partition("sda1", "sda", 1, "vfat");
        f.host.mounted.insert("sda1".into());
        assert!(!f.build()[0].safe_to_unplug());
    }

    #[test]
    fn system_volumes_have_no_actions() {
        let mut f = Fixture::default();
        f.drive("ssd", "", "sda", 100);
        f.partition("sda1", "sda", 1, "ext4");
        f.mounted("sda1", "/");
        assert!(f.build()[0].can_unmount_any());
        f.host.system.insert("sda1".into());
        assert!(!f.build()[0].can_unmount_any());
        f.mounted("sda1", "");
        assert!(!f.build()[0].volumes[0].can_mount());
    }

    #[test]
    fn power_off_and_eject_follow_the_drive_but_never_the_system() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        assert!(!f.build()[0].can_power_off && !f.build()[0].can_eject);
        for name in ["CanPowerOff", "Ejectable", "MediaRemovable"] {
            f.set(&format!("{DRIVES}stick"), DRIVE, name, true);
        }
        assert!(f.build()[0].can_power_off && f.build()[0].can_eject);
        f.host.system.insert("sda".into());
        assert!(!f.build()[0].can_power_off && !f.build()[0].can_eject);
    }

    #[test]
    fn only_writable_external_drives_can_be_erased() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        assert!(f.build()[0].can_erase());
        f.set(&format!("{BLOCKS}sda"), BLOCK, "ReadOnly", true);
        assert!(!f.build()[0].can_erase());

        let mut f = Fixture::default();
        f.drive("ssd", "", "sda", 100);
        assert!(!f.build()[0].can_erase());

        // Linux running from a USB drive.
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.host.system.insert("sda".into());
        assert!(!f.build()[0].can_erase());
    }

    #[test]
    fn finds_drives_sharing_a_usb_device() {
        let mut f = Fixture::default();
        for (id, block, size, sibling) in [
            ("a", "sda", 100, "usb1"),
            ("b", "sdb", 100, "usb1"),
            ("empty", "sdc", 0, "usb1"),
            ("other", "sdd", 100, "usb2"),
            ("x", "sde", 100, ""),
            ("y", "sdf", 100, ""),
        ] {
            f.drive(id, "usb", block, size);
            f.set(
                &format!("{DRIVES}{id}"),
                DRIVE,
                "SiblingId",
                sibling.to_owned(),
            );
        }
        let drives = f.build();
        let siblings = |device: &str| -> Vec<&str> {
            let drive = drives.iter().find(|d| d.device == device).unwrap();
            drive.siblings(&drives).map(|d| d.device.as_str()).collect()
        };
        assert_eq!(siblings("/dev/sda"), ["/dev/sdb"]);
        assert!(siblings("/dev/sde").is_empty());

        // Unplugging one would unplug the other.
        f.host.mounted.insert("sdb".into());
        for drive in f.build() {
            let safe = !["/dev/sda", "/dev/sdb"].contains(&drive.device.as_str());
            assert_eq!(drive.safe_to_unplug(), safe && drive.size > 0);
        }
    }

    #[test]
    fn an_identical_drive_is_not_the_same_target() {
        let mut f = Fixture::default();
        f.drive("stick", "usb", "sda", 100);
        f.host.sequences.insert("sda".into(), 5);
        let before = f.build()[0].target();
        assert_eq!(f.build()[0].target(), before);
        f.host.sequences.insert("sda".into(), 6);
        assert_ne!(f.build()[0].target(), before);
    }

    #[test]
    fn empty_card_reader_has_no_media() {
        let mut f = Fixture::default();
        f.drive("reader", "usb", "sda", 0);
        assert!(!f.build()[0].has_media());
    }

    #[test]
    fn sizes_and_names() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(31_914_983_424), "31.9 GB");
        assert_eq!(format_size(999_999), "1.0 MB");
        assert_eq!(format_size(1_000_204_886_016), "1.0 TB");
        assert_eq!(drive_name("SanDisk", "SanDisk Ultra"), "SanDisk Ultra");
        assert_eq!(drive_name("", ""), "Unknown drive");
    }
}
