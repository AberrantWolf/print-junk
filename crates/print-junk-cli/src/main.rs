use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use pdf_calibration::{CalibrationOptions, save_calibration_pdf};
use pdf_impose::{
    BindingType, BleedOptions, BleedRepair, CreepDirection, CreepOptions, FinishSizeBasis,
    FlipAxis, ImpositionJobOptions, MarkOffset, OutputPlan, PageAlignment, PageArrangement,
    PageGap, PressMargins, PressSheetOrientationMode, ProductionMarks, ProductionOptions,
    RasterResolution, Rotation, ScalingPolicy, analyze_imposition, load_multiple_pdfs,
    render_imposition,
};
use pdf_units::{DuplexCalibration, Insets, Length, Orientation, PaperSize, Size};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "pdft", about = "Print-production PDF tools", version)]
struct Cli {
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Flashcards {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 2)]
        rows: usize,
        #[arg(long, default_value_t = 3)]
        columns: usize,
        #[arg(long, default_value_t = 2.5)]
        card_width_in: f32,
        #[arg(long, default_value_t = 3.5)]
        card_height_in: f32,
        #[arg(long, default_value = "long-edge", value_enum)]
        duplex: DuplexArg,
        /// Back-face horizontal calibration offset in mm (+right / -left).
        #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
        back_offset_x_mm: f64,
        /// Back-face vertical calibration offset in mm (+up / -down).
        #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
        back_offset_y_mm: f64,
        /// Back-face skew rotation in degrees (+CCW / -CW about sheet centre).
        #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
        back_rotation_deg: f64,
    },
    /// Generate a two-page duplex alignment calibration or verification sheet.
    Calibrate(CalibrateArgs),
    Import {
        source: String,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value = "a4", value_enum)]
        paper: PaperArg,
        #[arg(long,value_parser=positive_f32)]
        margin_mm: Option<f32>,
    },
    Impose(Box<ImposeArgs>),
}

#[derive(Args)]
struct CalibrateArgs {
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long, default_value = "a4", value_enum)]
    paper: PaperArg,
    /// Custom sheet width in mm (requires --height-mm).
    #[arg(long, value_parser = positive_f64, requires = "height_mm")]
    width_mm: Option<f64>,
    /// Custom sheet height in mm (requires --width-mm).
    #[arg(long, value_parser = positive_f64, requires = "width_mm")]
    height_mm: Option<f64>,
    #[arg(long, default_value = "portrait", value_enum)]
    orientation: SheetOrientationArg,
    #[arg(long, default_value = "long-edge", value_enum)]
    duplex_flip: FlipArg,
    /// Applied back-face X offset in mm (non-zero generates a verification sheet).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_offset_x_mm: f64,
    /// Applied back-face Y offset in mm (non-zero generates a verification sheet).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_offset_y_mm: f64,
    /// Applied back-face skew rotation in degrees (+CCW / -CW; non-zero generates a verification sheet).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_rotation_deg: f64,
}

