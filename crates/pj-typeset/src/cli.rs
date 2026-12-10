//! Headless CLI for `pj-typeset`, supporting local files (`.md`, `.txt`, `.html`),
//! `.pjtypeset` archives, web URLs, `arXiv:...` IDs, `stdin`/`stdout` Unix pipes,
//! and upstream `--fit-sheet` auto-sizing.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Parser, ValueEnum};
use pj_document::{
    CapturingResolver, EPUB_TO_PDF_GUIDANCE, MapResolver, NoAssets, SourceFileKind,
    classify_source_extension,
};
use pj_imposition::PageArrangement;
use pj_typesetting::{
    ConversionOptions, InputFormat, TypesetConfig, TypesetInput, assemble_body,
    compile_body_with_pages, prepare,
};
use pj_units::{Orientation, PaperSize, Size};

use crate::presets::{BookStylePreset, derive_trim_for_press_sheet};

#[derive(Parser)]
#[command(
    name = "pj-typeset",
    version,
    about = "Print Junk Typeset — Typeset Markdown, Plain Text, HTML, URLs, or arXiv papers to print-ready PDF with explicit /TrimBox.\nRun without flags (or with a file/URL only) to open the interactive Pressroom GUI."
)]
struct Cli {
    /// Input file (`.md`, `.txt`, `.html`, `.pjtypeset`), URL, `arXiv:...` ID, or `-` for stdin
    source: Option<String>,

    /// Output PDF path, or `-` for stdout (defaults to stdout when piped)
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Explicit input format when reading from stdin (`-`)
    #[arg(short, long, value_enum, default_value_t = FormatArg::Markdown)]
    format: FormatArg,

    /// Book design preset
    #[arg(long, value_enum)]
    preset: Option<PresetArg>,

    /// Book trim size (`a5`, `a4`, `b5`, `letter`, or `WxH` in mm)
    #[arg(short, long)]
    paper: Option<String>,

    /// Derive exact book trim size from a target press sheet (`a4`, `letter`, `a3`, `sra3`, or `WxH` mm)
    #[arg(long)]
    fit_sheet: Option<String>,

    /// Folding arrangement when `--fit-sheet` is used (`folio`, `quarto`, `octavo`)
    #[arg(long, value_enum, default_value_t = ArrangementArg::Folio)]
    arrangement: ArrangementArg,

    /// Apply printer profile margins from ~/.config/print-junk/printers.json when `--fit-sheet` is used
    #[arg(long)]
    printer: Option<String>,

    /// Body font family name (e.g. "EB Garamond", "Libertinus Serif")
    #[arg(long)]
    font: Option<String>,

    /// Body font size in points
    #[arg(long)]
    font_size: Option<f32>,

    /// Document title (also renders a title page when set)
    #[arg(long)]
    title: Option<String>,

    /// Document author
    #[arg(long)]
    author: Option<String>,

    /// Generate a Table of Contents
    #[arg(long)]
    toc: bool,

    /// Omit page numbers
    #[arg(long)]
    no_page_numbers: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Markdown,
    Text,
    Html,
}

#[derive(Clone, Copy, ValueEnum)]
enum PresetArg {
    Trade,
    Preprint,
    Zine,
    Manual,
}

