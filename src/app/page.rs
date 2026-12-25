//! The drive list, and the page about the selected drive.

use disker::model::{Drive, Encryption, Group, Volume, format_size};
use disker::worker::Action;
use eframe::egui::{self, Align, Align2, Color32, Layout, Rect, RichText, Sense, Stroke, vec2};

use super::look::{BAR, Colors, Icon, bold, colors, draw, draw_drive, icon_button, paint_text};
use super::{Request, Writing, dialogs::writing_status};

const ROW: f32 = 46.0;
const MAP: f32 = 120.0;
/// Partitions are drawn at least this wide, to be readable and clickable.
const NARROWEST: f32 = 90.0;

/// Such as "31 GB Drive".
fn title(drive: &Drive) -> String {
    let kind = match drive.group {
        Group::Internal => "Disk",
        Group::External => "Drive",
    };
    if !drive.has_media() {
        return format!("Empty {kind}");
    }
    let size = format_size(drive.size);
    // Decimals only matter for small numbers.
    let size = match size.split_once(' ') {
        Some((number, unit)) => match number.parse::<f64>() {
            Ok(number) if number >= 10.0 => format!("{number:.0} {unit}"),
            _ => size,
        },
        None => size,
    };
    format!("{size} {kind}")
}

pub fn drive_list(ui: &mut egui::Ui, drives: &[Drive], selected: &mut Option<String>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for drive in drives {
        let is_selected = selected.as_ref() == Some(&drive.id);
        if drive_row(ui, drive, is_selected).clicked() {
            *selected = Some(drive.id.clone());
        }
    }
}

fn drive_row(ui: &mut egui::Ui, drive: &Drive, selected: bool) -> egui::Response {
    let size = vec2(ui.available_width(), ROW);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let title = title(drive);
    response.widget_info(|| {
        let name = format!("{title}, {}", drive.name);
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, name)
    });

    let colors = colors(ui);
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, colors.chosen);
    } else if response.hovered() {
        painter.rect_filled(rect, 0.0, colors.page);
    }
    focus_ring(&painter, rect, &response, colors);
    draw_drive(
        &painter,
        rect.min + vec2(9.0, 8.5),
        drive.group == Group::External,
    );
    let (text, dim) = if selected {
        (Color32::WHITE, Color32::from_gray(230))
    } else {
        (colors.text, colors.dim)
    };
    let width = rect.width() - 50.0;
    for (y, line, size, color) in [(6.0, &title, 13.5, text), (25.0, &drive.name, 11.5, dim)] {
        let at = rect.min + vec2(42.0, y);
        paint_text(
            &painter,
            at,
            Align2::LEFT_TOP,
            line,
            (size, false),
            color,
            width,
        );
    }
    response
}

/// Shows which drive or partition the keyboard is on.
fn focus_ring(painter: &egui::Painter, rect: Rect, response: &egui::Response, colors: &Colors) {
    if response.has_focus() {
        let stroke = Stroke::new(1.5, colors.text);
        painter.rect_stroke(rect.shrink(1.0), 0.0, stroke, egui::StrokeKind::Inside);
    }
}

/// The bar at the top: which drive this is, and what can be done with all of it.
pub fn title_bar(ui: &mut egui::Ui, drive: &Drive, working: bool) -> Option<Request> {
    let mut request = None;
    let colors = colors(ui);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.add_enabled_ui(!working, |ui| {
            // From right to left.
            if drive.can_erase() {
                request = drive_menu(ui);
            }
            if drive.can_power_off
                && icon_button(ui, Icon::Power, "Power off", false, colors.text)
                    .on_hover_text(
                        "Power off: unmounts everything and cuts the power. Plug the drive in again to use it",
                    )
                    .clicked()
            {
                request = Some(Request::PowerOff);
            }
            if drive.can_eject
                && icon_button(ui, Icon::Eject, "Eject", false, colors.text)
                    .on_hover_text(
                        "Eject: unmounts and releases a memory card, while the reader stays connected",
                    )
                    .clicked()
            {
                request = Some(Request::Run(Action::Eject));
            }
        });
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add_space(7.0);
            ui.add(egui::Label::new(bold(title(drive)).size(13.5)).truncate());
            ui.add(egui::Label::new(RichText::new(&drive.device).size(11.5).weak()).truncate());
        });
    });
    request
}