#[derive(Args)]
struct ImposeArgs {
    #[arg(short,long,required=true,num_args=1..)]
    input: Vec<PathBuf>,
    #[arg(short, long)]
    output: PathBuf,
    #[arg(long, default_value = "saddle-stitch", value_enum)]
    binding: BindingArg,
    #[arg(long, default_value = "folio", value_enum)]
    arrangement: ArrangementArg,
    #[arg(long, default_value_t = 1)]
    sheets_per_signature: usize,
    /// Full padding, a short final signature, or automatic balancing.
    #[arg(long, default_value = "balanced", value_parser = ["pad-to-size", "short-final", "balanced"])]
    signature_policy: String,
    #[arg(long)]
    minimum_signature_sheets: Option<usize>,
    #[arg(long)]
    balance_last_signatures: Option<usize>,
    #[arg(long, default_value = "tabloid", value_enum)]
    paper: PaperArg,
    #[arg(long, default_value = "auto", value_enum)]
    orientation: OrientationArg,
    #[arg(long, default_value = "trim-box", value_enum)]
    finish_box: FinishBoxArg,
    #[arg(long,value_parser=positive_f64)]
    finish_width_mm: Option<f64>,
    #[arg(long,value_parser=positive_f64)]
    finish_height_mm: Option<f64>,
    #[arg(long, default_value = "actual-size", value_enum)]
    scaling: ScalingArg,
    #[arg(long, default_value = "center", value_enum)]
    alignment: AlignmentArg,
    #[arg(long,default_value_t=100.0,value_parser=positive_f64)]
    scale_x_percent: f64,
    #[arg(long,default_value_t=100.0,value_parser=positive_f64)]
    scale_y_percent: f64,
    #[arg(long,default_value_t=3.0,value_parser=non_negative_f64)]
    bleed_top_mm: f64,
    #[arg(long,default_value_t=3.0,value_parser=non_negative_f64)]
    bleed_bottom_mm: f64,
    #[arg(long,default_value_t=3.0,value_parser=non_negative_f64)]
    bleed_inside_mm: f64,
    #[arg(long,default_value_t=3.0,value_parser=non_negative_f64)]
    bleed_outside_mm: f64,
    #[arg(long, default_value = "none", value_enum)]
    bleed_repair: BleedRepairArg,
    #[arg(long, default_value_t = 300)]
    bleed_ppi: u16,
    #[arg(long)]
    accept_insufficient_bleed: bool,
    #[arg(long,value_parser=non_negative_f64,conflicts_with="single_cut")]
    page_gap_mm: Option<f64>,
    #[arg(long)]
    single_cut: bool,
    #[arg(long,default_value_t=0.0,value_parser=non_negative_f64)]
    crossover_mm: f64,
    #[arg(long, default_value = "duplex-interleaved", value_enum)]
    output_plan: OutputArg,
    #[arg(long, default_value = "long-edge", value_enum)]
    duplex_flip: FlipArg,
    /// Back-face horizontal calibration offset in mm (+right / -left).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_offset_x_mm: f64,
    /// Back-face vertical calibration offset in mm (+up / -down).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_offset_y_mm: f64,
    /// Back-face skew rotation in degrees (+CCW / -CW about sheet centre).
    #[arg(long, default_value_t = 0.0, value_parser = finite_f64, allow_hyphen_values = true)]
    back_rotation_deg: f64,
    #[arg(long, default_value = "none", value_enum)]
    source_rotation: RotationArg,
    #[arg(long)]
    manual_press_margins: bool,
    #[arg(long,default_value_t=5.0,value_parser=non_negative_f64)]
    press_margin_top_mm: f64,
    #[arg(long,default_value_t=5.0,value_parser=non_negative_f64)]
    press_margin_bottom_mm: f64,
    #[arg(long,default_value_t=5.0,value_parser=non_negative_f64)]
    press_margin_left_mm: f64,
    #[arg(long,default_value_t=5.0,value_parser=non_negative_f64)]
    press_margin_right_mm: f64,
    #[arg(long, default_value = "none", value_enum)]
    creep: CreepArg,
    #[arg(long,default_value_t=0.0,value_parser=non_negative_f64)]
    total_creep_mm: f64,
    #[arg(long,default_value_t=0.1,value_parser=positive_f64)]
    paper_caliper_mm: f64,
    #[arg(long, default_value = "in", value_enum)]
    creep_direction: CreepDirectionArg,
    #[arg(long)]
    trim_marks: bool,
    #[arg(long)]
    bleed_marks: bool,
    #[arg(long)]
    fold_marks: bool,
    #[arg(long)]
    registration_marks: bool,
    #[arg(long)]
    sewing_marks: bool,
    #[arg(long)]
    collation_marks: bool,
    #[arg(long,default_value_t=0.25,value_parser=positive_f64)]
    mark_weight_pt: f64,
    #[arg(long,default_value_t=5.0,value_parser=positive_f64)]
    mark_length_mm: f64,
    #[arg(long,default_value_t=0.0,value_parser=gray_f64)]
    mark_gray: f64,
    #[arg(long,value_parser=non_negative_f64)]
    mark_offset_mm: Option<f64>,
    #[arg(long)]
    preflight_only: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum BindingArg {
    SaddleStitch,
    SewnCase,
    GatheredPerfect,
    LoosePerfect,
    SideStitch,
    SpiralCoil,
}
#[derive(Clone, Copy, ValueEnum)]
enum ArrangementArg {
    Folio,
    Quarto,
    Octavo,
}
#[derive(Clone, Copy, ValueEnum)]
enum PaperArg {
    A2,
    #[value(name = "a3-nobi", alias = "a3-plus", alias = "a3+")]
    A3Nobi,
    A3,
    A4,
    A5,
    A6,
    Sra2,
    Sra3,
    Sra4,
    B3,
    B4,
    B5,
    JisB3,
    JisB4,
    JisB5,
    Letter,
    Legal,
    Tabloid,
    #[value(name = "12x18")]
    TwelveByEighteen,
    #[value(name = "super-b", alias = "13x19")]
    SuperB,
}
#[derive(Clone, Copy, ValueEnum)]
enum OrientationArg {
    Auto,
    Portrait,
    Landscape,
}
#[derive(Clone, Copy, ValueEnum)]
enum SheetOrientationArg {
    Portrait,
    Landscape,
}
#[derive(Clone, Copy, ValueEnum)]
enum DuplexArg {
    LongEdge,
    ShortEdge,
    OneSided,
}
#[derive(Clone, Copy, ValueEnum)]
enum FinishBoxArg {
    TrimBox,
    CropBox,
    MediaBox,
    Custom,
}
#[derive(Clone, Copy, ValueEnum)]
enum ScalingArg {
    ActualSize,
    FitFinish,
    FillFinish,
    FitBleed,
    FillBleed,
    Custom,
}
#[derive(Clone, Copy, ValueEnum)]
enum AlignmentArg {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}
#[derive(Clone, Copy, ValueEnum)]
enum BleedRepairArg {
    None,
    VectorMirror,
    RasterMirror,
    RasterRepeatEdge,
}
#[derive(Clone, Copy, ValueEnum)]
enum OutputArg {
    DuplexInterleaved,
    SeparateFrontBack,
    Simplex,
}
#[derive(Clone, Copy, ValueEnum)]
enum FlipArg {
    LongEdge,
    ShortEdge,
}
#[derive(Clone, Copy, ValueEnum)]
enum RotationArg {
    None,
    Cw90,
    Cw180,
    Cw270,
}
#[derive(Clone, Copy, ValueEnum)]
enum CreepArg {
    None,
    ManualTotal,
    CaliperEstimate,
}
#[derive(Clone, Copy, ValueEnum)]
enum CreepDirectionArg {
    In,
    Out,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(if cli.verbose { "debug" } else { "info" }),
    )
    .init();
    match cli.command {
        Commands::Flashcards {
            input,
            output,
            rows,
            columns,
            card_width_in,
            card_height_in,
            duplex,
            back_offset_x_mm,
            back_offset_y_mm,
            back_rotation_deg,
        } => {
            let (table, warnings) = pdf_flashcards::load_table_from_csv(&input, true).await?;
            for warning in warnings {
                eprintln!("Warning: {warning}");
            }
            let cards = table.to_cards(&table.default_roles(), "\n");
            if cards.is_empty() {
                bail!("no flashcards to generate")
            }
            let options = pdf_flashcards::FlashcardOptions {
                rows,
                columns,
                card_width_mm: card_width_in * 25.4,
                card_height_mm: card_height_in * 25.4,
                duplex: duplex.into(),
                duplex_calibration: DuplexCalibration::from_mm_and_deg(
                    back_offset_x_mm,
                    back_offset_y_mm,
                    back_rotation_deg,
                ),
                ..Default::default()
            };
            options.validate()?;
            pdf_flashcards::generate_pdf(&cards, &options, &output).await?;
            println!(
                "Generated {} flashcards → {}",
                cards.len(),
                output.display()
            );
        }
        Commands::Calibrate(args) => run_calibrate(&args)?,
        Commands::Import {
            source,
            output,
            paper,
            margin_mm,
        } => {
            let mut config = pdf_typeset::TypesetConfig {
                page_size: paper.into(),
                ..Default::default()
            };
            if let Some(margin) = margin_mm {
                config.margin_top_mm = margin;
                config.margin_bottom_mm = margin;
                config.margin_inner_mm = margin;
                config.margin_outer_mm = margin;
            }
            if matches!(
                Path::new(&source)
                    .extension()
                    .and_then(|value| value.to_str())
                    .and_then(pdf_typeset::classify_source_extension),
                Some(pdf_typeset::SourceFileKind::Ebook)
            ) {
                bail!(pdf_typeset::EPUB_TO_PDF_GUIDANCE);
            }
            let imported = pdf_import::fetch(&source)?;
            let document = pdf_typeset::prepare(
                &pdf_typeset::TypesetInput {
                    text: imported.payload.clone(),
                    format: imported.kind,
                },
                &imported,
                &pdf_typeset::ConversionOptions::from_config(&config),
            );
            config.doc_title = document.title.clone().unwrap_or_default();
            config.generate_toc = true;
            let pdf = pdf_typeset::compile_prepared(&document, &config)?;
            pj_storage::write_atomic(&output, &pdf)?;
            println!("Imported {source} → {}", output.display());
        }
        Commands::Impose(args) => run_impose(*args).await?,
    }
    Ok(())
}

