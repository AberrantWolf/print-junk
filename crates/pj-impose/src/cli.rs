//! Headless CLI execution for `pj-impose`, supporting files, `.pjimpose`
//! projects, `~/.config/print-junk/printers.json` profiles, and Unix `stdin`/`stdout`
//! PDF piping (`pj-typeset doc.md | pj-impose -b sewn -a quarto > imposed.pdf`).

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use pj_calibration::CalibrationOptions;
use pj_document::{EPUB_TO_PDF_GUIDANCE, SourceFileKind, classify_source_extension};
use pj_imposition::{
    BindingDirection, BindingType, BleedRepair, CreepDirection, CreepOptions, ExportScope,
    FinishSizeBasis, FlatArrangement, ImpositionJobOptions, OutputPlan, PageAlignment,
    PageArrangement, PreflightSeverity, ProductionMarks, RenderControl, ScalingPolicy,
    SignaturePolicy, SourcePageSpec, SpreadSplitMode, analyze_imposition_job,
    apply_smart_load_defaults, group_preflight_issues, load_multiple_pdfs, load_pdf_bytes,
    parse_one_based_ranges, render_imposition, scope_plan_outputs,
};
use pj_units::{
    DuplexCalibration, FlipAxis, Insets, Length, Orientation, PaperSize, PaperStockPreset, Size,
};

#[derive(Parser)]
#[command(
    name = "pj-impose",
    version,
    about = "Print Junk Impose — Signature imposition, cut-and-stack, and duplex registration studio.\nRun without flags (or with PDF paths only) to open the interactive Pressroom GUI."
)]
struct Cli {
    #[command(subcommand)]
    subcommand: Option<ImposeSubcommand>,

    #[command(flatten)]
    job: ImposeArgs,
}

#[derive(Subcommand)]
enum ImposeSubcommand {
    /// Generate a 2-page duplex back-side registration calibration (or verification) PDF
    Calibrate(CalibrateArgs),
    /// Inspect PDF boxes (MediaBox/CropBox/TrimBox/BleedBox), dimensions, and text-map health
    Inspect(InspectArgs),
}

#[derive(Args)]
struct CalibrateArgs {
    /// Output PDF path, or `-` for stdout
    #[arg(short, long, default_value = "duplex-calibration.pdf")]
    output: PathBuf,

    /// Named printer profile from ~/.config/print-junk/printers.json
    #[arg(long)]
    printer: Option<String>,

    /// Sheet size (e.g. a4, letter, a3, sra3, or `WxH` in mm)
    #[arg(short, long)]
    sheet: Option<String>,

    /// Duplex flip edge
    #[arg(long, value_enum)]
    flip: Option<FlipArg>,

    /// Back-side X offset in mm (for generating a verification sheet)
    #[arg(long)]
    back_x_mm: Option<f64>,

    /// Back-side Y offset in mm
    #[arg(long)]
    back_y_mm: Option<f64>,

    /// Back-side rotation skew in degrees
    #[arg(long)]
    skew_deg: Option<f64>,
}

#[derive(Args)]
struct InspectArgs {
    /// PDF file paths (or `-` for stdin)
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
}

#[derive(Args)]
struct ImposeArgs {
    /// Input PDF file(s), `.pjimpose` project, or `-` for stdin
    inputs: Vec<PathBuf>,

    /// Output PDF path, or `-` for stdout (defaults to stdout when piped)
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Load job options from a `.pjimpose`, `.pjproj`, or `.json` file
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Apply a printer profile by ID or name from ~/.config/print-junk/printers.json
    #[arg(long)]
    printer: Option<String>,

    /// Analyze and print preflight/sheet statistics without writing output PDFs
    #[arg(long)]
    preflight_only: bool,

    /// Binding style
    #[arg(short, long, value_enum)]
    binding: Option<BindingArg>,

    /// Reading progression & spine side
    #[arg(long, value_enum)]
    direction: Option<DirectionArg>,

    /// Signature folding layout
    #[arg(short, long, value_enum)]
    arrangement: Option<ArrangementArg>,

