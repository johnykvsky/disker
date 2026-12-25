//! Copying a disk image to an opened drive, and checking the copy.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{Advice, OFlags};

const CHUNK: usize = 1024 * 1024;
/// How much to write before waiting until it has reached the drive. Without
/// this, progress would run ahead and cancelling would take minutes.
const FLUSH_EVERY: u64 = 16 * CHUNK as u64;
/// Memory and size alignment for reading around the cache. Covers all common
/// sector sizes.
const ALIGNMENT: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub path: PathBuf,
    pub size: u64,
    /// Has the boot sector a computer looks for on a USB drive.
    pub boots_from_usb: bool,
}

impl Image {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// Opens an image and checks that it is something we can write.
pub fn open(path: &Path) -> Result<(File, Image), String> {
    let explain = |error: io::Error| format!("Can't read {}: {error}", path.display());
    // Opening something like a named pipe would wait forever.
    if !path.metadata().map_err(explain)?.is_file() {
        return Err(format!("{} isn't a file.", path.display()));
    }
    let file = File::open(path).map_err(explain)?;
    let size = file.metadata().map_err(explain)?.len();
    if size == 0 {
        return Err(format!("{} is empty.", path.display()));
    }
    let mut start = [0; 512];
    let length = start.len().min(size as usize);
    file.read_exact_at(&mut start[..length], 0)
        .map_err(explain)?;
    if is_compressed(&start) {
        return Err(format!(
            "{} is compressed. Unpack it first, then choose the image inside.",
            path.display()
        ));
    }
    let image = Image {
        path: path.to_owned(),
        size,
        boots_from_usb: start[510..] == [0x55, 0xaa],
    };
    Ok((file, image))
}

fn is_compressed(start: &[u8]) -> bool {
    const SIGNATURES: [&[u8]; 6] = [
        b"\xfd7zXZ\0",
        b"\x1f\x8b",
        b"PK\x03\x04",
        b"BZh",
        b"\x28\xb5\x2f\xfd",
        b"7z\xbc\xaf\x27\x1c",
    ];
    SIGNATURES.iter().any(|s| start.starts_with(s))
}

/// Shared between the window and the thread doing the work.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Writing,
    Checking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug)]
pub enum CopyError {
    Cancelled,
    Image(io::Error),
    Drive(io::Error),
    /// The drive returned something else than was written to it.
    Different,
}