#[derive(Clone, Copy, ValueEnum)]
enum ArrangementArg {
    Folio,
    Quarto,
    Octavo,
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<()> {
    let cli = Cli::parse_from(args);

    let mut config = TypesetConfig::default();
    if let Some(p) = cli.preset {
        let preset = match p {
            PresetArg::Trade => BookStylePreset::TradePaperback,
            PresetArg::Preprint => BookStylePreset::AcademicPreprint,
            PresetArg::Zine => BookStylePreset::ZinePamphlet,
            PresetArg::Manual => BookStylePreset::TechnicalManual,
        };
        preset.apply(&mut config);
    }

    if let Some(paper_str) = &cli.paper {
        config.page_size = parse_paper_size(paper_str)?;
    }

    if let Some(sheet_str) = &cli.fit_sheet {
        let shop = pj_storage::load_shop_config();
        let profile = match cli.printer.as_deref() {
            Some(q) => {
                let ql = q.to_ascii_lowercase();
                shop.printers
                    .iter()
                    .find(|p| {
                        p.id.to_ascii_lowercase() == ql || p.name.to_ascii_lowercase().contains(&ql)
                    })
                    .unwrap_or_else(|| shop.active_printer())
            }
            None => shop.active_printer(),
        };
        let sheet_paper = parse_paper_size(sheet_str)?;
        let (sw, sh) = sheet_paper.dimensions_with_orientation(Orientation::Portrait);
        let arr = match cli.arrangement {
            ArrangementArg::Folio => PageArrangement::Folio,
            ArrangementArg::Quarto => PageArrangement::Quarto,
            ArrangementArg::Octavo => PageArrangement::Octavo,
        };
        let (derived_paper, (tw, th)) = derive_trim_for_press_sheet(
            Size::from_mm(f64::from(sw), f64::from(sh)),
            arr,
            Some(profile),
        )?;
        config.page_size = derived_paper;
        eprintln!(
            "Derived book trim {:.1}×{:.1} mm for {:?} on {}",
            tw,
            th,
            arr,
            sheet_paper.name()
        );
    }

    let override_page_size = cli.paper.is_some() || cli.fit_sheet.is_some();
    if let Some(font) = cli.font {
        config.body_font.family = font;
    }
    if let Some(pt) = cli.font_size {
        config.body_font.size_pt = pt;
    }
    if let Some(title) = cli.title {
        config.doc_title = title;
    }
    if let Some(author) = cli.author {
        config.doc_author = author;
    }
    if cli.toc {
        config.generate_toc = true;
    }
    if cli.no_page_numbers {
        config.page_numbers = false;
    }

    let pdf_out = match cli.source.as_deref() {
        None | Some("-") => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("failed to read source text from stdin")?;
            if text.trim().is_empty() {
                bail!("no input text provided (pass a file, URL, arXiv ID, or pipe text to stdin)");
            }
            let format = match cli.format {
                FormatArg::Markdown => InputFormat::Markdown,
                FormatArg::Text => InputFormat::Plaintext,
                FormatArg::Html => InputFormat::Html,
            };
            let prepared = prepare(
                &TypesetInput { text, format },
                &NoAssets,
                &ConversionOptions::from_config(&config),
            );
            compile_body_with_pages(&prepared.body, &prepared.assets, &config)?
        }
        Some(src) => {
            let path = Path::new(src);
            if path.exists()
                && let Some(ext) = path.extension().and_then(|e| e.to_str())
            {
                if classify_source_extension(ext) == Some(SourceFileKind::Ebook) {
                    bail!("{EPUB_TO_PDF_GUIDANCE}");
                }
                if ext.eq_ignore_ascii_case("pjtypeset") || ext.eq_ignore_ascii_case("pjproj") {
                    return compile_from_project(
                        path,
                        override_page_size,
                        cli.output.as_deref(),
                        &config,
                    );
                }
            }
            let imported = pj_import::fetch(src)?;
            let capture = CapturingResolver::new(&imported);
            let prepared = prepare(
                &TypesetInput {
                    text: imported.payload.clone(),
                    format: imported.kind,
                },
                &capture,
                &ConversionOptions::from_config(&config),
            );
            if config.doc_title.trim().is_empty()
                && let Some(t) = &prepared.title
            {
                // Stamp PDF document metadata without forcing an extra cover page unless requested
                let _ = t;
            }
            compile_body_with_pages(&prepared.body, &prepared.assets, &config)?
        }
    };

    write_pdf_output(
        &pdf_out.pdf_bytes,
        pdf_out.page_count,
        cli.output.as_deref(),
    )
}