    /// Flat cut-leaf layout (for perfect, side-stitch, or spiral binding)
    #[arg(long, value_enum)]
    flat_layout: Option<FlatLayoutArg>,

    /// Destination press sheet (e.g. a4, letter, a3, sra3, tabloid, or `WxH` in mm)
    #[arg(short, long)]
    sheet: Option<String>,

    /// Finished trim sizing basis (`auto`, `fit-sheet`, `fit-sheet-cell`, `trim-box`, `crop-box`, `media-box`, or `WxH` mm)
    #[arg(long)]
    finish_box: Option<String>,

    /// Content scaling policy
    #[arg(long, value_enum)]
    scaling: Option<ScalingArg>,

    /// Extra spine binding gutter in mm
    #[arg(long)]
    spine_gutter_mm: Option<f64>,

    /// Maximum physical sheets per signature (for sewn or gathered-perfect books)
    #[arg(long)]
    sheets_per_sig: Option<usize>,

    /// Signature remainder policy
    #[arg(long, value_enum)]
    sig_policy: Option<SigPolicyArg>,

    /// Paper stock preset for automatic nested-sheet creep compensation
    #[arg(long, value_enum)]
    stock: Option<StockArg>,

    /// Custom single-leaf paper caliper in mm for creep compensation
    #[arg(long)]
    creep_caliper_mm: Option<f64>,

    /// Required outer cut-edge bleed in mm
    #[arg(long)]
    bleed_mm: Option<f64>,

    /// Synthetic bleed repair when supplied pages lack outer bleed
    #[arg(long, value_enum)]
    bleed_repair: Option<BleedRepairArg>,

    /// Printer & bindery marks preset
    #[arg(long, value_enum)]
    marks: Option<MarksPresetArg>,

    /// Print micro sheet/signature ID slugs in the outside waste margin
    #[arg(long)]
    sheet_slugs: bool,

    /// Output file organization
    #[arg(long, value_enum)]
    output_mode: Option<OutputModeArg>,

    /// Emit separate Back pages in reverse (`N..1`) order for manual duplex refeeding
    #[arg(long)]
    reverse_backs: bool,

    /// 1-based page selection applied to input PDFs (e.g. `2-120` or `1,3,5-10`)
    #[arg(long)]
    pages: Option<String>,

    /// Skip page 1 of the first input PDF (e.g. front cover printed separately)
    #[arg(long)]
    skip_cover: bool,

    /// Skip the final page of the last input PDF (e.g. back cover)
    #[arg(long)]
    skip_back_cover: bool,

    /// Split wide 2-up reader-spread scans into individual book pages
    #[arg(long, value_enum)]
    split_spreads: Option<SplitSpreadsArg>,

    /// Blank protection flyleaves (2 pages each) inserted before Page 1
    #[arg(long)]
    front_flyleaves: Option<usize>,

    /// Blank protection flyleaves (2 pages each) inserted after the final page
    #[arg(long)]
    back_flyleaves: Option<usize>,

    /// Partial export: 1-based signature range (e.g. `1` for test proof, `3-5`)
    #[arg(long)]
    signatures: Option<String>,

    /// Partial export: 1-based physical sheet range (e.g. `19-20` for jam recovery)
    #[arg(long)]
    sheets: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum FlipArg {
    Long,
    Short,
}

#[derive(Clone, Copy, ValueEnum)]
enum BindingArg {
    Saddle,
    Sewn,
    GatheredPerfect,
    Perfect,
    SideStitch,
    Spiral,
}

#[derive(Clone, Copy, ValueEnum)]
enum DirectionArg {
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, ValueEnum)]
enum ArrangementArg {
    Folio,
    Quarto,
    Octavo,
}

#[derive(Clone, Copy, ValueEnum)]
enum FlatLayoutArg {
    OneUp,
    CutAndStack,
    FourUpCutAndStack,
    Sequential,
}

#[derive(Clone, Copy, ValueEnum)]
enum ScalingArg {
    ActualSize,
    FitFinish,
    FitBleed,
}

