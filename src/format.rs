//! The filesystems a drive can be erased to, and their limits.

/// FAT32 and MBR partition tables both end at 2^32 sectors of 512 bytes.
const LIMIT_32_BIT: u64 = (1 << 32) * 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileSystem {
    ExFat,
    Fat32,
    Ntfs,
    Ext4,
}

impl FileSystem {
    pub const ALL: [Self; 4] = [Self::ExFat, Self::Fat32, Self::Ntfs, Self::Ext4];

    pub fn name(self) -> &'static str {
        match self {
            Self::ExFat => "exFAT",
            Self::Fat32 => "FAT32",
            Self::Ntfs => "NTFS",
            Self::Ext4 => "ext4",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ExFat => "Linux, Windows and Mac, with files of any size",
            Self::Fat32 => "Older devices such as TVs, with files up to 4 GB",
            Self::Ntfs => "Mostly for Windows",
            Self::Ext4 => "Only for Linux",
        }
    }

    /// The name UDisks2 uses.
    pub fn id(self) -> &'static str {
        match self {
            Self::ExFat => "exfat",
            Self::Fat32 => "vfat",
            Self::Ntfs => "ntfs",
            Self::Ext4 => "ext4",
        }
    }

    pub fn fits(self, drive_size: u64) -> bool {
        self != Self::Fat32 || drive_size <= LIMIT_32_BIT
    }

    /// Checks a drive name and returns it the way it will be stored. The name
    /// may be empty.
    pub fn check_label(self, label: &str) -> Result<String, String> {
        let label = label.trim();
        let (length, limit) = match self {
            Self::ExFat => (label.encode_utf16().count(), 11),
            Self::Fat32 => (label.len(), 11),
            Self::Ntfs => (label.encode_utf16().count(), 32),
            Self::Ext4 => (label.len(), 16),
        };
        if self == Self::Fat32 && !label.is_ascii() {
            return Err("FAT32 names can only use plain English letters.".to_owned());
        }
        if length > limit {
            return Err(format!(
                "{} names can have at most {limit} characters.",
                self.name()
            ));
        }
        if let Some(bad) = label
            .chars()
            .find(|c| c.is_control() || r#""*/:<>?\|"#.contains(*c))
        {
            return Err(if bad.is_control() {
                "The name contains an invisible character.".to_owned()
            } else {
                format!("The name can't contain {bad}")
            });
        }
        Ok(match self {
            Self::Fat32 => label.to_ascii_uppercase(),
            _ => label.to_owned(),
        })
    }
}

/// The partition table to use, as UDisks2 names it. MBR is understood by the
/// most devices, but can't describe large drives.
pub fn partition_table(drive_size: u64) -> &'static str {
    if drive_size <= LIMIT_32_BIT {
        "dos"
    } else {
        "gpt"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_names() {
        use FileSystem::*;
        assert_eq!(Fat32.check_label(" music ").unwrap(), "MUSIC");
        assert_eq!(ExFat.check_label("Zdjęcia").unwrap(), "Zdjęcia");
        assert_eq!(ExFat.check_label("").unwrap(), "");
        assert!(Fat32.check_label("Zdjęcia").is_err());
        assert!(ExFat.check_label("twelve chars").is_err());
        assert!(Ext4.check_label("exactly 16 chars").is_ok());
        assert!(Ext4.check_label("more than 16 chars").is_err());
        assert!(Ntfs.check_label("a/b").is_err());
        assert!(Ntfs.check_label("a\u{7}b").is_err());
    }

    #[test]
    fn large_drives() {
        const TB: u64 = 1_000_000_000_000;
        assert_eq!(partition_table(2 * TB), "dos");
        assert_eq!(partition_table(4 * TB), "gpt");
        assert!(FileSystem::Fat32.fits(2 * TB));
        assert!(!FileSystem::Fat32.fits(4 * TB));
        assert!(FileSystem::ExFat.fits(4 * TB));
    }
}
