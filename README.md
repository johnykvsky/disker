# disker

A small, fast Linux app for everyday work with USB drives: mount them, unplug
them safely, erase them, and write ISO images to them.

[![CI](https://github.com/johnykvsky/disker/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/johnykvsky/disker/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey)
![GUI: egui](https://img.shields.io/badge/GUI-egui-blue)

---

![screenshot](screenshot.png)

disker is written in Rust with [egui](https://github.com/emilk/egui). The disk
work is done by [UDisks2](https://github.com/storaged-project/udisks), the same
system service GNOME Disks uses.

## Features

- **Drive list:** internal drives, USB drives and memory cards, updated as you
  plug them in and out
- **Partition map:** how a drive is divided, and how full each mounted partition is
- **Mount and unmount:** one partition or the whole drive, with a read-only
  option
- **Safe to unplug:** shown only when nothing on the drive is in use and all
  data has been written
- **Busy drives:** names the programs that keep a drive in use, where possible
- **Power off and eject:** for USB drives and memory cards
- **Erase drive** (in the ⋮ menu): replaces everything with one exFAT, FAT32, NTFS or ext4
  partition
- **Restore image** (in the ⋮ menu): writes an `.iso` or `.img` file, then reads it back to check
  it
- **Fits in:** follows your desktop's light or dark theme, or uses the one you
  choose with *Theme* at the bottom left, and your desktop's font where possible

## Requirements

- Linux with UDisks2 and polkit, which most desktop distributions include
- OpenGL
- [Rust](https://rustup.rs) 1.95 or newer and `make`, only to build the app yourself
- An XDG desktop portal, for the file picker, theme and font
- For erasing, the tools of the filesystem you choose:

| Filesystem | Package |
|---|---|
| exFAT | `exfatprogs` |
| FAT32 | `dosfstools` |
| NTFS | `ntfs-3g` |
| ext4 | `e2fsprogs` |

Package names can differ between distributions. The erase dialog tells you if a
tool is missing.

## Download

[Releases](https://github.com/johnykvsky/disker/releases) have a build for x86-64,
made on Ubuntu 24.04: it needs glibc 2.39 or newer. To install it for the current
user, with `~/.local/bin` in your `PATH`:

```sh
tar -xzf disker-*-linux-x86_64.tar.gz -C ~/.local --strip-components=1
update-desktop-database ~/.local/share/applications
```

## Build and install

From the project folder, run:

```sh
make install
```

This builds disker and adds it to your applications menu. It installs to
`~/.local`, for your user only, and doesn't need `sudo`.

To install it for all users instead:

```sh
make build && sudo make install PREFIX=/usr/local
```

To remove it (with the same `PREFIX`, if you gave one):

```sh
make uninstall
```

## Safety

- The drive your system runs from can't be unmounted, powered off or erased.
- Only USB drives and memory cards can be erased or written to, and only after
  you confirm the drive.
- Right before the first change, disker checks that it is still the same drive.
- The window stays open while a drive is being erased or written to.
- Drives in use are never forced to unmount.
- disker doesn't run as root. Your system asks for a password when one is needed.

## Good to know

- **Erasing isn't a secure wipe.** Recovery software may still find old files.
- **Windows installer images** usually don't start from a USB drive written this
  way. Use a tool such as Ventoy or WoeUSB for them.
- **Unmounting in a terminal:** if you use `sudo umount`, wait for the command to
  finish before unplugging. disker can't see that it is still writing.
- **After powering off a drive,** unplug it and plug it in again to use it.
- **Mounting read-only** never changes a FAT, exFAT or ext4 partition. With others,
  such as XFS and Btrfs, Linux may still finish writes that were interrupted.

## Not planned

disker is meant to stay small. For these, use GNOME Disks or GParted:

- Creating, resizing or deleting individual partitions
- Checking and repairing filesystems
- Creating images from drives, and writing compressed images
- Benchmarks, drive settings and mounting at startup
- RAID and network drives

## Development

| Command | What it does |
|---|---|
| `make run` | Builds and starts the app |
| `make demo` | Starts it with made-up drives, so every button is safe to press |
| `make test` | Runs the tests |
| `make lint` | Checks formatting and common mistakes |
| `make fmt` | Formats the code |
| `make check` | Runs `lint` and `test`, the same as CI |
| `make build` | Builds the optimised app |
| `make clean` | Deletes everything that was built |

The tests never touch a real drive. They run against a stand-in for UDisks2 on a
private message bus, which needs `dbus-daemon`.

| Path | Contents |
|---|---|
| `src/app.rs` | The window, and what happens on a click |
| `src/app/page.rs` | The drive list and the page about a drive |
| `src/app/dialogs.rs` | The erase and restore dialogs |
| `src/app/look.rs` | Colours, fonts, symbols and buttons |
| `src/worker.rs` | Background thread between the window and UDisks2 |
| `src/model.rs` | Turns UDisks2's data into drives and partitions |
| `src/actions.rs` | Everything that changes a drive |
| `src/image.rs` | Writing and checking images |
| `src/host.rs` | Finds the system drive and the programs using a drive |
| `src/system_theme.rs` | Follows the desktop's light or dark theme |
| `src/font.rs` | Uses the desktop's font |
| `tests/fake/` | The stand-in for UDisks2 |

## License

[MIT](LICENSE)