/// Holds what deletes everything, away from the buttons for everyday use.
fn drive_menu(ui: &mut egui::Ui) -> Option<Request> {
    let mut request = None;
    let colors = colors(ui);
    let button = icon_button(ui, Icon::Menu, "More", false, colors.text)
        .on_hover_text("Restore an image or erase the drive");
    egui::Popup::menu(&button)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            if icon_button(ui, Icon::Restore, "Restore image…", true, colors.red).clicked() {
                request = Some(Request::Restore);
            }
            if icon_button(ui, Icon::Erase, "Erase drive…", true, colors.red).clicked() {
                request = Some(Request::Erase);
            }
        });
    request
}

/// Everything below the title bar.
pub fn details(
    ui: &mut egui::Ui,
    drive: &Drive,
    working: bool,
    writing: Option<&Writing>,
    chosen: &mut Option<String>,
) -> Option<Request> {
    let mut request = None;
    fact(ui, "Model", &drive.name);
    if !drive.serial.is_empty() {
        fact(ui, "Serial Number", &drive.serial);
    }
    if drive.has_media() {
        let size = format!("{} ({})", format_size(drive.size), drive.connection);
        fact(ui, "Size", &size);
    } else {
        fact(ui, "Connection", &drive.connection);
    }
    if drive.group == Group::External && drive.has_media() && drive.read_only {
        fact(ui, "Access", "Write-protected");
    }
    row(ui, "Status", |ui| status(ui, drive, working));
    if let Some(writing) = writing {
        ui.add_space(8.0);
        request = writing_status(ui, writing);
    }
    if !drive.has_media() {
        return request;
    }

    ui.add_space(12.0);
    ui.label(bold("Volumes").size(13.5));
    ui.add_space(2.0);
    // The largest one is most likely what people are looking for.
    let volume = drive
        .volumes
        .iter()
        .find(|v| Some(&v.id) == chosen.as_ref())
        .or(drive.volumes.iter().rev().max_by_key(|v| v.size));
    let Some(volume) = volume else {
        ui.weak("This drive has no partitions");
        return request;
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(clicked) = map(ui, drive, volume) {
            *chosen = Some(clicked);
        }
        request = toolbar(ui, drive, volume, working).or(request.take());
    });
    ui.add_space(8.0);
    volume_facts(ui, volume);
    request
}

/// A name on the left and something about it on the right.
fn row(ui: &mut egui::Ui, name: &str, value: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.allocate_ui_with_layout(
            vec2(96.0, 18.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.set_min_width(96.0);
                ui.weak(name);
            },
        );
        value(ui);
    });
}

fn fact(ui: &mut egui::Ui, name: &str, value: &str) {
    row(ui, name, |ui| {
        ui.add(egui::Label::new(value).wrap());
    });
}

fn status(ui: &mut egui::Ui, drive: &Drive, working: bool) {
    let colors = colors(ui);
    ui.spacing_mut().item_spacing.x = 7.0;
    let (color, text) = if working {
        ui.spinner();
        let text = RichText::new("Working. Don't unplug the drive yet.").color(colors.amber);
        ui.add(egui::Label::new(text).wrap());
        return;
    } else if !drive.has_media() {
        ui.label("Nothing is inserted");
        return;
    } else if drive.system {
        (colors.amber, "System drive")
    } else if drive.in_use() && drive.group == Group::External {
        (colors.amber, "In use. Unmount before unplugging")
    } else if drive.in_use() {
        (colors.amber, "In use")
    } else if drive.safe_to_unplug() {
        (colors.green, "Safe to unplug")
    } else if drive.group == Group::External && drive.sibling_in_use {
        (
            colors.amber,
            "Not in use, but another drive in the same USB device is. Don't unplug the device",
        )
    } else {
        (colors.green, "Not in use")
    };
    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(dot.center(), 4.5, color);
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

enum Part<'a> {
    Volume(&'a Volume),
    Free(u64),
}

impl Part<'_> {
    fn size(&self) -> u64 {
        match self {
            Part::Volume(volume) => volume.size,
            Part::Free(size) => *size,
        }
    }
}

/// The partitions in order, with the larger unused areas between them.
fn parts(drive: &Drive) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut end = 0;
    let gap = |from: u64, to: u64, parts: &mut Vec<_>| {
        let size = to.saturating_sub(from);
        // Small gaps are normal and of no interest.
        if size > drive.size / 100 {
            parts.push(Part::Free(size));
        }
    };
    for volume in &drive.volumes {
        gap(end, volume.offset, &mut parts);
        parts.push(Part::Volume(volume));
        end = end.max(volume.offset + volume.size);
    }
    gap(end, drive.size, &mut parts);
    parts
}

