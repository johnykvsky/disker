//! What the dialogs contain, and the progress of writing an image.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};

use disker::format::FileSystem;
use disker::image::{self, Image, Phase, Progress};
use disker::model::{Drive, format_size};
use eframe::egui;

use super::look::{bold, colors};
use super::{EraseForm, Request, RestoreForm, Writing};

/// The drive about to be overwritten, and what would be lost with it.
fn what_is_deleted(ui: &mut egui::Ui, drive: &Drive) {
    ui.label(format!(
        "{} · {} · {}",
        format_size(drive.size),
        drive.connection,
        drive.device
    ));
    ui.add_space(8.0);
    ui.colored_label(colors(ui).red, "Everything on this drive will be deleted:");
    if drive.volumes.is_empty() {
        ui.label("No partitions were found on it.");
    }
    egui::ScrollArea::vertical()
        .max_height(90.0)
        .show(ui, |ui| {
            for volume in &drive.volumes {
                let used = volume.usage.map_or(String::new(), |usage| {
                    format!(", {} used", format_size(usage.used))
                });
                ui.label(format!(
                    "• {} ({}, {}{used})",
                    volume.name,
                    volume.content,
                    format_size(volume.size)
                ));
            }
        });
}

/// Opens the desktop's own file picker, and then the image, without holding up
/// the window.
fn pick_image(ui: &egui::Ui, frame: &eframe::Frame) -> Receiver<Result<Image, String>> {
    let (sender, receiver) = channel();
    let dialog = rfd::FileDialog::new()
        .set_title("Choose a disk image")
        .add_filter("Disk images", &["iso", "img", "ISO", "IMG"])
        .add_filter("All files", &["*"])
        .set_parent(frame);
    let ctx = ui.ctx().clone();
    std::thread::spawn(move || {
        if let Some(path) = dialog.pick_file() {
            let _ = sender.send(image::open(&path).map(|(_, image)| image));
        }
        drop(sender);
        ctx.request_repaint();
    });
    receiver
}

/// Returns true to write the image, or false to cancel.
pub fn restore_form(
    ui: &mut egui::Ui,
    frame: &eframe::Frame,
    drive: &Drive,
    form: &mut RestoreForm,
) -> Option<bool> {
    ui.heading(format!("Write an image to {}?", drive.name));
    what_is_deleted(ui, drive);

    ui.add_space(12.0);
    ui.label(bold("Image"));
    ui.horizontal(|ui| {
        let picking = form.picker.is_some();
        if ui
            .add_enabled(!picking, egui::Button::new("Choose file…"))
            .clicked()
        {
            form.picker = Some(pick_image(ui, frame));
        }
        let text = match &form.image {
            Some(Ok(image)) => format!("{} ({})", image.name(), format_size(image.size)),
            _ => "An .iso or .img file".to_owned(),
        };
        ui.add(egui::Label::new(text).truncate());
    });
    let fits = match &form.image {
        None => false,
        Some(Err(error)) => {
            ui.colored_label(colors(ui).red, error);
            false
        }
        Some(Ok(image)) if image.size > drive.size => {
            ui.colored_label(colors(ui).red, "This image is larger than the drive.");
            false
        }
        Some(Ok(image)) => {
            if !image.boots_from_usb {
                ui.colored_label(
                    colors(ui).amber,
                    "A computer may not start from this image on a USB drive. Windows installers, for example, need a special tool.",
                );
            }
            true
        }
    };

    ui.add_space(12.0);
    ui.add_enabled_ui(fits, |ui| {
        ui.checkbox(
            &mut form.agreed,
            format!("Delete everything on {}", drive.name),
        );
    });
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let ready = form.agreed && fits;
        if ui
            .add_enabled(ready, egui::Button::new("Write image"))
            .clicked()
        {
            Some(true)
        } else {
            ui.button("Cancel").clicked().then_some(false)
        }
    })
    .inner
}

pub fn writing_status(ui: &mut egui::Ui, writing: &Writing) -> Option<Request> {
    let Some(progress) = writing.progress else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.colored_label(
                colors(ui).amber,
                "Preparing. You may be asked for your password.",
            );
        });
        return None;
    };
    let (title, button) = match progress.phase {
        Phase::Writing => ("Writing", "Cancel"),
        Phase::Checking => ("Checking", "Skip the check"),
    };
    let cancelled = writing.cancel.is_cancelled();
    let title = if cancelled { "Stopping" } else { title };
    ui.colored_label(
        colors(ui).amber,
        format!("{title} {}. Don't unplug the drive.", writing.image),
    );
    let share = progress.done as f32 / progress.total as f32;
    ui.add(egui::ProgressBar::new(share).show_percentage());
    ui.label(progress_text(
        progress,
        writing.since.elapsed().as_secs_f64(),
    ));
    ui.add_enabled(!cancelled, egui::Button::new(button))
        .clicked()
        .then_some(Request::CancelWriting)
}

pub fn progress_text(progress: Progress, seconds: f64) -> String {
    let mut text = format!(
        "{} of {}",
        format_size(progress.done),
        format_size(progress.total)
    );
    // The first moments say little about the speed.
    if seconds >= 3.0 && progress.done > 0 {
        let speed = progress.done as f64 / seconds;
        let left = (progress.total - progress.done) as f64 / speed;
        text += &format!(" · {}/s", format_size(speed as u64));
        text += &match left {
            left if left < 60.0 => " · less than a minute left".to_owned(),
            left => format!(" · about {:.0} min left", (left / 60.0).ceil()),
        };
    }
    text
}

/// Returns true to erase the drive, or false to cancel.
pub fn erase_form(
    ui: &mut egui::Ui,
    drive: &Drive,
    form: &mut EraseForm,
    missing_tools: &HashMap<FileSystem, String>,
) -> Option<bool> {
    ui.heading(format!("Erase {}?", drive.name));
    what_is_deleted(ui, drive);

    ui.add_space(12.0);
    ui.label(bold("Format"));
    for filesystem in FileSystem::ALL {
        let problem = if let Some(tool) = missing_tools.get(&filesystem) {
            Some(format!("Needs {tool}, which isn't installed"))
        } else if !filesystem.fits(drive.size) {
            Some("Not for drives over 2 TB".to_owned())
        } else {
            None
        };
        ui.horizontal(|ui| {
            ui.add_enabled_ui(problem.is_none(), |ui| {
                ui.radio_value(&mut form.filesystem, filesystem, filesystem.name());
            });
            ui.weak(problem.as_deref().unwrap_or(filesystem.description()));
        });
    }

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        // As high as the text field, so that both are on one line.
        ui.set_min_height(34.0);
        let title = ui.label(bold("Name"));
        ui.add(egui::TextEdit::singleline(&mut form.label).hint_text("Optional"))
            .labelled_by(title.id);
    });
    let label = form.filesystem.check_label(&form.label);
    // Always takes the space, so that nothing moves while typing.
    ui.colored_label(
        colors(ui).red,
        label.as_ref().err().map_or(" ", String::as_str),
    );

    ui.checkbox(
        &mut form.agreed,
        format!("Delete everything on {}", drive.name),
    );
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let ready = form.agreed
            && label.is_ok()
            && form.filesystem.fits(drive.size)
            && !missing_tools.contains_key(&form.filesystem);
        if ui
            .add_enabled(ready, egui::Button::new("Erase drive"))
            .clicked()
        {
            Some(true)
        } else {
            ui.button("Cancel").clicked().then_some(false)
        }
    })
    .inner
}
