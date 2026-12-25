//! Colours, fonts, symbols and buttons.

use std::sync::{Arc, OnceLock};

use eframe::egui::epaint::text::{FallbackRequest, FontProvider};
use eframe::egui::{
    self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect,
    RichText, Shape, Stroke, Theme, Vec2, pos2, vec2,
};

/// Height of the title bar, and of the toolbar below the partitions.
pub const BAR: f32 = 48.0;
const BUTTON: f32 = 34.0;
const SYMBOL: f32 = 16.0;

pub struct Colors {
    pub page: Color32,
    pub side: Color32,
    pub bar: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    button: Color32,
    hover: Color32,
    /// Checkboxes and the like, which have no symbol to be found by.
    mark: Color32,
    /// The selected drive or partition, and the used part of it.
    pub chosen: Color32,
    pub chosen_used: Color32,
    /// The used part of the other partitions.
    pub used: Color32,
    pub red: Color32,
    pub green: Color32,
    pub amber: Color32,
}

const fn rgb(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

static DARK: Colors = Colors {
    page: rgb(0x353535),
    side: rgb(0x2d2d2d),
    bar: rgb(0x2a2a2a),
    line: rgb(0x1c1c1c),
    text: rgb(0xeeeeee),
    dim: rgb(0xa3a3a3),
    button: rgb(0x3e3e3e),
    hover: rgb(0x4a4a4a),
    mark: rgb(0x5e5e5e),
    chosen: rgb(0x15539e),
    chosen_used: rgb(0x0d3d78),
    used: rgb(0x47566a),
    red: rgb(0xff8a80),
    green: rgb(0x6fcf86),
    amber: rgb(0xeab04c),
};

static LIGHT: Colors = Colors {
    page: rgb(0xfafafa),
    side: rgb(0xebebeb),
    bar: rgb(0xe4e4e4),
    line: rgb(0xc6c6c6),
    text: rgb(0x2a2a2a),
    dim: rgb(0x666666),
    button: rgb(0xffffff),
    hover: rgb(0xf1f1f1),
    mark: rgb(0xd2d2d2),
    chosen: rgb(0x2a72cc),
    chosen_used: rgb(0x1c569f),
    used: rgb(0xc3d8f2),
    red: rgb(0xb3261e),
    green: rgb(0x26793c),
    amber: rgb(0x8a570a),
};

pub fn colors(ui: &egui::Ui) -> &'static Colors {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// Prepares both themes. Call it before anything is drawn.
pub fn set_up(ctx: &egui::Context) {
    set_fonts(ctx, None);
    ctx.add_font_provider(system_fonts());
    for (theme, colors) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.button_padding = vec2(12.0, 8.0);
            style.spacing.item_spacing = vec2(8.0, 6.0);
            let visuals = &mut style.visuals;
            visuals.panel_fill = colors.page;
            visuals.window_fill = colors.page;
            visuals.window_stroke = Stroke::new(1.0, colors.line);
            visuals.weak_text_color = Some(colors.dim);
            visuals.selection.bg_fill = colors.chosen;
            visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            let widgets = &mut visuals.widgets;
            widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors.line);
            widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors.text);
            for (widget, fill) in [
                (&mut widgets.inactive, colors.button),
                (&mut widgets.hovered, colors.hover),
                (&mut widgets.active, colors.side),
            ] {
                widget.weak_bg_fill = fill;
                widget.bg_fill = colors.mark;
                widget.bg_stroke = Stroke::new(1.0, colors.line);
                widget.fg_stroke = Stroke::new(1.0, colors.text);
                widget.corner_radius = 6.0.into();
                widget.expansion = 0.0;
            }
            // The fills differ too little to show which button is under the mouse.
            widgets.hovered.bg_stroke = Stroke::new(1.0, colors.dim);
            // Shows where the keyboard is.
            widgets.active.bg_stroke = Stroke::new(1.5, colors.chosen);
        });
    }
}

/// Finds characters that our fonts lack, such as Chinese, in the fonts of the system. Listing
/// those is slow and rarely needed, so it starts with the first such character.
fn system_fonts() -> Arc<dyn FontProvider> {
    let fonts = OnceLock::new();
    Arc::new(move |request: &FallbackRequest<'_>| {
        fonts
            .get_or_init(egui_system_font_provider::SystemFontProvider::new)
            .font_for(request)
    })
}

fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Uses these normal and bold fonts, before the built-in ones.
pub fn set_fonts(ctx: &egui::Context, system: Option<[FontData; 2]>) {
    let mut fonts = FontDefinitions::default();
    let builtin = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(bold_family(), builtin);
    if let Some([normal, mut bold]) = system {
        // Many fonts keep all their weights in one file.
        bold.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 700.0)]);
        for (name, font, family) in [
            ("system", normal, FontFamily::Proportional),
            ("system bold", bold, bold_family()),
        ] {
            fonts.font_data.insert(name.to_owned(), Arc::new(font));
            if let Some(family) = fonts.families.get_mut(&family) {
                family.insert(0, name.to_owned());
            }
        }
    }
    ctx.set_fonts(fonts);
}

pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold_family()).strong()
}

/// Paints one line, shortened to fit the width.
pub fn paint_text(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    (size, is_bold): (f32, bool),
    color: Color32,
    width: f32,
) {
    let family = if is_bold {
        bold_family()
    } else {
        FontFamily::Proportional
    };
    let mut job =
        egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::new(size, family), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(at, galley.size());
    painter.galley(rect.min, galley, color);
}

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Stop,
    Eject,
    Power,
    Look,
    Folder,
    Erase,
    Restore,
    Menu,
}