async fn run_impose(a: ImposeArgs) -> Result<()> {
    let finish_size = match a.finish_box {
        FinishBoxArg::TrimBox => FinishSizeBasis::ExplicitTrimBox,
        FinishBoxArg::CropBox => FinishSizeBasis::CropBoxOverride,
        FinishBoxArg::MediaBox => FinishSizeBasis::MediaBoxOverride,
        FinishBoxArg::Custom => FinishSizeBasis::Custom(Size::from_mm(
            a.finish_width_mm
                .context("--finish-width-mm is required with custom finish")?,
            a.finish_height_mm
                .context("--finish-height-mm is required with custom finish")?,
        )),
    };
    let scaling = match a.scaling {
        ScalingArg::ActualSize => ScalingPolicy::ActualSize,
        ScalingArg::FitFinish => ScalingPolicy::FitFinish,
        ScalingArg::FillFinish => ScalingPolicy::FillFinish,
        ScalingArg::FitBleed => ScalingPolicy::FitBleed,
        ScalingArg::FillBleed => ScalingPolicy::FillBleed,
        ScalingArg::Custom => ScalingPolicy::Custom {
            x_percent: a.scale_x_percent,
            y_percent: a.scale_y_percent,
        },
    };
    let paper: PaperSize = a.paper.into();
    let (press_sheet_orientation, orientation) = match a.orientation {
        OrientationArg::Auto => (PressSheetOrientationMode::Automatic, Orientation::Portrait),
        OrientationArg::Portrait => (PressSheetOrientationMode::Manual, Orientation::Portrait),
        OrientationArg::Landscape => (PressSheetOrientationMode::Manual, Orientation::Landscape),
    };
    let (w, h) = paper.dimensions_with_orientation(orientation);
    let direction = match a.creep_direction {
        CreepDirectionArg::In => CreepDirection::In,
        CreepDirectionArg::Out => CreepDirection::Out,
    };
    let production = ProductionOptions {
        finish_size,
        scaling,
        alignment: a.alignment.into(),
        bleed: BleedOptions {
            required: Insets::from_mm(
                a.bleed_top_mm,
                a.bleed_bottom_mm,
                a.bleed_inside_mm,
                a.bleed_outside_mm,
            ),
            repair: a.bleed_repair.into(),
            raster_resolution: RasterResolution(a.bleed_ppi),
            accept_insufficient: a.accept_insufficient_bleed,
            crossover: Length::from_mm(a.crossover_mm),
        },
        page_gap: if a.single_cut {
            PageGap::SingleCut
        } else {
            a.page_gap_mm.map_or(PageGap::AutomaticDoubleCut, |mm| {
                PageGap::Custom(Length::from_mm(mm))
            })
        },
        press_sheet: Size::from_mm(f64::from(w), f64::from(h)),
        press_sheet_orientation,
        press_margins: if a.manual_press_margins {
            PressMargins::Manual(Insets::from_mm(
                a.press_margin_top_mm,
                a.press_margin_bottom_mm,
                a.press_margin_left_mm,
                a.press_margin_right_mm,
            ))
        } else {
            PressMargins::Automatic
        },
        output: a.output_plan.into(),
        duplex_flip: a.duplex_flip.into(),
        duplex_calibration: DuplexCalibration::from_mm_and_deg(
            a.back_offset_x_mm,
            a.back_offset_y_mm,
            a.back_rotation_deg,
        ),
        binding: a.binding.into(),
        arrangement: a.arrangement.into(),
        signatures: pdf_impose::SignatureOptions {
            policy: match a.signature_policy.as_str() {
                "pad-to-size" => pdf_impose::SignaturePolicy::PadToSize,
                "short-final" => pdf_impose::SignaturePolicy::ShortFinal,
                _ => pdf_impose::SignaturePolicy::Balanced,
            },
            maximum_sheets: a.sheets_per_signature,
            minimum_sheets: a.minimum_signature_sheets,
            last_signatures: a.balance_last_signatures,
        },
        press_margins_need_review: false,
        source_rotation: a.source_rotation.into(),
        creep: match a.creep {
            CreepArg::None => CreepOptions::None,
            CreepArg::ManualTotal => CreepOptions::ManualTotal {
                total: Length::from_mm(a.total_creep_mm),
                direction,
            },
            CreepArg::CaliperEstimate => CreepOptions::CaliperEstimate {
                caliper: Length::from_mm(a.paper_caliper_mm),
                direction,
            },
        },
        marks: ProductionMarks {
            trim: a.trim_marks,
            bleed: a.bleed_marks,
            fold: a.fold_marks,
            registration: a.registration_marks,
            sewing: a.sewing_marks,
            collation: a.collation_marks,
            weight: Length::from_points(a.mark_weight_pt),
            length: Length::from_mm(a.mark_length_mm),
            gray: a.mark_gray,
            offset: a.mark_offset_mm.map_or(MarkOffset::Automatic, |mm| {
                MarkOffset::Custom(Length::from_mm(mm))
            }),
        },
    };
    let job = ImpositionJobOptions {
        input_files: a.input.clone(),
        production,
        ..Default::default()
    };
    let documents = load_multiple_pdfs(&job.input_files).await?;
    let plan = analyze_imposition(&documents, &job.production)?;
    let gap_name = if job.production.binding.uses_signatures()
        && job.production.arrangement != PageArrangement::Folio
    {
        "fold trim-out gap"
    } else {
        "page gap"
    };
    println!(
        "Preflight: {} source pages, {} physical sheets, {} printer pages, {:.2} mm {gap_name}",
        plan.statistics.source_pages,
        plan.statistics.physical_sheets,
        plan.statistics.printer_pages,
        plan.effective_gap.mm()
    );
    for issue in pdf_impose::group_preflight_issues(&plan.issues) {
        eprintln!(
            "  {:?}{}: {}",
            issue.severity,
            issue.page.map_or(String::new(), |p| format!(" page {p}")),
            issue.message
        );
    }
    if plan.has_blocking_errors() {
        bail!("generation blocked by preflight")
    }
    if a.preflight_only {
        return Ok(());
    }
    for path in
        render_imposition(&plan, &pdf_impose::RenderControl::never_cancelled())?.save(&a.output)?
    {
        println!("Imposed → {}", path.display());
    }
    Ok(())
}