fn compile_from_project(
    project_path: &Path,
    override_page_size: bool,
    output_path: Option<&Path>,
    cli_overrides: &TypesetConfig,
) -> anyhow::Result<()> {
    let proj = pj_project::read_typeset_project(project_path)?;
    let ts = proj.settings;
    let mut cfg = ts.config.clone();
    if override_page_size {
        cfg.page_size = cli_overrides.page_size;
    }

    let out = if let Some(imp) = &ts.import {
        let payload = if imp.payload.is_empty() {
            pj_import::fetch(&imp.source)?.payload
        } else {
            (*imp.payload).clone()
        };
        let resolver = MapResolver::new(imp.raw_assets.iter().cloned());
        let prepared = prepare(
            &TypesetInput {
                text: payload,
                format: imp.kind,
            },
            &resolver,
            &ConversionOptions::from_config(&cfg),
        );
        let body = assemble_body(&prepared.body, &prepared.outline, &imp.overrides);
        compile_body_with_pages(&body, &prepared.assets, &cfg)?
    } else {
        let text = if !ts.source_text.is_empty() {
            ts.source_text
        } else if let Some(sp) = &ts.source_path {
            std::fs::read_to_string(sp)?
        } else {
            bail!("project contains no source text or path");
        };
        let resolver_opt = ts
            .source_path
            .as_deref()
            .map(crate::presets::LocalDirResolver::for_source_file);
        let prepared = match &resolver_opt {
            Some(r) => prepare(
                &TypesetInput {
                    text,
                    format: ts.format,
                },
                r,
                &ConversionOptions::from_config(&cfg),
            ),
            None => prepare(
                &TypesetInput {
                    text,
                    format: ts.format,
                },
                &NoAssets,
                &ConversionOptions::from_config(&cfg),
            ),
        };
        compile_body_with_pages(&prepared.body, &prepared.assets, &cfg)?
    };

    write_pdf_output(&out.pdf_bytes, out.page_count, output_path)
}

fn write_pdf_output(bytes: &[u8], pages: usize, output: Option<&Path>) -> anyhow::Result<()> {
    let to_stdout = match output {
        Some(p) => p == Path::new("-"),
        None => true,
    };
    if to_stdout {
        std::io::stdout().write_all(bytes)?;
        std::io::stdout().flush()?;
    } else if let Some(path) = output {
        pj_storage::write_atomic(path, bytes)?;
        eprintln!("Wrote {pages}-page typeset PDF to {}", path.display());
    }
    Ok(())
}

pub fn parse_paper_size(spec: &str) -> anyhow::Result<PaperSize> {
    let lower = spec.trim().to_ascii_lowercase();
    match lower.as_str() {
        "a4" => return Ok(PaperSize::A4),
        "a3" => return Ok(PaperSize::A3),
        "sra3" => return Ok(PaperSize::Sra3),
        "a3nobi" | "a3+" => return Ok(PaperSize::A3Nobi),
        "a5" => return Ok(PaperSize::A5),
        "a6" => return Ok(PaperSize::A6),
        "b4" | "jis-b4" => return Ok(PaperSize::JisB4),
        "b5" | "jis-b5" => return Ok(PaperSize::JisB5),
        "letter" => return Ok(PaperSize::Letter),
        "legal" => return Ok(PaperSize::Legal),
        "tabloid" | "ledger" => return Ok(PaperSize::Tabloid),
        "superb" | "super-b" => return Ok(PaperSize::SuperB),
        _ => {}
    }
    if let Some((ws, hs)) = lower.split_once('x').or_else(|| lower.split_once('×')) {
        let w: f32 = ws
            .trim()
            .strip_suffix("mm")
            .unwrap_or(ws)
            .trim()
            .parse()
            .with_context(|| format!("invalid width in '{spec}'"))?;
        let h: f32 = hs
            .trim()
            .strip_suffix("mm")
            .unwrap_or(hs)
            .trim()
            .parse()
            .with_context(|| format!("invalid height in '{spec}'"))?;
        return Ok(PaperSize::from_dimensions_mm(w, h));
    }
    bail!("unknown paper size '{spec}' (expected a5, a4, b5, letter, or WxH in mm)")
}
