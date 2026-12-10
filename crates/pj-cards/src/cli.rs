//! Headless CLI for `pj-cards`, supporting CSV/TSV files, `.pjcards` archives,
//! `stdin`/`stdout` Unix pipes, and shared `~/.config/print-junk/printers.json`
//! duplex calibration profiles.

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use pj_calibration::CalibrationOptions;
use pj_flashcards::{
    Duplex, FlashcardOptions, generate_pdf_bytes, load_flashcard_file, parse_pasted_table,
};
use pj_units::{FlipAxis, PaperSize};

use crate::presets::{CardPreset, options_from_settings};

#[derive(Parser)]
#[command(
    name = "pj-cards",
    version,
    about = "Print Junk Cards — Duplex-registered flashcard & study deck PDF generator.\nRun without flags (or with a CSV path only) to open the interactive Pressroom GUI."
)]
struct Cli {
    #[command(subcommand)]
    subcommand: Option<CardsSubcommand>,

    #[command(flatten)]
    deck: DeckArgs,
}

#[derive(Subcommand)]
enum CardsSubcommand {
    /// Generate a 2-page duplex registration calibration PDF
    Calibrate(CalibrateArgs),
}

#[derive(Args)]
struct CalibrateArgs {
    /// Output PDF path, or `-` for stdout
    #[arg(short, long, default_value = "duplex-calibration.pdf")]
    output: PathBuf,

    /// Printer profile ID or name from ~/.config/print-junk/printers.json
    #[arg(long)]
    printer: Option<String>,
}

#[derive(Args)]
struct DeckArgs {
    /// Input CSV/TSV file, `.pjcards` project, or `-` for stdin
    input: Option<PathBuf>,

    /// Output PDF path, or `-` for stdout (defaults to stdout when piped)
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Apply printer profile from ~/.config/print-junk/printers.json
    #[arg(long)]
    printer: Option<String>,

    /// Treat row 1 as card data rather than column headers
    #[arg(long)]
    no_headers: bool,

    /// Card size / grid preset
    #[arg(long, value_enum)]
    preset: Option<PresetArg>,

    /// Sheet paper size (`letter`, `a4`, `a3`, `sra3`, or `WxH` in mm)
    #[arg(short, long)]
    sheet: Option<String>,

    /// Fixed grid rows per sheet
    #[arg(long)]
    rows: Option<usize>,

    /// Fixed grid columns per sheet
    #[arg(long)]
    columns: Option<usize>,

    /// Duplex flip edge
    #[arg(long, value_enum)]
    duplex: Option<DuplexArg>,

    /// Front headword font size in points
    #[arg(long)]
    front_pt: Option<f32>,

    /// Back font size in points
    #[arg(long)]
    back_pt: Option<f32>,
}

#[derive(Clone, Copy, ValueEnum)]
enum PresetArg {
    Poker,
    Index,
    A7,
    A8,
    #[value(name = "grid-2x4")]
    Grid2x4,
    #[value(name = "grid-2x3")]
    Grid2x3,
}

#[derive(Clone, Copy, ValueEnum)]
enum DuplexArg {
    Long,
    Short,
    OneSided,
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<()> {
    let cli = Cli::parse_from(args);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        match cli.subcommand {
            Some(CardsSubcommand::Calibrate(cal)) => run_calibrate(&cal),
            None => run_deck(cli.deck).await,
        }
    })
}

fn resolve_printer(query: Option<&str>) -> pj_units::PrinterProfile {
    let shop = pj_storage::load_shop_config();
    if let Some(q) = query {
        let ql = q.to_ascii_lowercase();
        if let Some(p) = shop
            .printers
            .iter()
            .find(|p| p.id.to_ascii_lowercase() == ql || p.name.to_ascii_lowercase().contains(&ql))
        {
            return p.clone();
        }
    }
    shop.active_printer().clone()
}

fn run_calibrate(args: &CalibrateArgs) -> anyhow::Result<()> {
    let profile = resolve_printer(args.printer.as_deref());
    let opts = CalibrationOptions::new(profile.sheet_size(), profile.duplex_flip)
        .with_calibration(profile.duplex_calibration);
    let mut doc = pj_calibration::generate_calibration_pdf(&opts)?;
    if args.output == Path::new("-") {
        let mut buf = Vec::new();
        doc.save_to(&mut buf)?;
        std::io::stdout().write_all(&buf)?;
    } else {
        pj_storage::atomic_write(&args.output, |f| doc.save_to(f))?;
        eprintln!(
            "Wrote 2-page duplex calibration PDF to {}",
            args.output.display()
        );
    }
    Ok(())
}

