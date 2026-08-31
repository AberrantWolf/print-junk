//! Lay out a text document (Plaintext / Markdown / HTML) into a typeset PDF.
//!
//! Built on the [Typst](https://typst.app) typesetting engine: input is parsed
//! and emitted as Typst markup ([`markup`]), wrapped in a configurable template
//! ([`template`]) derived from a [`TypesetConfig`], then compiled to PDF bytes.
//!
//! Desktop-only — Typst is a large, native-oriented dependency, so this crate is
//! excluded from the WASM build (gated by the GUI's `typesetting` feature).

mod asset;
mod config;
mod document;
mod html;
mod markup;
mod math;
mod outline;
mod publication;
mod template;
mod typst_table;

pub use config::{
    BreakPosition, Color, FontChoice, HAlign, HeadingStyle, InputFormat, PageBreakRule, PageStart,
    TableBorder, TableStyle, TypesetConfig, TypesetInput,
};
pub use document::{ConversionOptions, ImportStats, PreparedDocument};
pub use math::{
    MathAsset, MathPipeline, MathProfile, MathRender, MathSource, Tex2TypstRs, TexMathEngine, Tier,
};
pub use outline::{FRONT_MATTER_ID, OutlineEntry, SectionOverride, assemble_body};
pub use pj_document::{AssetResolver, CapturingResolver, MapResolver, NoAssets};
pub use pj_document::{
    Diagnostic, FixedLayoutClass, Publication, PublicationEditPlan, Severity, StructureId,
    StyleMode,
};
pub use publication::{
    TypesetOutput, TypesetRequest, typeset_publication, typeset_publication_focus,
};

use lopdf::dictionary;
use typst::layout::PagedDocument;
use typst_as_lib::typst_kit_options::TypstKitFontOptions;
use typst_as_lib::{TypstEngine, TypstTemplateMainFile};