/// Shares out the width by size, but gives small parts a readable width.
fn widths(sizes: &[u64], total: f32) -> Vec<f32> {
    let least = NARROWEST.min(total / sizes.len().max(1) as f32);
    let mut small = vec![false; sizes.len()];
    loop {
        let count = small.iter().filter(|s| **s).count();
        let left = total - least * count as f32;
        let sum: f64 = sizes
            .iter()
            .zip(&small)
            .filter(|(_, small)| !**small)
            .map(|(size, _)| *size as f64)
            .sum();
        let share = |size: u64| {
            if sum > 0.0 {
                (size as f64 / sum) as f32 * left
            } else {
                0.0
            }
        };
        let more = (0..sizes.len()).find(|&i| !small[i] && share(sizes[i]) < least - 0.01);
        match more {
            Some(index) => small[index] = true,
            None => {
                return sizes
                    .iter()
                    .zip(&small)
                    .map(|(size, small)| if *small { least } else { share(*size) })
                    .collect();
            }
        }
    }
}

/// Draws the partitions side by side. Returns the one that was clicked.
fn map(ui: &mut egui::Ui, drive: &Drive, chosen: &Volume) -> Option<String> {
    let colors = colors(ui);
    let mut clicked = None;
    let parts = parts(drive);
    let sizes: Vec<u64> = parts.iter().map(Part::size).collect();
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), MAP), Sense::hover());
    let mut left = area.left();
    for (part, width) in parts.iter().zip(widths(&sizes, area.width())) {
        let rect = Rect::from_min_size(egui::pos2(left, area.top()), vec2(width, MAP));
        left += width;
        match part {
            Part::Free(size) => {
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, colors.page);
                tile_text(
                    &painter,
                    rect,
                    ("Free space", false),
                    &format_size(*size),
                    colors.dim,
                );
                outline(&painter, rect, colors);
            }
            Part::Volume(volume) => {
                if volume_tile(ui, rect, volume, volume.id == chosen.id).clicked() {
                    clicked = Some(volume.id.clone());
                }
            }
        }
    }
    clicked
}

fn outline(painter: &egui::Painter, rect: Rect, colors: &Colors) {
    let stroke = Stroke::new(1.0, colors.line);
    painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
}

fn tile_text(
    painter: &egui::Painter,
    rect: Rect,
    (name, is_bold): (&str, bool),
    details: &str,
    color: Color32,
) {
    let width = rect.width() - 10.0;
    for (y, text, font) in [
        (-10.0, name, (12.5, is_bold)),
        (8.0, details, (11.5, false)),
    ] {
        let at = rect.center() + vec2(0.0, y);
        paint_text(painter, at, Align2::CENTER_CENTER, text, font, color, width);
    }
}

fn volume_tile(ui: &mut egui::Ui, rect: Rect, volume: &Volume, selected: bool) -> egui::Response {
    let colors = colors(ui);
    let response = ui.interact(rect, ui.scope_id().with(&volume.id), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, &volume.name)
    });
    let (fill, used, text) = if selected {
        (colors.chosen, colors.chosen_used, Color32::WHITE)
    } else if response.hovered() {
        (colors.page, colors.used, colors.text)
    } else {
        (colors.side, colors.used, colors.text)
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, fill);
    if let Some(usage) = volume.usage.filter(|u| u.total > 0) {
        let share = (usage.used as f32 / usage.total as f32).min(1.0);
        let full = Rect::from_min_size(rect.min, vec2(rect.width() * share, rect.height()));
        painter.rect_filled(full, 0.0, used);
    }
    let details = format!("{} {}", format_size(volume.size), volume.content);
    tile_text(&painter, rect, (&volume.name, true), &details, text);
    if volume.is_mounted() || volume.swap_active {
        let corner = rect.right_bottom() - vec2(14.0, 13.0);
        let symbol = Rect::from_center_size(corner, vec2(11.0, 11.0));
        draw(&painter, Icon::Play, symbol, text);
    }
    outline(&painter, rect, colors);
    focus_ring(&painter, rect, &response, colors);
    // Narrow partitions don't have room for all of the text.
    response.on_hover_text(format!("{}\n{details}", volume.name))
}

