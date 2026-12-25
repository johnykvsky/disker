//! Uses the font of the desktop, which its portal knows.

use std::process::Command;

use crate::app::look;
use eframe::egui::{Context, FontData};
use zbus::{Connection, OwnedVariant, Variant};

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Settings";
const FONT: (&str, &str) = ("org.gnome.desktop.interface", "font-name");

/// Without a portal, the built-in font stays.
pub fn use_desktop_font(ctx: &Context) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Ok(font) = zbus::block_on(font_name())
            && let Some(fonts) = load_fonts(&font)
        {
            look::set_fonts(&ctx, Some(fonts));
            ctx.request_repaint();
        }
    });
}

async fn font_name() -> zbus::Result<String> {
    let reply = Connection::session()
        .await?
        .call_method(Some(SERVICE), PATH, Some(INTERFACE), "ReadOne", &FONT)
        .await?;
    let font: OwnedVariant = reply.body().deserialize()?;
    String::try_from(Variant::from(font))
}

/// Finds the normal and bold files of a font such as "Adwaita Sans 11".
fn load_fonts(font: &str) -> Option<[FontData; 2]> {
    let family = match font.rsplit_once(' ') {
        Some((family, size)) if size.parse::<f32>().is_ok() => family,
        _ => font,
    };
    // These characters have a meaning in the pattern.
    let family = family.replace(['\\', ':', '-', ','], " ");
    Some([load_font(&family)?, load_font(&format!("{family}:bold"))?])
}

fn load_font(pattern: &str) -> Option<FontData> {
    let found = Command::new("fc-match")
        .args(["-f", "%{index} %{file}", "--", pattern])
        .output()
        .ok()?;
    let found = String::from_utf8(found.stdout).ok()?;
    let (index, file) = found.split_once(' ')?;
    let bytes = std::fs::read(file).ok()?;
    // The window library stops the app when it can't read a font.
    let known: [&[u8]; 4] = [&[0, 1, 0, 0], b"OTTO", b"ttcf", b"true"];
    if !known.iter().any(|start| bytes.starts_with(start)) {
        return None;
    }
    let mut font = FontData::from_owned(bytes);
    // The upper half is the number of a named style, not of a font.
    font.index = index.parse::<u32>().ok()? & 0xffff;
    Some(font)
}