/// Errors produced while typesetting.
#[derive(Debug, thiserror::Error)]
pub enum TypesetError {
    #[error("Typst compilation failed: {0}")]
    Compile(String),
    #[error("PDF export failed: {0}")]
    Pdf(String),
    #[error("generated PDF page geometry is invalid: {0}")]
    Geometry(#[from] pdf_geometry::GeometryError),
    #[error("publication cannot be rendered safely: {0}")]
    Unsupported(String),
    #[error("publisher layout failed: {0}")]
    Publisher(String),
}

/// Preferred body fonts, in order, used when no font is chosen. The first one
/// installed on the system wins; if none are present, Typst's own default is used.
const DEFAULT_SERIF_PREFERENCES: &[&str] = &[
    "Libertinus Serif",
    "EB Garamond",
    "Georgia",
    "Times New Roman",
    "Liberation Serif",
    "Source Serif 4",
    "Noto Serif",
    "DejaVu Serif",
];

/// Typeset `input` into PDF bytes according to `config`.
pub fn typeset(input: &TypesetInput, config: &TypesetConfig) -> Result<Vec<u8>, TypesetError> {
    let options = ConversionOptions::from_config(config);
    let doc = prepare(input, &NoAssets, &options);
    compile_prepared(&doc, config)
}

/// Convert any supported source format into Typst body markup and required
/// assets. This is the config-independent preparation phase reused by direct,
/// imported, CLI, and restored documents.
pub fn prepare(
    input: &TypesetInput,
    resolver: &dyn AssetResolver,
    options: &ConversionOptions,
) -> PreparedDocument {
    let doc = match input.format {
        InputFormat::Markdown => markup::import_markdown(&input.text, resolver, options),
        InputFormat::Plaintext => markup::prepare_plaintext(&input.text, &options.page_breaks),
        InputFormat::Html => {
            let html = markup::pagebreak_html(&input.text, &options.page_breaks);
            html::import(&html, resolver)
        }
        InputFormat::Epub => markup::prepare_plaintext(
            "EPUB input must be imported through pj-epub before typesetting.",
            &options.page_breaks,
        ),
    };
    let s = doc.stats;
    log::info!(
        "prepared {:?}: math {} native / {} image / {} raw, images {} ok / {} failed, {} footnotes, {} citations",
        input.format,
        s.math_native,
        s.math_image,
        s.math_raw,
        s.images_ok,
        s.images_failed,
        s.footnotes,
        s.citations
    );
    doc
}

/// Compile an already-prepared document to PDF bytes under `config`. The
/// cheap, repeatable half of an import: no DOM walk, no network — only the
/// template (page size, margins, fonts) varies.
pub fn compile_prepared(
    doc: &PreparedDocument,
    config: &TypesetConfig,
) -> Result<Vec<u8>, TypesetError> {
    compile_body(&doc.body, &doc.assets, config)
}

/// Compile pre-converted Typst `body` markup plus its named `assets` to PDF under
/// `config`. The primitive behind [`compile_prepared`]; taking slices lets the GUI
/// recompile a cached (e.g. `Arc`-shared) import without cloning its asset bytes.
pub fn compile_body(
    body: &str,
    assets: &[(String, Vec<u8>)],
    config: &TypesetConfig,
) -> Result<Vec<u8>, TypesetError> {
    let effective = effective_config(config);
    let source = template::build_source(&effective, body);
    let engine = build_engine(source, TypstKitFontOptions::default(), assets);
    engine_to_pdf(&engine)
}

/// Resolve a sensible default serif when no body font is chosen, so output isn't
/// a monospace fallback. Headings left empty inherit the body font.
fn effective_config(config: &TypesetConfig) -> TypesetConfig {
    let mut effective = config.clone();
    if effective.body_font.family.trim().is_empty() {
        let families = available_font_families();
        if let Some(serif) = DEFAULT_SERIF_PREFERENCES
            .iter()
            .find(|pref| families.iter().any(|f| f.eq_ignore_ascii_case(pref)))
        {
            effective.body_font.family = (*serif).to_string();
        }
    }
    effective
}

/// Build a Typst engine for `source` with the given font search options and any
/// in-memory `assets` (math SVGs, fetched images) registered as files. Shared by
/// full PDF compilation (system + embedded fonts) and math-fragment validation
/// (embedded only, for speed), so both go through one builder.
pub(crate) fn build_engine(
    source: String,
    fonts: TypstKitFontOptions,
    assets: &[(String, Vec<u8>)],
) -> TypstEngine<TypstTemplateMainFile> {
    TypstEngine::builder()
        .main_file(source)
        .search_fonts_with(fonts)
        .with_static_file_resolver(assets.iter().map(|(n, b)| (n.as_str(), b.as_slice())))
        .build()
}

/// Compile a built engine to PDF bytes.
fn engine_to_pdf(engine: &TypstEngine<TypstTemplateMainFile>) -> Result<Vec<u8>, TypesetError> {
    let compiled = engine.compile::<PagedDocument>();
    for warning in &compiled.warnings {
        log::debug!("typst warning: {}", warning.message);
    }
    let document = compiled
        .output
        .map_err(|e| TypesetError::Compile(e.to_string()))?;

    let bytes = typst_pdf::pdf(&document, &typst_pdf::PdfOptions::default()).map_err(|diags| {
        let msg = diags
            .iter()
            .map(|d| d.message.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        TypesetError::Pdf(msg)
    })?;
    finalize_pdf(&bytes)
}

pub(crate) fn finalize_pdf(bytes: &[u8]) -> Result<Vec<u8>, TypesetError> {
    let mut pdf = lopdf::Document::load_mem(bytes).map_err(|e| TypesetError::Pdf(e.to_string()))?;
    if let Some(issue) = pdf_geometry::pathological_text_maps(&pdf)?
        .into_iter()
        .next()
    {
        return Err(TypesetError::Pdf(format!(
            "the renderer produced a malformed text map: one glyph expands to {} bytes of Unicode text",
            issue.maximum_mapping_bytes
        )));
    }
    clear_pagination_only_pages(&mut pdf)?;
    pdf_geometry::make_media_box_explicit_finish(&mut pdf)?;
    let mut output = Vec::new();
    pdf.save_to(&mut output)
        .map_err(|e| TypesetError::Pdf(e.to_string()))?;
    Ok(output)
}

/// Add folios after layout so Publisher output does not depend on a browser
/// backend's generated-content font machinery. The standard PDF font keeps the
/// result deterministic and avoids malformed `ToUnicode` maps from page counters.
pub(crate) fn add_page_numbers(
    bytes: &[u8],
    config: &TypesetConfig,
) -> Result<Vec<u8>, TypesetError> {
    if !config.page_numbers {
        return Ok(bytes.to_vec());
    }

    let mut pdf =
        lopdf::Document::load_mem(bytes).map_err(|error| TypesetError::Pdf(error.to_string()))?;
    let font_id = pdf.add_object(lopdf::dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let geometries = pdf_geometry::analyze_document(&pdf)?;
    let footer_offset = (config.margin_bottom_mm * 72.0 / 25.4 * 0.45).max(6.0);
    let pages: Vec<_> = pdf.get_pages().into_iter().collect();
    for ((physical_page, page_id), geometry) in pages.into_iter().zip(geometries) {
        let existing = pdf
            .get_page_content(page_id)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        if existing.is_empty() {
            continue;
        }
        install_page_number_font(&mut pdf, page_id, font_id)?;
        let label = physical_page.to_string();
        let approximate_width = label.len() as f64 * 5.004;
        let x = geometry.media_box.min.x.points() + geometry.media_box.width().points() / 2.0
            - approximate_width / 2.0;
        let footer_y = geometry.media_box.min.y.points() + f64::from(footer_offset);
        let content = lopdf::content::Content {
            operations: vec![
                lopdf::content::Operation::new("q", vec![]),
                lopdf::content::Operation::new("BT", vec![]),
                lopdf::content::Operation::new(
                    "Tf",
                    vec![lopdf::Object::Name(b"PJPageNumber".to_vec()), 9.0.into()],
                ),
                lopdf::content::Operation::new("rg", vec![0.0.into(), 0.0.into(), 0.0.into()]),
                lopdf::content::Operation::new("Td", vec![x.into(), footer_y.into()]),
                lopdf::content::Operation::new("Tj", vec![lopdf::Object::string_literal(label)]),
                lopdf::content::Operation::new("ET", vec![]),
                lopdf::content::Operation::new("Q", vec![]),
            ],
        }
        .encode()
        .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        pdf.add_page_contents(page_id, content)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
    }
    let mut output = Vec::new();
    pdf.save_to(&mut output)
        .map_err(|error| TypesetError::Pdf(error.to_string()))?;
    Ok(output)
}

fn install_page_number_font(
    pdf: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
    font_id: lopdf::ObjectId,
) -> Result<(), TypesetError> {
    let direct_resource = pdf
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Resources").ok())
        .and_then(|resources| match resources {
            lopdf::Object::Reference(id) => Some((false, Some(*id))),
            lopdf::Object::Dictionary(_) => Some((true, None)),
            _ => None,
        });
    let inherited_resource = if direct_resource.is_none() {
        pdf.get_page_resources(page_id)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?
            .1
            .first()
            .copied()
    } else {
        None
    };

    let font_dictionary = if direct_resource.is_some_and(|(inline, _)| inline) {
        let resources = pdf
            .get_object_mut(page_id)
            .and_then(lopdf::Object::as_dict_mut)
            .and_then(|page| page.get_mut(b"Resources"))
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        insert_font_resource(resources, font_id)
    } else if let Some(resource_id) = direct_resource
        .and_then(|(_, id)| id)
        .or(inherited_resource)
    {
        let resources = pdf
            .get_object_mut(resource_id)
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        insert_font_resource(resources, font_id)
    } else {
        let resources = lopdf::dictionary! {
            "Font" => lopdf::dictionary! {
                "PJPageNumber" => lopdf::Object::Reference(font_id),
            },
        };
        pdf.get_object_mut(page_id)
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?
            .set("Resources", resources);
        None
    };

    if let Some(font_dictionary) = font_dictionary {
        pdf.get_object_mut(font_dictionary)
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?
            .set("PJPageNumber", lopdf::Object::Reference(font_id));
    }
    Ok(())
}

fn insert_font_resource(
    resources: &mut lopdf::Dictionary,
    font_id: lopdf::ObjectId,
) -> Option<lopdf::ObjectId> {
    match resources.get_mut(b"Font") {
        Ok(lopdf::Object::Dictionary(fonts)) => {
            fonts.set("PJPageNumber", lopdf::Object::Reference(font_id));
            None
        }
        Ok(lopdf::Object::Reference(id)) => Some(*id),
        _ => {
            resources.set(
                "Font",
                lopdf::dictionary! {
                    "PJPageNumber" => lopdf::Object::Reference(font_id),
                },
            );
            None
        }
    }
}

/// Typst emits a tagged pagination artifact on a parity-created otherwise-empty
/// page. Strip content only when every operation belongs to pagination marked
/// content, leaving ordinary pages and deliberately drawn blanks untouched.
fn clear_pagination_only_pages(pdf: &mut lopdf::Document) -> Result<(), TypesetError> {
    let pages: Vec<_> = pdf.get_pages().into_values().collect();
    for page_id in pages {
        let bytes = pdf
            .get_page_content(page_id)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        if bytes.is_empty() {
            continue;
        }
        let Ok(content) = lopdf::content::Content::decode(&bytes) else {
            continue;
        };
        let mut depth = 0_usize;
        let mut saw_pagination = false;
        let mut only_pagination = true;
        for operation in &content.operations {
            match operation.operator.as_str() {
                "BDC" if depth == 0 && is_pagination_artifact(&operation.operands) => {
                    depth = 1;
                    saw_pagination = true;
                }
                "BDC" | "BMC" if depth > 0 => depth += 1,
                "EMC" if depth > 0 => depth -= 1,
                _ if depth > 0 => {}
                _ => {
                    only_pagination = false;
                    break;
                }
            }
        }
        if saw_pagination && only_pagination && depth == 0 {
            pdf.get_object_mut(page_id)
                .and_then(lopdf::Object::as_dict_mut)
                .map_err(|error| TypesetError::Pdf(error.to_string()))?
                .set("Contents", lopdf::Object::Array(Vec::new()));
        }
    }
    Ok(())
}

fn is_pagination_artifact(operands: &[lopdf::Object]) -> bool {
    let [
        lopdf::Object::Name(tag),
        lopdf::Object::Dictionary(properties),
    ] = operands
    else {
        return false;
    };
    tag == b"Artifact"
        && properties
            .get(b"Type")
            .and_then(lopdf::Object::as_name)
            .is_ok_and(|kind| kind == b"Pagination")
}

/// Sorted, de-duplicated list of installed system font family names, for a font
/// picker. Falls back to an empty list if the system font set can't be read.
pub fn available_font_families() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut names: Vec<String> = db
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _lang)| name.clone()))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(text: &str) -> TypesetInput {
        TypesetInput {
            text: text.to_string(),
            format: InputFormat::Markdown,
        }
    }

    #[test]
    fn markdown_typesets_to_pdf() {
        let input = md("# Title\n\nA paragraph with *bold* and _italic_ text.\n");
        let pdf = typeset(&input, &TypesetConfig::default()).expect("typeset");
        assert!(pdf.starts_with(b"%PDF"), "output should be a PDF");
        assert!(pdf.len() > 500, "PDF unexpectedly tiny");
    }

    #[test]
    fn generated_pages_have_explicit_production_boxes() {
        let bytes = typeset(&md("Production boxes"), &TypesetConfig::default()).unwrap();
        let document = lopdf::Document::load_mem(&bytes).unwrap();
        let geometry = pdf_geometry::analyze_document(&document).unwrap();
        assert!(geometry.iter().all(|page| page.trim_box.origin
            == pdf_geometry::BoxOrigin::Explicit
            && page.bleed_box.origin == pdf_geometry::BoxOrigin::Explicit));
    }

    #[test]
    fn rejects_renderer_output_with_explosive_text_mappings() {
        let mut document = lopdf::Document::with_version("1.7");
        let oversized = "0041".repeat(pdf_geometry::MAX_REASONABLE_TOUNICODE_MAPPING_BYTES / 2 + 1);
        let cmap = format!("1 beginbfchar\n<0001> <{oversized}>\nendbfchar\n");
        let cmap_id = document.add_object(lopdf::Stream::new(
            lopdf::Dictionary::new(),
            cmap.into_bytes(),
        ));
        document.add_object(lopdf::dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "ToUnicode" => cmap_id,
        });
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        let error = finalize_pdf(&bytes).unwrap_err().to_string();
        assert!(error.contains("malformed text map"), "{error}");
    }

    #[test]
    fn direct_markdown_svg_math_fallback_typesets_to_pdf() {
        let input = md(r"A fallback: $\operatornamewithlimits{argmax}_{x} f(x)$.");
        let pdf = typeset(&input, &TypesetConfig::default()).expect("typeset fallback asset");
        assert!(pdf.starts_with(b"%PDF"));
    }

    #[test]
    fn page_break_rule_adds_pages() {
        let cfg = TypesetConfig::default(); // default rules include "-----" => Replace
        let one = typeset(&md("Page one."), &cfg).expect("one");
        let two = typeset(&md("Page one.\n\n-----\n\nPage two."), &cfg).expect("two");
        // Forcing a page break should produce a larger document.
        assert!(two.len() > one.len(), "page break should grow the PDF");
    }

    #[test]
    fn body_font_size_is_applied() {
        // The same text at a much larger body size must reflow to more pages,
        // proving the size actually reaches the Typst output.
        let text = "word ".repeat(400);
        let input = md(&text);

        let small = TypesetConfig {
            body_font: FontChoice::new("", 8.0),
            ..TypesetConfig::default()
        };
        let large = TypesetConfig {
            body_font: FontChoice::new("", 30.0),
            ..TypesetConfig::default()
        };

        let small_pdf = typeset(&input, &small).expect("small");
        let large_pdf = typeset(&input, &large).expect("large");
        assert!(
            large_pdf.len() > small_pdf.len(),
            "larger body size should produce a larger (more pages) PDF"
        );
    }

    #[test]
    fn plaintext_escapes_specials() {
        let input = TypesetInput {
            text: "Costs $5 #1 *not bold* _not italic_".to_string(),
            format: InputFormat::Plaintext,
        };
        let pdf = typeset(&input, &TypesetConfig::default()).expect("typeset");
        assert!(pdf.starts_with(b"%PDF"));
    }

    #[test]
    fn post_layout_folios_use_a_pdf_font_resource() {
        let without_folios = TypesetConfig {
            page_numbers: false,
            ..TypesetConfig::default()
        };
        let pdf = compile_body("A publisher page.", &[], &without_folios).unwrap();
        let with_folios = TypesetConfig {
            page_numbers: true,
            ..without_folios
        };
        let numbered = add_page_numbers(&pdf, &with_folios).unwrap();
        let document = lopdf::Document::load_mem(&numbered).unwrap();
        let page_id = document.get_pages()[&1];
        let content = lopdf::content::Content::decode(
            &document.get_page_content(page_id).expect("page content"),
        )
        .expect("decodable content");
        assert!(content.operations.iter().any(|operation| {
            operation.operator == "Tf"
                && operation.operands.first()
                    == Some(&lopdf::Object::Name(b"PJPageNumber".to_vec()))
        }));
        assert!(content.operations.iter().any(|operation| {
            operation.operator == "Tj"
                && operation
                    .operands
                    .first()
                    .is_some_and(|operand| operand.as_str().is_ok_and(|text| text == b"1"))
        }));
    }

    #[test]
    fn post_layout_folios_skip_parity_blanks() {
        let without_folios = TypesetConfig {
            page_numbers: false,
            ..TypesetConfig::default()
        };
        let pdf = compile_body(
            "First page.\n#pagebreak(to: \"odd\")\n= Recto chapter\n",
            &[],
            &without_folios,
        )
        .unwrap();
        let with_folios = TypesetConfig {
            page_numbers: true,
            ..without_folios
        };
        let numbered = add_page_numbers(&pdf, &with_folios).unwrap();
        let document = lopdf::Document::load_mem(&numbered).unwrap();
        let pages = document.get_pages();
        assert_eq!(pages.len(), 3);
        assert!(document.get_page_content(pages[&2]).unwrap().is_empty());
        assert!(!document.get_page_content(pages[&1]).unwrap().is_empty());
        assert!(!document.get_page_content(pages[&3]).unwrap().is_empty());
    }

    #[test]
    fn parity_inserted_page_has_no_folio_or_body_content() {
        let config = TypesetConfig {
            page_numbers: true,
            ..TypesetConfig::default()
        };
        let pdf = compile_body(
            "First page.\n#pagebreak(to: \"odd\")\n= Recto chapter\n",
            &[],
            &config,
        )
        .unwrap();
        let document = lopdf::Document::load_mem(&pdf).unwrap();
        let pages = document.get_pages();
        assert_eq!(pages.len(), 3);
        let blank_content = document.get_page_content(pages[&2]).unwrap();
        assert!(
            blank_content.iter().all(u8::is_ascii_whitespace),
            "the inserted verso must have no drawing or text operators: {}",
            String::from_utf8_lossy(&blank_content)
        );
    }
}
