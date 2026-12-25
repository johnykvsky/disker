mod app;
mod font;
mod system_theme;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("disker")
            .with_inner_size([900.0, 560.0])
            .with_min_inner_size([560.0, 320.0]),
        // Added in `look` when it is needed.
        system_font_fallback: false,
        ..Default::default()
    };
    eframe::run_native(
        "Disker",
        options,
        Box::new(|cc| {
            let app = app::App::new(cc);
            font::use_desktop_font(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