/// A button with a symbol, and with its name if there is `room` for it.
/// Otherwise the name shows when pointing at the button.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    name: &str,
    room: bool,
    color: Color32,
) -> egui::Response {
    let id = egui::IdSalt::new("icon");
    let space = egui::Atom::custom(id, Vec2::splat(SYMBOL));
    let button = if room {
        egui::Button::new((space, RichText::new(name).color(color)))
    } else {
        egui::Button::new(space)
    };
    let button = button.min_size(vec2(40.0, BUTTON)).atom_ui(ui);
    if let Some(rect) = button.rect(id) {
        let color = if ui.is_enabled() {
            color
        } else {
            ui.visuals().disable(color)
        };
        let center = if room {
            rect.center()
        } else {
            button.response.rect.center()
        };
        let rect = Rect::from_center_size(center, Vec2::splat(SYMBOL));
        draw(ui.painter(), icon, rect, color);
    }
    let enabled = ui.is_enabled();
    button
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    button.response
}

/// Draws a symbol, because fonts lack most of them.
pub fn draw(painter: &Painter, icon: Icon, rect: Rect, color: Color32) {
    // The shapes below are designed on a square of 18 by 18.
    let unit = rect.width() / 18.0;
    let at = |x: f32, y: f32| rect.min + unit * vec2(x, y);
    let area = |x1, y1, x2, y2| Rect::from_min_max(at(x1, y1), at(x2, y2));
    let thin = Stroke::new(1.7 * unit, color);
    let thick = Stroke::new(2.0 * unit, color);
    let fill = |points| Shape::convex_polygon(points, color, Stroke::NONE);
    match icon {
        Icon::Play => {
            painter.add(fill(vec![at(4.0, 2.0), at(16.0, 9.0), at(4.0, 16.0)]));
        }
        Icon::Stop => {
            painter.rect_filled(area(3.0, 3.0, 15.0, 15.0), 2.0, color);
        }
        Icon::Eject => {
            painter.add(fill(vec![at(9.0, 2.0), at(16.0, 11.0), at(2.0, 11.0)]));
            painter.rect_filled(area(2.0, 13.5, 16.0, 16.0), 0.5, color);
        }
        Icon::Power => {
            painter.line_segment([at(9.0, 1.0), at(9.0, 8.5)], thick);
            // A circle with a gap at the top.
            let points = (0..=30).map(|step| {
                let angle = (-52.0 + 284.0 * step as f32 / 30.0).to_radians();
                at(9.0 + 7.0 * angle.cos(), 10.0 + 7.0 * angle.sin())
            });
            painter.add(Shape::line(points.collect(), thick));
        }
        Icon::Look => {
            for side in [-5.6, 5.6] {
                let points = (0..=20).map(|step| {
                    let part = step as f32 / 20.0;
                    let height = (std::f32::consts::PI * part).sin();
                    at(1.0 + 16.0 * part, 9.0 + side * height)
                });
                painter.add(Shape::line(points.collect(), thin));
            }
            painter.circle_filled(at(9.0, 9.0), 2.6 * unit, color);
        }
        Icon::Folder => {
            let points = [
                (1.5, 3.5),
                (7.0, 3.5),
                (9.0, 5.8),
                (16.5, 5.8),
                (16.5, 15.0),
                (1.5, 15.0),
            ];
            let points = points.map(|(x, y)| at(x, y)).to_vec();
            painter.add(Shape::closed_line(points, thin));
        }
        Icon::Erase => {
            let lines: [&[(f32, f32)]; 5] = [
                &[(2.0, 4.5), (16.0, 4.5)],
                &[(6.5, 4.5), (6.5, 2.0), (11.5, 2.0), (11.5, 4.5)],
                &[(3.7, 4.5), (4.6, 16.5), (13.4, 16.5), (14.3, 4.5)],
                &[(7.3, 7.5), (7.3, 13.5)],
                &[(10.7, 7.5), (10.7, 13.5)],
            ];
            for line in lines {
                let points = line.iter().map(|&(x, y)| at(x, y)).collect();
                painter.add(Shape::line(points, thin));
            }
        }
        Icon::Menu => {
            for y in [3.0, 9.0, 15.0] {
                painter.circle_filled(at(9.0, y), 2.0 * unit, color);
            }
        }
        Icon::Restore => {
            painter.line_segment([at(9.0, 1.0), at(9.0, 8.0)], thick);
            painter.add(fill(vec![at(4.8, 6.5), at(13.2, 6.5), at(9.0, 11.5)]));
            let tray = [(2.0, 10.0), (2.0, 16.0), (16.0, 16.0), (16.0, 10.0)];
            let tray = tray.map(|(x, y)| at(x, y)).to_vec();
            painter.add(Shape::line(tray, thick));
        }
    }
}

/// A small picture of a drive, 23 by 29.
pub fn draw_drive(painter: &Painter, at: Pos2, external: bool) {
    let (case, mark) = (rgb(0x9a9a9a), rgb(0x3a3a3a));
    let rect = Rect::from_min_size(at, vec2(23.0, 29.0));
    painter.rect_filled(rect, 3.0, case);
    let center = pos2(rect.center().x, rect.center().y - 3.0);
    if external {
        let symbol = Rect::from_center_size(center, Vec2::splat(12.0));
        draw(painter, Icon::Eject, symbol, mark);
    } else {
        painter.circle_filled(center, 7.5, mark);
        painter.circle_filled(center, 2.6, case);
    }
}
