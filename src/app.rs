//! The window: a list of drives on the left, details of one on the right.

use std::collections::{HashMap, HashSet};
use std::process::{Command as Process, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Instant;

use disker::format::FileSystem;
use disker::image::{Cancel, Image, Progress};
use disker::model::{Drive, Group, Target, format_size};
use disker::worker::{self, Action, Command, Update, Worker};
use eframe::egui::{self, Frame, Margin, ThemePreference};

use crate::system_theme::System;

mod dialogs;
pub mod look;
mod page;

use dialogs::{erase_form, restore_form};
use look::{BAR, bold, colors};

pub struct App {
    worker: Worker,
    /// `None` until the first answer from UDisks2.
    drives: Option<Vec<Drive>>,
    error: Option<String>,
    selected: Option<String>,
    /// The volume picked on the page. Without one, the largest is shown.
    volume: Option<String>,
    /// Drives with an action running, by id, and what to say if it succeeds.
    working: HashMap<String, Option<String>>,
    /// The last problem with each drive, by id.
    problems: HashMap<String, String>,
    /// Good news about a drive, which may be gone by now.
    notice: Option<Notice>,
    /// The question currently on screen.
    question: Option<Question>,
    /// The erase dialog, while it is open.
    erase: Option<EraseForm>,
    /// The restore dialog, while it is open.
    restore: Option<RestoreForm>,
    /// Images being written, by drive id.
    writing: HashMap<String, Writing>,
    /// Drives being erased, by id.
    erasing: HashSet<String>,
    /// Filesystems that can't be created, and the program each one needs.
    missing_tools: HashMap<FileSystem, String>,
    theme: ThemePreference,
    /// Present once the theme was "Auto". Its thread runs until the app ends.
    system: Option<System>,
}

/// Where the choice of theme is stored.
const THEME: &str = "theme";

struct RestoreForm {
    /// What the user is looking at. If it changes, the dialog closes.
    target: Target,
    image: Option<Result<Image, String>>,
    /// The file picker, while it is open. Sends nothing when cancelled.
    picker: Option<Receiver<Result<Image, String>>>,
    agreed: bool,
}

struct Writing {
    image: String,
    cancel: Cancel,
    progress: Option<Progress>,
    /// When the current phase started, to work out the speed.
    since: Instant,
}

struct EraseForm {
    /// What the user is looking at. If it changes, the dialog closes.
    target: Target,
    filesystem: FileSystem,
    label: String,
    agreed: bool,
}

struct Notice {
    drive: String,
    text: String,
    good: bool,
}

struct Question {
    drive: String,
    text: String,
    action: Action,
}

/// What a click on the details page asks for.
enum Request {
    Run(Action),
    Open(String),
    PowerOff,
    Erase,
    Restore,
    CancelWriting,
    DismissProblem,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let repaint = cc.egui_ctx.clone();
        let worker = worker::start(move || repaint.request_repaint());
        let mut app = Self::with_worker(&cc.egui_ctx, worker);
        app.theme = cc
            .storage
            .and_then(|storage| eframe::get_value(storage, THEME))
            .unwrap_or(ThemePreference::System);
        app.apply_theme(&cc.egui_ctx);
        app
    }

    fn with_worker(ctx: &egui::Context, worker: Worker) -> Self {
        look::set_up(ctx);
        Self {
            worker,
            drives: None,
            error: None,
            selected: None,
            volume: None,
            working: HashMap::new(),
            problems: HashMap::new(),
            notice: None,
            question: None,
            erase: None,
            restore: None,
            writing: HashMap::new(),
            missing_tools: HashMap::new(),
            erasing: HashSet::new(),
            theme: ThemePreference::Dark,
            system: None,
        }
    }

    /// The window library isn't told the theme of the desktop on Linux.
    fn apply_theme(&mut self, ctx: &egui::Context) {
        let mut theme = self.theme;
        if theme == ThemePreference::System {
            let system = self.system.get_or_insert_with(|| System::follow(ctx));
            theme = system.theme().map_or(theme, Into::into);
        }
        if ctx.options(|o| o.theme_preference) != theme {
            ctx.set_theme(theme);
        }
    }

    fn receive(&mut self) {
        while let Ok(update) = self.worker.updates.try_recv() {
            match update {
                Update::Drives(drives) => {
                    self.error = None;
                    let still_there = drives.iter().any(|d| Some(&d.id) == self.selected.as_ref());
                    if !still_there {
                        // USB drives are what people usually come here for.
                        self.selected = drives
                            .iter()
                            .find(|d| d.group == Group::External && d.has_media())
                            .or(drives.first())
                            .map(|d| d.id.clone());
                    }
                    let present =
                        |list: &[Drive], id: &str| list.iter().any(|d| d.id == id && d.has_media());
                    // "You can unplug it" is wrong once it is plugged in again.
                    let before = self.drives.as_deref().unwrap_or_default();
                    self.notice.take_if(|notice| {
                        !present(before, &notice.drive) && present(&drives, &notice.drive)
                    });
                    self.question.take_if(|q| !present(&drives, &q.drive));
                    let same = |target: &Target| drives.iter().any(|d| d.target() == *target);
                    self.erase.take_if(|form| !same(&form.target));
                    self.restore.take_if(|form| !same(&form.target));
                    self.problems
                        .retain(|id, _| drives.iter().any(|d| &d.id == id));
                    self.drives = Some(drives);
                }
                // Don't keep showing drives that may no longer be there.
                Update::Disconnected(error) => {
                    self.error = Some(error);
                    self.drives = None;
                    self.working.clear();
                    self.erasing.clear();
                    self.question = None;
                    self.erase = None;
                    self.restore = None;
                    for (_, writing) in self.writing.drain() {
                        writing.cancel.cancel();
                    }
                }
                Update::Progress { drive, progress } => {
                    if let Some(writing) = self.writing.get_mut(&drive) {
                        if writing.progress.map(|p| p.phase) != Some(progress.phase) {
                            writing.since = Instant::now();
                        }
                        writing.progress = Some(progress);
                    }
                }
                Update::MissingTools(missing) => self.missing_tools = missing,
                Update::Finished { drive, error } => {
                    let mut success = self.working.remove(&drive).flatten();
                    self.erasing.remove(&drive);
                    // Can only be the request to wait for this.
                    self.problems.remove(&drive);
                    if let Some(writing) = self.writing.remove(&drive) {
                        let checked = if writing.cancel.is_cancelled() {
                            "The check was skipped."
                        } else {
                            "The check found no errors."
                        };
                        success = Some(format!("{} was written. {checked}", writing.image));
                    }
                    let is_gone = self.drive(&drive).is_none();
                    match error {
                        None => {
                            if let Some(text) = success {
                                self.notice = Some(Notice {
                                    drive,
                                    text,
                                    good: true,
                                });
                            }
                        }
                        // The user cancelled it.
                        Some(error) if error.is_empty() => {}
                        // Unplugged in the middle: there is no page for it.
                        Some(text) if is_gone => {
                            self.notice = Some(Notice {
                                drive,
                                text,
                                good: false,
                            });
                        }
                        Some(error) => {
                            self.problems.insert(drive, error);
                        }
                    }
                }
            }
        }
    }

    fn handle(&mut self, drive: String, request: Request) {
        match request {
            Request::Run(action) => {
                self.problems.remove(&drive);
                self.notice = None;
                let name = self.drive(&drive).map_or("The drive", |d| &d.name);
                let success = match action {
                    Action::PowerOff { .. } => {
                        Some(format!("{name} is powered off. You can unplug it now."))
                    }
                    Action::Eject => Some(format!("{name} was ejected. You can take it out now.")),
                    Action::Erase { filesystem, .. } => Some(format!(
                        "{name} was erased. It now has one empty {} partition.",
                        filesystem.name()
                    )),
                    _ => None,
                };
                let command = Command {
                    drive: drive.clone(),
                    action,
                };
                let erasing = matches!(command.action, Action::Erase { .. });
                if self.worker.commands.send(command).is_ok() {
                    if erasing {
                        self.erasing.insert(drive.clone());
                    }
                    self.working.insert(drive, success);
                }
            }
            Request::PowerOff => {
                let Some(target) = self.drive(&drive) else {
                    return;
                };
                let all = self.drives.as_deref().unwrap_or_default();
                let siblings: Vec<&Drive> = target.siblings(all).collect();
                let action = Action::PowerOff {
                    also: siblings.iter().map(|d| d.id.clone()).collect(),
                };
                let text = if !siblings.is_empty() {
                    let names: Vec<String> = siblings
                        .iter()
                        .map(|d| format!("{} ({}, {})", d.name, format_size(d.size), d.device))
                        .collect();
                    format!(
                        "{} shares its USB device with:\n\n{}\n\nAll of them will be unmounted and lose power.",
                        target.name,
                        names.join("\n")
                    )
                } else if target.group == Group::Internal {
                    format!(
                        "{} is an internal drive. After powering it off, you may have to restart the computer to use it again.",
                        target.name
                    )
                } else {
                    return self.handle(drive, Request::Run(action));
                };
                self.question = Some(Question {
                    drive,
                    text,
                    action,
                });
            }
            Request::Erase => {
                let Some(target) = self.drive(&drive) else {
                    return;
                };
                let filesystem = FileSystem::ALL
                    .into_iter()
                    .find(|f| !self.missing_tools.contains_key(f))
                    .unwrap_or(FileSystem::ExFat);
                self.worker.look_for_tools();
                self.erase = Some(EraseForm {
                    target: target.target(),
                    filesystem,
                    label: String::new(),
                    agreed: false,
                });
            }
            Request::Restore => {
                let Some(target) = self.drive(&drive) else {
                    return;
                };
                self.restore = Some(RestoreForm {
                    target: target.target(),
                    image: None,
                    picker: None,
                    agreed: false,
                });
            }
            Request::CancelWriting => {
                if let Some(writing) = self.writing.get(&drive) {
                    writing.cancel.cancel();
                }
            }
            Request::Open(folder) => {
                if let Err(error) = open_folder(&folder) {
                    self.problems
                        .insert(drive, format!("Can't open {folder}: {error}"));
                }
            }
            Request::DismissProblem => {
                self.problems.remove(&drive);
            }
        }
    }
}