fn run_calibrate(args: &CalibrateArgs) -> Result<()> {
    let sheet = if let (Some(w), Some(h)) = (args.width_mm, args.height_mm) {
        Size::from_mm(w, h)
    } else {
        let paper: PaperSize = args.paper.into();
        let orientation = match args.orientation {
            SheetOrientationArg::Portrait => Orientation::Portrait,
            SheetOrientationArg::Landscape => Orientation::Landscape,
        };
        let (w, h) = paper.dimensions_with_orientation(orientation);
        Size::from_mm(f64::from(w), f64::from(h))
    };
    let calibration = DuplexCalibration::from_mm_and_deg(
        args.back_offset_x_mm,
        args.back_offset_y_mm,
        args.back_rotation_deg,
    );
    let options = CalibrationOptions::new(sheet, args.duplex_flip.into()).with_calibration(calibration);
    save_calibration_pdf(&options, &args.output)?;
    let kind = if calibration.is_zero() {
        "calibration"
    } else {
        "verification"
    };
    println!(
        "Generated duplex {kind} sheet ({:.1} × {:.1} mm, {}) → {}",
        sheet.width.mm(),
        sheet.height.mm(),
        options.flip_axis.label(),
        args.output.display()
    );
    Ok(())
}

fn finite_f64(s: &str) -> std::result::Result<f64, String> {
    let v: f64 = s.parse().map_err(|e| format!("{e}"))?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err("value must be finite".into())
    }
}
fn non_negative_f64(s: &str) -> std::result::Result<f64, String> {
    let v: f64 = s.parse().map_err(|e| format!("{e}"))?;
    if v.is_finite() && v >= 0.0 {
        Ok(v)
    } else {
        Err("value must be finite and non-negative".into())
    }
}
fn positive_f64(s: &str) -> std::result::Result<f64, String> {
    let v = non_negative_f64(s)?;
    if v > 0.0 {
        Ok(v)
    } else {
        Err("value must be positive".into())
    }
}
fn positive_f32(s: &str) -> std::result::Result<f32, String> {
    let v: f32 = s.parse().map_err(|e| format!("{e}"))?;
    if v.is_finite() && v > 0.0 {
        Ok(v)
    } else {
        Err("value must be finite and positive".into())
    }
}
fn gray_f64(s: &str) -> std::result::Result<f64, String> {
    let v = non_negative_f64(s)?;
    if v <= 1.0 {
        Ok(v)
    } else {
        Err("gray must be between 0 and 1".into())
    }
}