#[derive(Clone, Copy, ValueEnum)]
enum SigPolicyArg {
    Balanced,
    Pad,
    ShortFinal,
}

#[derive(Clone, Copy, ValueEnum)]
enum StockArg {
    Off,
    #[value(name = "60gsm")]
    Bible60,
    #[value(name = "80gsm")]
    Office80,
    #[value(name = "100gsm")]
    Book100,
    #[value(name = "120gsm")]
    Heavy120,
    #[value(name = "160gsm")]
    Card160,
}

#[derive(Clone, Copy, ValueEnum)]
enum BleedRepairArg {
    None,
    VectorMirror,
    RasterMirror,
    RasterRepeat,
}

#[derive(Clone, Copy, ValueEnum)]
enum MarksPresetArg {
    None,
    Bindery,
    Full,
}

#[derive(Clone, Copy, ValueEnum)]
enum OutputModeArg {
    Interleaved,
    Separate,
    Simplex,
}

#[derive(Clone, Copy, ValueEnum)]
enum SplitSpreadsArg {
    Off,
    Landscape,
    All,
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<()> {
    let parsed = Cli::parse_from(args);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to initialize async runtime")?;
    rt.block_on(async move {
        match parsed.subcommand {
            Some(ImposeSubcommand::Calibrate(cal)) => run_calibrate(&cal),
            Some(ImposeSubcommand::Inspect(ins)) => run_inspect(ins).await,
            None => run_impose(parsed.job).await,
        }
    })
}

fn parse_paper_or_size_mm(spec: &str) -> anyhow::Result<Size> {
    let lower = spec.trim().to_ascii_lowercase();
    let named = match lower.as_str() {
        "a4" => Some(PaperSize::A4),
        "a3" => Some(PaperSize::A3),
        "sra3" => Some(PaperSize::Sra3),
        "a3nobi" | "a3+" => Some(PaperSize::A3Nobi),
        "a5" => Some(PaperSize::A5),
        "a6" => Some(PaperSize::A6),
        "b4" | "jis-b4" => Some(PaperSize::JisB4),
        "b5" | "jis-b5" => Some(PaperSize::JisB5),
        "letter" => Some(PaperSize::Letter),
        "legal" => Some(PaperSize::Legal),
        "tabloid" | "ledger" => Some(PaperSize::Tabloid),
        "superb" | "super-b" => Some(PaperSize::SuperB),
        _ => None,
    };
    if let Some(paper) = named {
        let (w, h) = paper.dimensions_with_orientation(Orientation::Portrait);
        return Ok(Size::from_mm(f64::from(w), f64::from(h)));
    }
    if let Some((w_str, h_str)) = lower.split_once('x').or_else(|| lower.split_once('×')) {
        let w: f64 = w_str
            .trim()
            .trim_end_mm()
            .parse()
            .with_context(|| format!("invalid width in '{spec}'"))?;
        let h: f64 = h_str
            .trim()
            .trim_end_mm()
            .parse()
            .with_context(|| format!("invalid height in '{spec}'"))?;
        return Ok(Size::from_mm(w, h));
    }
    bail!(
        "unknown paper or dimensions '{spec}' (expected a4, letter, a3, sra3, tabloid, or WxH in mm)"
    )
}

trait TrimMmExt {
    fn trim_end_mm(&self) -> &str;
}

impl TrimMmExt for str {
    fn trim_end_mm(&self) -> &str {
        self.strip_suffix("mm").unwrap_or(self).trim()
    }
}

fn check_not_epub(path: &Path) -> anyhow::Result<()> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(classify_source_extension)
        == Some(SourceFileKind::Ebook)
    {
        bail!("{EPUB_TO_PDF_GUIDANCE}");
    }
    Ok(())
}