/// What can be done with the selected partition, and "Unmount all".
fn toolbar(ui: &mut egui::Ui, drive: &Drive, volume: &Volume, working: bool) -> Option<Request> {
    let mut request = None;
    let colors = colors(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BAR), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, colors.side);
    outline(ui.painter(), rect, colors);
    let area = egui::UiBuilder::new()
        .max_rect(rect.shrink2(vec2(7.0, 0.0)))
        .layout(Layout::left_to_right(Align::Center));
    // The space is already taken, so this must not move the layout along.
    let mut ui = ui.new_child(area);
    if working {
        ui.disable();
    }

    let button = |ui: &mut egui::Ui, enabled: bool, icon, name: &str, hint: &str| {
        ui.add_enabled_ui(enabled, |ui| {
            icon_button(ui, icon, name, false, colors.text)
                .on_hover_text(hint)
                .on_disabled_hover_text(hint)
                .clicked()
        })
        .inner
    };
    let mount = |read_only| {
        Some(Request::Run(Action::Mount {
            volume: volume.id.clone(),
            read_only,
        }))
    };
    if volume.can_unmount() {
        let name = match (volume.is_mounted(), volume.encryption) {
            (true, Encryption::Unlocked) => "Unmount and lock",
            (false, _) => "Lock",
            _ => "Unmount",
        };
        if button(&mut ui, true, Icon::Stop, name, name) {
            request = Some(Request::Run(Action::Unmount {
                volume: volume.id.clone(),
            }));
        }
    }
    // An unlocked volume can be both: ready to mount, and ready to lock.
    if volume.can_mount() && button(&mut ui, true, Icon::Play, "Mount", "Mount") {
        request = mount(false);
    }
    if volume.can_mount() || volume.is_mounted() {
        let folder = volume.mount_points.first();
        if button(
            &mut ui,
            folder.is_some(),
            Icon::Folder,
            "Open folder",
            "Open folder",
        ) && let Some(folder) = folder
        {
            request = Some(Request::Open(folder.clone()));
        }
    }
    if (volume.can_mount() || volume.can_unmount())
        && button(
            &mut ui,
            volume.can_mount(),
            Icon::Look,
            "Mount read-only",
            read_only_hint(&volume.filesystem_type),
        )
    {
        request = mount(true);
    }
    if drive.can_unmount_any() {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let room = ui.available_width() > 130.0;
            if icon_button(ui, Icon::Stop, "Unmount all", room, colors.text)
                .on_hover_text("Unmount every partition on this drive")
                .clicked()
            {
                request = Some(Request::Run(Action::UnmountAll));
            }
        });
    }
    request
}

/// Some filesystems finish earlier, interrupted writes even then, and UDisks2
/// doesn't let us turn that off for them.
fn read_only_hint(filesystem: &str) -> &'static str {
    match filesystem {
        "ext2" | "ext3" | "ext4" | "vfat" | "exfat" | "iso9660" | "udf" => {
            "Mount read-only: look at the files without changing anything on the drive"
        }
        _ => {
            "Mount read-only: the files can't be changed, but Linux may still repair the filesystem"
        }
    }
}

fn volume_facts(ui: &mut egui::Ui, volume: &Volume) {
    fact(ui, "Name", &volume.name);
    let used = volume.usage.map_or(String::new(), |usage| {
        format!(", {} used", format_size(usage.used))
    });
    fact(ui, "Size", &format!("{}{used}", format_size(volume.size)));
    let unlocked = match volume.encryption {
        Encryption::Unlocked => ", encrypted and unlocked",
        _ => "",
    };
    fact(ui, "Contents", &format!("{}{unlocked}", volume.content));
    fact(ui, "Device", &volume.device);
    if volume.is_mounted() {
        let how = if volume.read_only { " (read-only)" } else { "" };
        fact(
            ui,
            "Mounted at",
            &format!("{}{how}", volume.mount_points.join(", ")),
        );
        return;
    }
    let state = if volume.swap_active {
        "In use as swap"
    } else if volume.encryption == Encryption::Locked {
        "Locked"
    } else if volume.in_use && !volume.can_unmount() {
        "In use by another device or program"
    } else {
        "Not mounted"
    };
    fact(ui, "Status", state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_out_the_width() {
        assert_eq!(widths(&[3, 1], 800.0), [600.0, 200.0]);
        // Small parts stay readable, and the rest is still by size.
        assert_eq!(widths(&[1, 600, 200], 890.0), [90.0, 600.0, 200.0]);
        // Too many for a readable width, or nothing known about the sizes.
        assert_eq!(widths(&[1, 5, 1000, 1], 200.0), [50.0; 4]);
        assert_eq!(widths(&[0, 0], 300.0), [90.0, 90.0]);
        assert!(widths(&[], 300.0).is_empty());
    }
}