impl From<BindingArg> for BindingType {
    fn from(v: BindingArg) -> Self {
        match v {
            BindingArg::SaddleStitch => Self::SaddleStitch,
            BindingArg::SewnCase => Self::SewnCase,
            BindingArg::GatheredPerfect => Self::GatheredPerfect,
            BindingArg::LoosePerfect => Self::LoosePerfect,
            BindingArg::SideStitch => Self::SideStitch,
            BindingArg::SpiralCoil => Self::SpiralCoil,
        }
    }
}
impl From<ArrangementArg> for PageArrangement {
    fn from(v: ArrangementArg) -> Self {
        match v {
            ArrangementArg::Folio => Self::Folio,
            ArrangementArg::Quarto => Self::Quarto,
            ArrangementArg::Octavo => Self::Octavo,
        }
    }
}
impl From<PaperArg> for PaperSize {
    fn from(v: PaperArg) -> Self {
        match v {
            PaperArg::A2 => Self::A2,
            PaperArg::A3Nobi => Self::A3Nobi,
            PaperArg::A3 => Self::A3,
            PaperArg::A4 => Self::A4,
            PaperArg::A5 => Self::A5,
            PaperArg::A6 => Self::A6,
            PaperArg::Sra2 => Self::Sra2,
            PaperArg::Sra3 => Self::Sra3,
            PaperArg::Sra4 => Self::Sra4,
            PaperArg::B3 => Self::B3,
            PaperArg::B4 => Self::B4,
            PaperArg::B5 => Self::B5,
            PaperArg::JisB3 => Self::JisB3,
            PaperArg::JisB4 => Self::JisB4,
            PaperArg::JisB5 => Self::JisB5,
            PaperArg::Letter => Self::Letter,
            PaperArg::Legal => Self::Legal,
            PaperArg::Tabloid => Self::Tabloid,
            PaperArg::TwelveByEighteen => Self::TwelveByEighteen,
            PaperArg::SuperB => Self::SuperB,
        }
    }
}
impl From<AlignmentArg> for PageAlignment {
    fn from(v: AlignmentArg) -> Self {
        match v {
            AlignmentArg::TopLeft => Self::TopLeft,
            AlignmentArg::Top => Self::Top,
            AlignmentArg::TopRight => Self::TopRight,
            AlignmentArg::Left => Self::Left,
            AlignmentArg::Center => Self::Center,
            AlignmentArg::Right => Self::Right,
            AlignmentArg::BottomLeft => Self::BottomLeft,
            AlignmentArg::Bottom => Self::Bottom,
            AlignmentArg::BottomRight => Self::BottomRight,
        }
    }
}
impl From<BleedRepairArg> for BleedRepair {
    fn from(v: BleedRepairArg) -> Self {
        match v {
            BleedRepairArg::None => Self::None,
            BleedRepairArg::VectorMirror => Self::VectorMirror,
            BleedRepairArg::RasterMirror => Self::RasterMirror,
            BleedRepairArg::RasterRepeatEdge => Self::RasterRepeatEdge,
        }
    }
}
impl From<OutputArg> for OutputPlan {
    fn from(v: OutputArg) -> Self {
        match v {
            OutputArg::DuplexInterleaved => Self::DuplexInterleaved,
            OutputArg::SeparateFrontBack => Self::SeparateFrontBack,
            OutputArg::Simplex => Self::Simplex,
        }
    }
}
impl From<DuplexArg> for pdf_flashcards::Duplex {
    fn from(v: DuplexArg) -> Self {
        match v {
            DuplexArg::LongEdge => Self::LongEdge,
            DuplexArg::ShortEdge => Self::ShortEdge,
            DuplexArg::OneSided => Self::OneSided,
        }
    }
}
impl From<FlipArg> for FlipAxis {
    fn from(v: FlipArg) -> Self {
        match v {
            FlipArg::LongEdge => Self::LongEdge,
            FlipArg::ShortEdge => Self::ShortEdge,
        }
    }
}
impl From<RotationArg> for Rotation {
    fn from(v: RotationArg) -> Self {
        match v {
            RotationArg::None => Self::None,
            RotationArg::Cw90 => Self::Clockwise90,
            RotationArg::Cw180 => Self::Clockwise180,
            RotationArg::Cw270 => Self::Clockwise270,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory as _;

    #[test]
    fn clap_command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn numeric_arg_validators_reject_invalid_values() {
        assert!(positive_f64("0").is_err());
        assert!(positive_f64("-1.5").is_err());
        assert!(positive_f64("NaN").is_err());
        assert!(positive_f64("3.5").is_ok());

        assert!(non_negative_f64("-0.1").is_err());
        assert!(non_negative_f64("0").is_ok());

        assert!(gray_f64("-0.1").is_err());
        assert!(gray_f64("1.1").is_err());
        assert!(gray_f64("0.5").is_ok());
    }
}