async fn run_deck(args: DeckArgs) -> anyhow::Result<()> {
    let profile = resolve_printer(args.printer.as_deref());
    let mut options = FlashcardOptions::default();
    options.apply_printer_profile(&profile);

    let has_headers = !args.no_headers;
    let cards = match args.input.as_deref() {
        None => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("failed to read CSV/TSV rows from stdin")?;
            if text.trim().is_empty() {
                bail!("no card data provided (pass a CSV/TSV file or pipe rows to stdin)");
            }
            let (table, _) = parse_pasted_table(&text, has_headers);
            let roles = table.default_roles();
            table.to_cards(&roles, "\n")
        }
        Some(p) if p == Path::new("-") => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .context("failed to read CSV/TSV rows from stdin")?;
            if text.trim().is_empty() {
                bail!("no card data provided (pass a CSV/TSV file or pipe rows to stdin)");
            }
            let (table, _) = parse_pasted_table(&text, has_headers);
            let roles = table.default_roles();
            table.to_cards(&roles, "\n")
        }
        Some(path) => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if ext.eq_ignore_ascii_case("pjcards") || ext.eq_ignore_ascii_case("pjproj") {
                let proj = pj_project::read_cards_project(path)?;
                options = options_from_settings(&proj.settings);
                if args.printer.is_some() {
                    options.apply_printer_profile(&profile);
                }
                let text = if !proj.settings.paste_text.is_empty() {
                    proj.settings.paste_text
                } else if !proj.settings.csv_path.is_empty() {
                    std::fs::read_to_string(&proj.settings.csv_path)?
                } else {
                    bail!("project contains no CSV path or pasted rows");
                };
                let (table, _) = parse_pasted_table(&text, proj.settings.csv_has_headers);
                let roles = if proj.settings.column_roles.is_empty() {
                    table.default_roles()
                } else {
                    proj.settings.column_roles
                };
                table.to_cards(&roles, "\n")
            } else if ext.eq_ignore_ascii_case("json") {
                match load_flashcard_file(path).await? {
                    pj_flashcards::LoadedFile::Deck(deck) => {
                        options = deck.options;
                        deck.cards
                    }
                    pj_flashcards::LoadedFile::Layout(_) => {
                        bail!("JSON file contains only a layout preset, not card data");
                    }
                }
            } else {
                let text = std::fs::read_to_string(path)?;
                let (table, _) = parse_pasted_table(&text, has_headers);
                let roles = table.default_roles();
                table.to_cards(&roles, "\n")
            }
        }
    };

    if cards.is_empty() {
        bail!("parsed 0 cards from input");
    }

    if let Some(sheet_str) = &args.sheet {
        let paper = parse_paper(sheet_str)?;
        let (w, h) = paper.dimensions_mm();
        options.page_width_mm = w;
        options.page_height_mm = h;
    }

    if let Some(p) = args.preset {
        let preset = match p {
            PresetArg::Poker => CardPreset::Poker,
            PresetArg::Index => CardPreset::Index3x5,
            PresetArg::A7 => CardPreset::IsoA7,
            PresetArg::A8 => CardPreset::IsoA8,
            PresetArg::Grid2x4 => CardPreset::Fill2x4,
            PresetArg::Grid2x3 => CardPreset::Fill2x3,
        };
        let _ = preset.apply_to_options(&mut options);
    } else if args.rows.is_none() && args.columns.is_none() {
        let (r, c) = options.fit_grid_for_card_size();
        options.rows = r;
        options.columns = c;
    }

    if let Some(r) = args.rows {
        options.rows = r.max(1);
    }
    if let Some(c) = args.columns {
        options.columns = c.max(1);
    }
    if (args.rows.is_some() || args.columns.is_some()) && args.preset.is_none() {
        let (cw, ch) = options.card_size_for_grid();
        if cw > 0.0 && ch > 0.0 {
            options.card_width_mm = cw;
            options.card_height_mm = ch;
        }
    }
    if let Some(dup) = args.duplex {
        options.duplex = match dup {
            DuplexArg::Long => Duplex::LongEdge,
            DuplexArg::Short => Duplex::ShortEdge,
            DuplexArg::OneSided => Duplex::OneSided,
        };
    }
    if let Some(fpt) = args.front_pt {
        options.front_font_size_pt = fpt;
    }
    if let Some(bpt) = args.back_pt {
        options.back_font_size_pt = bpt;
    }

    let _ = FlipAxis::LongEdge;
    let bytes = generate_pdf_bytes(&cards, &options)?;
    let plan = options.plan_layout(cards.len());

    let to_stdout = match &args.output {
        Some(p) => p == Path::new("-"),
        None => true,
    };
    if to_stdout {
        std::io::stdout().write_all(&bytes)?;
        std::io::stdout().flush()?;
    } else if let Some(out) = &args.output {
        pj_storage::write_atomic(out, &bytes)?;
        eprintln!(
            "Wrote {} cards across {} physical sheets to {}",
            cards.len(),
            plan.sheet_count,
            out.display()
        );
    }
    Ok(())
}

fn parse_paper(spec: &str) -> anyhow::Result<PaperSize> {
    let lower = spec.trim().to_ascii_lowercase();
    match lower.as_str() {
        "letter" => return Ok(PaperSize::Letter),
        "legal" => return Ok(PaperSize::Legal),
        "tabloid" | "ledger" => return Ok(PaperSize::Tabloid),
        "a4" => return Ok(PaperSize::A4),
        "a3" => return Ok(PaperSize::A3),
        "sra3" => return Ok(PaperSize::Sra3),
        "a5" => return Ok(PaperSize::A5),
        "b5" => return Ok(PaperSize::JisB5),
        _ => {}
    }
    if let Some((ws, hs)) = lower.split_once('x').or_else(|| lower.split_once('×')) {
        let w: f32 = ws.trim().strip_suffix("mm").unwrap_or(ws).trim().parse()?;
        let h: f32 = hs.trim().strip_suffix("mm").unwrap_or(hs).trim().parse()?;
        return Ok(PaperSize::from_dimensions_mm(w, h));
    }
    bail!("unknown sheet size '{spec}'")
}