/// Writes the image to the start of the drive and waits until it is there.
pub fn write(
    image: &File,
    drive: &File,
    size: u64,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<(), CopyError> {
    let mut buffer = vec![0; CHUNK];
    let mut done = 0;
    let mut flushed = 0;
    while done < size {
        if cancel.is_cancelled() {
            return Err(CopyError::Cancelled);
        }
        let length = (size - done).min(CHUNK as u64) as usize;
        let chunk = &mut buffer[..length];
        image.read_exact_at(chunk, done).map_err(CopyError::Image)?;
        drive.write_all_at(chunk, done).map_err(CopyError::Drive)?;
        done += length as u64;
        if done - flushed >= FLUSH_EVERY || done == size {
            drive.sync_data().map_err(CopyError::Drive)?;
            flushed = done;
        }
        progress(Progress {
            phase: Phase::Writing,
            done: flushed,
            total: size,
        });
    }
    drive.sync_all().map_err(CopyError::Drive)
}

/// Reads the drive back and compares it with the image.
pub fn check(
    image: &File,
    drive: &File,
    size: u64,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<(), CopyError> {
    // Read from the drive, not from what Linux still remembers of it. The
    // second way is the reliable one, but not every device allows it.
    let _ = rustix::fs::fadvise(drive, 0, None, Advice::DontNeed);
    let flags = rustix::fs::fcntl_getfl(drive).unwrap_or(OFlags::empty());
    let direct = rustix::fs::fcntl_setfl(drive, flags | OFlags::DIRECT).is_ok();

    let mut expected = vec![0; CHUNK];
    let mut memory = vec![0; CHUNK + ALIGNMENT];
    let start = memory.as_ptr().align_offset(ALIGNMENT);
    let actual = &mut memory[start..start + CHUNK];

    let mut done = 0;
    while done < size {
        if cancel.is_cancelled() {
            return Err(CopyError::Cancelled);
        }
        let length = (size - done).min(CHUNK as u64) as usize;
        // Direct reads must be whole blocks, so the end of the image may need
        // a little more than its own length.
        let request = if direct {
            length.next_multiple_of(ALIGNMENT)
        } else {
            length
        };
        image
            .read_exact_at(&mut expected[..length], done)
            .map_err(CopyError::Image)?;
        read_at_least(drive, &mut actual[..request], length, done).map_err(CopyError::Drive)?;
        if actual[..length] != expected[..length] {
            return Err(CopyError::Different);
        }
        done += length as u64;
        progress(Progress {
            phase: Phase::Checking,
            done,
            total: size,
        });
    }
    Ok(())
}

/// Fills at least `needed` bytes of the buffer.
fn read_at_least(file: &File, buffer: &mut [u8], needed: usize, offset: u64) -> io::Result<()> {
    let mut filled = 0;
    while filled < needed {
        match file.read_at(&mut buffer[filled..], offset + filled as u64) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(length) => filled += length,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("disker-image-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, content: &[u8]) -> (PathBuf, File) {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            let file = File::options().read(true).write(true).open(&path).unwrap();
            (path, file)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Data without repeats, so that a misplaced chunk is noticed.
    fn data(size: usize) -> Vec<u8> {
        let mut state = 1u32;
        (0..size)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn writes_and_checks_sizes_around_chunk_borders() {
        let folder = Folder::new("copy");
        for size in [1, 512, CHUNK - 1, CHUNK, CHUNK + 1, 20 * CHUNK + 777] {
            let content = data(size);
            let (_, image) = folder.file("image", &content);
            let old = vec![0xee; size + 10_000];
            let (path, drive) = folder.file("drive", &old);
            let mut seen = Vec::new();
            let never = Cancel::default();
            write(&image, &drive, size as u64, &never, |p| seen.push(p)).unwrap();
            check(&image, &drive, size as u64, &never, |p| seen.push(p)).unwrap();

            let result = fs::read(&path).unwrap();
            assert!(result[..size] == content[..], "size {size}");
            assert!(result[size..] == old[size..], "wrote past the image");
            let last = |phase| seen.iter().rfind(|p| p.phase == phase).unwrap().done;
            assert_eq!(last(Phase::Writing), size as u64);
            assert_eq!(last(Phase::Checking), size as u64);
        }
    }

    #[test]
    fn notices_a_single_wrong_byte() {
        let folder = Folder::new("wrong");
        let size = 2 * CHUNK + 5;
        let content = data(size);
        let (_, image) = folder.file("image", &content);
        for position in [0, CHUNK, size - 1] {
            let mut damaged = content.clone();
            damaged[position] ^= 1;
            let (_, drive) = folder.file("drive", &damaged);
            let result = check(&image, &drive, size as u64, &Cancel::default(), |_| {});
            assert!(matches!(result, Err(CopyError::Different)), "{position}");
        }
    }

    #[test]
    fn stops_when_cancelled_or_full() {
        let folder = Folder::new("stop");
        let size = 40 * CHUNK;
        let (_, image) = folder.file("image", &data(size));
        let (path, drive) = folder.file("drive", b"");
        let cancel = Cancel::default();
        let result = write(&image, &drive, size as u64, &cancel, |_| cancel.cancel());
        assert!(matches!(result, Err(CopyError::Cancelled)));
        assert_eq!(fs::metadata(path).unwrap().len(), CHUNK as u64);

        let full = File::options().write(true).open("/dev/full").unwrap();
        let result = write(&image, &full, size as u64, &Cancel::default(), |_| {});
        assert!(matches!(result, Err(CopyError::Drive(_))));
    }

    #[test]
    fn recognises_images() {
        let folder = Folder::new("open");
        let mut boot = vec![0; 2048];
        boot[510..512].copy_from_slice(&[0x55, 0xaa]);
        let (path, _) = folder.file("linux.iso", &boot);
        let (_, image) = open(&path).unwrap();
        assert!(image.boots_from_usb);
        assert_eq!((image.size, image.name().as_str()), (2048, "linux.iso"));

        let (path, _) = folder.file("windows.iso", &[0; 2048]);
        assert!(!open(&path).unwrap().1.boots_from_usb);
        for content in [&b""[..], b"PK\x03\x04", b"\xfd7zXZ\0"] {
            let (path, _) = folder.file("bad.iso", content);
            assert!(open(&path).is_err());
        }
        assert!(open(&folder.0).is_err(), "a folder");
        assert!(open(&folder.0.join("none")).is_err());
    }
}
