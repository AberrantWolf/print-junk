//! Embedded Pressroom UI typography and platform icon loader.

use eframe::egui;

/// Register Noto Sans, IBM Plex Mono, IBM Plex Serif `SemiBold`, Noto Symbols 2,
/// and Noto Sans JP fallback on `ctx`.
pub fn setup_fonts(ctx: &egui::Context) {
    use egui::FontData;
    use egui::FontFamily::{Monospace, Name, Proportional};
    use egui::epaint::text::FontPriority::{Highest, Lowest};
    use egui::epaint::text::{FontInsert, InsertFontFamily};

    let fam = |family, priority| InsertFontFamily { family, priority };

    ctx.add_font(FontInsert::new(
        "noto_sans",
        FontData::from_static(include_bytes!("../fonts/NotoSans-Regular.ttf")),
        vec![
            fam(Proportional, Highest),
            fam(Name("display".into()), Lowest),
        ],
    ));

    ctx.add_font(FontInsert::new(
        "noto_symbols",
        FontData::from_static(include_bytes!("../fonts/NotoSansSymbols2-Regular.ttf")),
        vec![fam(Proportional, Lowest)],
    ));

    ctx.add_font(FontInsert::new(
        "plex_mono",
        FontData::from_static(include_bytes!("../fonts/IBMPlexMono-Regular.ttf")),
        vec![fam(Monospace, Highest)],
    ));

    ctx.add_font(FontInsert::new(
        "plex_serif",
        FontData::from_static(include_bytes!("../fonts/IBMPlexSerif-SemiBold.ttf")),
        vec![fam(Name("display".into()), Highest)],
    ));

    // Shared CJK UI fallback (covers Japanese inputs, RTL book titles, and Kanji decks)
    // without adding a crate dependency on pj-flashcards.
    ctx.add_font(FontInsert::new(
        "noto_sans_jp",
        FontData::from_static(include_bytes!(
            "../../pj-flashcards/fonts/NotoSansJP-Bold.ttf"
        )),
        vec![
            fam(Proportional, Lowest),
            fam(Monospace, Lowest),
            fam(Name("display".into()), Lowest),
        ],
    ));
}

pub fn load_app_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    let icon_bytes = include_bytes!("../assets/icon-256-mac.png").as_slice();
    #[cfg(not(target_os = "macos"))]
    let icon_bytes = include_bytes!("../assets/icon-256.png").as_slice();

    let img = image::load_from_memory(icon_bytes)
        .expect("embedded app icon is valid PNG")
        .into_rgba8();
    let (width, height) = img.dimensions();
    egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_fonts_cover_japanese_in_inputs_labels_and_headings() {
        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.fonts_mut(|fonts| {
                for family in [
                    egui::FontFamily::Proportional,
                    egui::FontFamily::Monospace,
                    egui::FontFamily::Name("display".into()),
                ] {
                    let font = egui::FontId::new(14.0, family);
                    assert!(fonts.has_glyphs(&font, "日本語ひらがなカタカナ漢字"));
                }
            });
        })
        .textures_delta
        .clear();
    }
}