fn resolve_shop_printer(query: Option<&str>) -> pj_units::PrinterProfile {
    let shop = pj_storage::load_shop_config();
    if let Some(q) = query {
        let ql = q.to_ascii_lowercase();
        if let Some(found) = shop
            .printers
            .iter()
            .find(|p| p.id.to_ascii_lowercase() == ql || p.name.to_ascii_lowercase().contains(&ql))
        {
            return found.clone();
        }
    }
    shop.active_printer().clone()
}

fn run_calibrate(args: &CalibrateArgs) -> anyhow::Result<()> {
    let mut profile = resolve_shop_printer(args.printer.as_deref());
    let sheet = match args.sheet.as_deref() {
        Some(s) => parse_paper_or_size_mm(s)?,
        None => profile.sheet_size(),
    };
    if let Some(flip) = args.flip {
        profile.duplex_flip = match flip {
            FlipArg::Long => FlipAxis::LongEdge,
            FlipArg::Short => FlipAxis::ShortEdge,
        };
    }
    let cal = if args.back_x_mm.is_some() || args.back_y_mm.is_some() || args.skew_deg.is_some() {
        DuplexCalibration::from_mm_and_deg(
            args.back_x_mm.unwrap_or(0.0),
            args.back_y_mm.unwrap_or(0.0),
            args.skew_deg.unwrap_or(0.0),
        )
    } else {
        profile.duplex_calibration
    };

    let options = CalibrationOptions::new(sheet, profile.duplex_flip).with_calibration(cal);
    let mut doc = pj_calibration::generate_calibration_pdf(&options)?;
    if args.output == Path::new("-") {
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes)?;
        std::io::stdout().write_all(&bytes)?;
    } else {
        pj_storage::atomic_write(&args.output, |file| doc.save_to(file))?;
        eprintln!(
            "Wrote 2-page duplex calibration PDF to {}",
            args.output.display()
        );
    }
    Ok(())
}

async fn run_inspect(args: InspectArgs) -> anyhow::Result<()> {
    for path in &args.inputs {
        let snap = if path == Path::new("-") {
            let mut buf = Vec::new();
            std::io::stdin().read_to_end(&mut buf)?;
            load_pdf_bytes("stdin.pdf", buf)?
        } else {
            check_not_epub(path)?;
            pj_imposition::load_pdf(path).await?
        };
        println!(
            "Source: {} ({} pages, {} pathological text maps)",
            path.display(),
            snap.geometry().len(),
            snap.text_map_findings().len()
        );
        for (idx, page) in snap.geometry().iter().enumerate() {
            println!(
                "  Page {:>4}: Media {:.1}×{:.1} mm | Crop {:.1}×{:.1} mm | Trim {:?} | Rot {}°",
                idx + 1,
                page.media_box.width().mm(),
                page.media_box.height().mm(),
                page.crop_box.rect.width().mm(),
                page.crop_box.rect.height().mm(),
                page.explicit_trim_box().map(|r| format!(
                    "{:.1}×{:.1} mm",
                    r.width().mm(),
                    r.height().mm()
                )),
                page.rotation
            );
        }
    }
    Ok(())
}