impl App {
    fn drive(&self, id: &str) -> Option<&Drive> {
        self.drives.as_ref()?.iter().find(|d| d.id == id)
    }

    fn ask(&mut self, ui: &egui::Ui) {
        let Some(question) = &self.question else {
            return;
        };
        let mut agreed = false;
        let dialog = dialog("question", ui).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.heading("Power off?");
            ui.add_space(8.0);
            ui.label(&question.text);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                agreed = ui.button("Power off").clicked();
                agreed || ui.button("Cancel").clicked()
            })
            .inner
        });
        if (dialog.inner || dialog.should_close())
            && let Some(question) = self.question.take()
            && agreed
        {
            self.handle(question.drive, Request::Run(question.action));
        }
    }
}

impl App {
    fn ask_restore(&mut self, ui: &egui::Ui, frame: &eframe::Frame) {
        let Some(mut form) = self.restore.take() else {
            return;
        };
        let Some(drive) = self.drive(&form.target.id) else {
            return;
        };
        if let Some(picker) = &form.picker {
            match picker.try_recv() {
                Ok(image) => {
                    form.image = Some(image);
                    form.agreed = false;
                    form.picker = None;
                }
                Err(TryRecvError::Disconnected) => form.picker = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let dialog = dialog("restore", ui).show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            restore_form(ui, frame, drive, &mut form)
        });
        let closing = dialog.should_close();
        match (dialog.inner, form.image) {
            (Some(true), Some(Ok(image))) => {
                let cancel = Cancel::default();
                let drive = form.target.id.clone();
                let action = Action::Restore {
                    target: form.target,
                    image: image.path.clone(),
                    cancel: cancel.clone(),
                };
                let writing = Writing {
                    image: image.name(),
                    cancel,
                    progress: None,
                    since: Instant::now(),
                };
                self.writing.insert(drive.clone(), writing);
                self.handle(drive, Request::Run(action));
            }
            (None, image) if !closing => {
                self.restore = Some(RestoreForm { image, ..form });
            }
            _ => {}
        }
    }

