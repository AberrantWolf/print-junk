//! Raw backend baseline: no Print Junk compatibility transforms or validation.
//! Usage: `cargo run -p pj-html --features publisher --example renderer_fixture -- input.html output.pdf`
#[cfg(feature = "publisher")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let input = args.next().ok_or("expected input HTML")?;
    let output = args.next().ok_or("expected output PDF")?;
    let html = std::fs::read_to_string(input)?;
    let mut assets = fulgur::AssetBundle::new();
    // Evaluation-only resource bundle; never walk arbitrary caller paths.
    if let Some(root) = std::env::var_os("PJ_FIXTURE_ASSETS") {
        for entry in std::fs::read_dir(root)? {
            let path = entry?.path();
            if !path.is_file() || path.is_symlink() {
                continue;
            }
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("woff2" | "ttf" | "otf") => assets.add_font_file(&path)?,
                Some("png" | "jpg" | "jpeg" | "gif" | "svg" | "webp") => {
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        assets.add_image_file(name, &path)?;
                    }
                }
                _ => {}
            }
        }
    }
    let engine = fulgur::engine::Engine::builder()
        .assets(assets)
        .page_size(fulgur::PageSize::custom(120.0, 180.0))
        .margin(fulgur::Margin {
            top: 34.015_75,
            right: 34.015_75,
            bottom: 34.015_75,
            left: 34.015_75,
        })
        .bookmarks(true)
        .build();
    std::fs::write(output, engine.render(&html)?)?;
    Ok(())
}

#[cfg(not(feature = "publisher"))]
fn main() {
    eprintln!("renderer_fixture requires --features publisher");
    std::process::exit(2);
}