async fn run_impose(args: ImposeArgs) -> anyhow::Result<()> {
    let mut job = if let Some(cfg_path) = &args.config {
        pj_project::read_impose_project(cfg_path)
            .with_context(|| format!("failed to load project/config {}", cfg_path.display()))?
            .job
    } else if args.inputs.len() == 1
        && args.inputs[0]
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("pjimpose") || ext.eq_ignore_ascii_case("pjproj")
            })
    {
        pj_project::read_impose_project(&args.inputs[0])?.job
    } else {
        let mut fresh = ImpositionJobOptions::default();
        fresh
            .production
            .apply_printer_profile(&resolve_shop_printer(args.printer.as_deref()));
        fresh
    };

    if args.printer.is_some() && args.config.is_some() {
        job.production
            .apply_printer_profile(&resolve_shop_printer(args.printer.as_deref()));
    }

    let explicit_pdf_inputs: Vec<PathBuf> = args
        .inputs
        .iter()
        .filter(|p| {
            !p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                ext.eq_ignore_ascii_case("pjimpose") || ext.eq_ignore_ascii_case("pjproj")
            })
        })
        .cloned()
        .collect();

    for p in &explicit_pdf_inputs {
        if p != Path::new("-") {
            check_not_epub(p)?;
        }
    }

    let snapshots = if explicit_pdf_inputs.is_empty() && !job.input_files.is_empty() {
        load_multiple_pdfs(&job.input_files).await?
    } else if explicit_pdf_inputs.is_empty()
        || (explicit_pdf_inputs.len() == 1 && explicit_pdf_inputs[0] == Path::new("-"))
    {
        let mut stdin_bytes = Vec::new();
        std::io::stdin()
            .read_to_end(&mut stdin_bytes)
            .context("failed to read PDF from stdin")?;
        if stdin_bytes.is_empty() {
            bail!("no input PDF provided (pass PDF file paths or pipe a PDF into stdin)");
        }
        vec![load_pdf_bytes("stdin.pdf", stdin_bytes)?]
    } else {
        job.input_files.clone_from(&explicit_pdf_inputs);
        load_multiple_pdfs(&explicit_pdf_inputs).await?
    };

    job.source_specs
        .resize_with(snapshots.len(), SourcePageSpec::default);

    // Source curation overrides
    if let Some(pages) = &args.pages {
        for spec in &mut job.source_specs {
            spec.page_range.clone_from(pages);
        }
    }
    if args.skip_cover
        && let Some(first) = job.source_specs.first_mut()
    {
        first.skip_first_page = true;
    }
    if args.skip_back_cover
        && let Some(last) = job.source_specs.last_mut()
    {
        last.skip_last_page = true;
    }
    if let Some(split) = args.split_spreads {
        let mode = match split {
            SplitSpreadsArg::Off => SpreadSplitMode::Off,
            SplitSpreadsArg::Landscape => SpreadSplitMode::LandscapeOnly,
            SplitSpreadsArg::All => SpreadSplitMode::AllPages,
        };
        for spec in &mut job.source_specs {
            spec.split_spreads = mode;
        }
    }

    let prod = &mut job.production;
    if let Some(b) = args.binding {
        prod.binding = match b {
            BindingArg::Saddle => BindingType::SaddleStitch,
            BindingArg::Sewn => BindingType::SewnCase,
            BindingArg::GatheredPerfect => BindingType::GatheredPerfect,
            BindingArg::Perfect => BindingType::LoosePerfect,
            BindingArg::SideStitch => BindingType::SideStitch,
            BindingArg::Spiral => BindingType::SpiralCoil,
        };
        if prod.binding.uses_multiple_signatures() && args.sheets_per_sig.is_none() {
            prod.signatures.maximum_sheets = prod.arrangement.recommended_sheets_for_16_pages();
        }
    }
    if let Some(dir) = args.direction {
        prod.direction = match dir {
            DirectionArg::Ltr => BindingDirection::LeftToRight,
            DirectionArg::Rtl => BindingDirection::RightToLeft,
        };
    }
    if let Some(arr) = args.arrangement {
        prod.arrangement = match arr {
            ArrangementArg::Folio => PageArrangement::Folio,
            ArrangementArg::Quarto => PageArrangement::Quarto,
            ArrangementArg::Octavo => PageArrangement::Octavo,
        };
        if prod.binding.uses_multiple_signatures() && args.sheets_per_sig.is_none() {
            prod.signatures.maximum_sheets = prod.arrangement.recommended_sheets_for_16_pages();
        }
    }
    if let Some(flat) = args.flat_layout {
        prod.flat_arrangement = match flat {
            FlatLayoutArg::OneUp => FlatArrangement::OneUp,
            FlatLayoutArg::CutAndStack => FlatArrangement::TwoUpCutAndStack,
            FlatLayoutArg::FourUpCutAndStack => FlatArrangement::FourUpCutAndStack,
            FlatLayoutArg::Sequential => FlatArrangement::TwoUpSequential,
        };
    }
    if let Some(sheet_spec) = &args.sheet {
        prod.press_sheet = parse_paper_or_size_mm(sheet_spec)?;
    }

    let explicit_finish_or_scale = args.finish_box.is_some() || args.scaling.is_some();
    if let Some(fb) = &args.finish_box {
        prod.finish_size = match fb.trim().to_ascii_lowercase().as_str() {
            "auto" => FinishSizeBasis::Auto,
            "fit-sheet" | "fitsheet" => FinishSizeBasis::FitSheet {
                preserve_aspect: true,
            },
            "fit-sheet-cell" | "fill-cell" => FinishSizeBasis::FitSheet {
                preserve_aspect: false,
            },
            "trim" | "trim-box" | "trimbox" => FinishSizeBasis::ExplicitTrimBox,
            "crop" | "crop-box" | "cropbox" => FinishSizeBasis::CropBoxOverride,
            "media" | "media-box" | "mediabox" => FinishSizeBasis::MediaBoxOverride,
            custom => FinishSizeBasis::Custom(parse_paper_or_size_mm(custom)?),
        };
        if matches!(prod.finish_size, FinishSizeBasis::FitSheet { .. }) && args.scaling.is_none() {
            prod.scaling = ScalingPolicy::FitFinish;
        }
    }
    if let Some(sc) = args.scaling {
        prod.scaling = match sc {
            ScalingArg::ActualSize => ScalingPolicy::ActualSize,
            ScalingArg::FitFinish => ScalingPolicy::FitFinish,
            ScalingArg::FitBleed => ScalingPolicy::FitBleed,
        };
    }
    if let Some(gutter) = args.spine_gutter_mm {
        prod.spine_gutter = Length::from_mm(gutter);
        if prod.spine_gutter > Length::ZERO {
            prod.alignment = PageAlignment::SpineCenter;
        }
    }
    if let Some(n) = args.sheets_per_sig {
        prod.signatures.maximum_sheets = n.max(1);
    }
    if let Some(pol) = args.sig_policy {
        prod.signatures.policy = match pol {
            SigPolicyArg::Balanced => SignaturePolicy::Balanced,
            SigPolicyArg::Pad => SignaturePolicy::PadToSize,
            SigPolicyArg::ShortFinal => SignaturePolicy::ShortFinal,
        };
    }
    if let Some(stock) = args.stock {
        prod.creep = match stock {
            StockArg::Off => CreepOptions::None,
            StockArg::Bible60 => CreepOptions::CaliperEstimate {
                caliper: PaperStockPreset::Lightweight60Gsm.caliper(),
                direction: CreepDirection::In,
            },
            StockArg::Office80 => CreepOptions::CaliperEstimate {
                caliper: PaperStockPreset::Office80Gsm.caliper(),
                direction: CreepDirection::In,
            },
            StockArg::Book100 => CreepOptions::CaliperEstimate {
                caliper: PaperStockPreset::Book100Gsm.caliper(),
                direction: CreepDirection::In,
            },
            StockArg::Heavy120 => CreepOptions::CaliperEstimate {
                caliper: PaperStockPreset::Heavy120Gsm.caliper(),
                direction: CreepDirection::In,
            },
            StockArg::Card160 => CreepOptions::CaliperEstimate {
                caliper: PaperStockPreset::Card160Gsm.caliper(),
                direction: CreepDirection::In,
            },
        };
    }
    if let Some(cal_mm) = args.creep_caliper_mm {
        prod.creep = CreepOptions::CaliperEstimate {
            caliper: Length::from_mm(cal_mm),
            direction: CreepDirection::In,
        };
    }
    if let Some(bleed_mm) = args.bleed_mm {
        prod.bleed.auto_detect = false;
        prod.bleed.required = Insets::uniform(Length::from_mm(bleed_mm));
    }
    if let Some(rep) = args.bleed_repair {
        prod.bleed.repair = match rep {
            BleedRepairArg::None => BleedRepair::None,
            BleedRepairArg::VectorMirror => BleedRepair::VectorMirror,
            BleedRepairArg::RasterMirror => BleedRepair::RasterMirror,
            BleedRepairArg::RasterRepeat => BleedRepair::RasterRepeatEdge,
        };
    }
    if let Some(marks_preset) = args.marks {
        prod.marks = match marks_preset {
            MarksPresetArg::None => ProductionMarks::default(),
            MarksPresetArg::Bindery => ProductionMarks::bindery_essentials(prod.binding),
            MarksPresetArg::Full => ProductionMarks::full_guillotine(prod.binding),
        };
    }
    if args.sheet_slugs {
        prod.marks.sheet_slugs = true;
    }
    if let Some(out_mode) = args.output_mode {
        prod.output = match out_mode {
            OutputModeArg::Interleaved => OutputPlan::DuplexInterleaved,
            OutputModeArg::Separate => OutputPlan::SeparateFrontBack,
            OutputModeArg::Simplex => OutputPlan::Simplex,
        };
    }
    if args.reverse_backs {
        prod.reverse_backs = true;
    }
    if let Some(ff) = args.front_flyleaves {
        prod.front_flyleaves = ff;
    }
    if let Some(bf) = args.back_flyleaves {
        prod.back_flyleaves = bf;
    }

    if !explicit_finish_or_scale && args.config.is_none() {
        apply_smart_load_defaults(&snapshots, &job.source_specs, &mut job.production);
    }

    let full_plan = analyze_imposition_job(&snapshots, &job)?;
    let grouped_issues = group_preflight_issues(&full_plan.issues);

    if args.preflight_only {
        eprintln!(
            "Finished trim: {:.1}×{:.1} mm | Sheets: {} | Printer pages: {} | Signatures: {}",
            full_plan.finish_size.width.mm(),
            full_plan.finish_size.height.mm(),
            full_plan.statistics.physical_sheets,
            full_plan.statistics.printer_pages,
            full_plan.signatures.len()
        );
        for assumed in &full_plan.assumptions {
            eprintln!("  [Assumed] {}: {}", assumed.summary, assumed.detail);
        }
        for issue in &grouped_issues {
            let tag = match issue.severity {
                PreflightSeverity::Warning => "WARN",
                PreflightSeverity::Blocking => "BLOCK",
            };
            eprintln!("  [{tag}] {}", issue.message);
        }
        if full_plan.has_blocking_errors() {
            std::process::exit(2);
        }
        return Ok(());
    }

    for issue in &grouped_issues {
        if issue.severity == PreflightSeverity::Warning {
            eprintln!("warning: {}", issue.message);
        }
    }
    if full_plan.has_blocking_errors() {
        for issue in &grouped_issues {
            if issue.severity == PreflightSeverity::Blocking {
                eprintln!("error: {}", issue.message);
            }
        }
        bail!("imposition blocked by preflight errors (see diagnostic messages above)");
    }

    let export_scope = if let Some(sig_range) = &args.signatures {
        let sigs = parse_one_based_ranges(sig_range, full_plan.signatures.len())?;
        ExportScope::Signatures(sigs)
    } else if let Some(sheet_range) = &args.sheets {
        let sheets = parse_one_based_ranges(sheet_range, full_plan.physical_sheets.len())?;
        ExportScope::PhysicalSheets(sheets)
    } else {
        ExportScope::All
    };

    let scoped_plan = scope_plan_outputs(&full_plan, &export_scope)?;
    let output = render_imposition(&scoped_plan, &RenderControl::never_cancelled())?;

    let write_to_stdout = match &args.output {
        Some(p) => p == Path::new("-"),
        None => true,
    };

    if write_to_stdout {
        let pdf_bytes = output.into_single_pdf_bytes()?;
        std::io::stdout().write_all(&pdf_bytes)?;
        std::io::stdout().flush()?;
    } else if let Some(out_path) = &args.output {
        let written = output.save(out_path)?;
        for path in written {
            eprintln!(
                "Wrote imposed PDF ({} sheets) to {}",
                scoped_plan.statistics.physical_sheets,
                path.display()
            );
        }
    }

    Ok(())
}