    /// Closing the window would stop the writing or erasing halfway.
    fn guard_close(&mut self, ctx: &egui::Context) {
        let idle = self.writing.is_empty() && self.erasing.is_empty();
        if idle || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        // The message below must be visible.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        for drive in self.writing.keys() {
            let text = "An image is still being written. Wait for it, or cancel it before closing the window.";
            self.problems.insert(drive.clone(), text.to_owned());
        }
        for drive in &self.erasing {
            let text = "This drive is still being erased. Wait for it before closing the window.";
            self.problems.insert(drive.clone(), text.to_owned());
        }
    }

    fn ask_erase(&mut self, ui: &egui::Ui) {
        let Some(mut form) = self.erase.take() else {
            return;
        };
        let Some(drive) = self.drive(&form.target.id) else {
            return;
        };
        let dialog = dialog("erase", ui).show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            erase_form(ui, drive, &mut form, &self.missing_tools)
        });
        match dialog.inner {
            Some(true) => {
                let drive = form.target.id.clone();
                let action = Action::Erase {
                    target: form.target,
                    filesystem: form.filesystem,
                    label: form.label,
                };
                self.handle(drive, Request::Run(action));
            }
            Some(false) => {}
            None if dialog.should_close() => {}
            None => self.erase = Some(form),
        }
    }
}

fn dialog(name: &str, ui: &egui::Ui) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(name)).frame(Frame::popup(ui.style()).inner_margin(18))
}

/// A framed message. Returns true when it is dismissed.
fn message(ui: &mut egui::Ui, good: bool, text: &str) -> bool {
    let colors = colors(ui);
    let color = if good { colors.green } else { colors.red };
    let dismissed = Frame::group(ui.style())
        .fill(colors.side)
        .inner_margin(10)
        .stroke(egui::Stroke::new(1.0, color))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(text);
            ui.button("Dismiss").clicked()
        })
        .inner;
    ui.add_space(8.0);
    dismissed
}

fn bar(name: &str, ui: &egui::Ui) -> egui::Panel {
    egui::Panel::top(name.to_owned()).exact_size(BAR).frame(
        Frame::new()
            .fill(colors(ui).bar)
            .inner_margin(Margin::symmetric(10, 0)),
    )
}

impl eframe::App for App {
    /// Runs before every `ui`, and alone while the window is minimised or
    /// covered. Closing it must not stop the writing or erasing then either.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);
        self.receive();
        self.guard_close(ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, THEME, &self.theme);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let Some(drives) = &self.drives else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| match &self.error {
                    Some(error) => ui.label(format!(
                        "Can't read drives from the disk service (UDisks2).\n{error}\n\nTrying again…"
                    )),
                    None => ui.label("Looking for drives…"),
                });
            });
            return;
        };

        egui::Panel::left("drives")
            .default_size(220.0)
            .size_range(160.0..=300.0)
            .resizable(true)
            .frame(Frame::new().fill(colors(ui).side))
            .show(ui, |ui| {
                bar("app", ui).show(ui, |ui| {
                    ui.centered_and_justified(|ui| ui.label(bold("Disker").size(14.0)));
                });
                egui::Panel::bottom("version")
                    .frame(Frame::new().inner_margin(8))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.small(env!("CARGO_PKG_VERSION"));
                            let right = egui::Layout::right_to_left(egui::Align::Center);
                            ui.with_layout(right, |ui| theme_menu(ui, &mut self.theme));
                        });
                    });
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| page::drive_list(ui, drives, &mut self.selected));
            });

        let mut request = None;
        let mut dismiss_notice = false;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.painter()
                .rect_filled(ui.max_rect(), 0.0, colors(ui).page);
            let drive = drives
                .iter()
                .find(|d| Some(&d.id) == self.selected.as_ref());
            let working = drive.is_some_and(|d| d.busy || self.working.contains_key(&d.id));
            bar("drive", ui).show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                if let Some(drive) = drive {
                    request = page::title_bar(ui, drive, working);
                }
            });
            let margin = Frame::new().inner_margin(Margin::symmetric(16, 14));
            egui::ScrollArea::vertical()
                .id_salt(&self.selected)
                .auto_shrink(false)
                .show(ui, |ui| {
                    margin.show(ui, |ui| {
                        if let Some(notice) = &self.notice {
                            dismiss_notice = message(ui, notice.good, &notice.text);
                        }
                        let Some(drive) = drive else {
                            ui.label("No drives found");
                            return;
                        };
                        if let Some(problem) = self.problems.get(&drive.id)
                            && message(ui, false, problem)
                        {
                            request = Some(Request::DismissProblem);
                        }
                        let writing = self.writing.get(&drive.id);
                        let volume = &mut self.volume;
                        let clicked = page::details(ui, drive, working, writing, volume);
                        request = clicked.or(request.take());
                    });
                });
        });
        if let Some(request) = request
            && let Some(drive) = self.selected.clone()
        {
            self.handle(drive, request);
        }
        if dismiss_notice {
            self.notice = None;
        }
        self.ask(ui);
        self.ask_erase(ui);
        self.ask_restore(ui, frame);
    }
}

fn theme_menu(ui: &mut egui::Ui, theme: &mut ThemePreference) {
    ui.spacing_mut().button_padding = egui::vec2(8.0, 4.0);
    ui.menu_button(egui::RichText::new("Theme").small(), |ui| {
        for (choice, name) in [
            (ThemePreference::System, "Auto"),
            (ThemePreference::Light, "Light"),
            (ThemePreference::Dark, "Dark"),
        ] {
            ui.selectable_value(theme, choice, name);
        }
    });
}

fn open_folder(folder: &str) -> std::io::Result<()> {
    let mut child = Process::new("xdg-open")
        .arg(folder)
        // Programs started inside the folder would keep the drive busy.
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests;
