//! Duplex print alignment calibration and verification sheet generator.
//!
//! Generates a two-page vector PDF (Front + Back) sized to the operator's press
//! sheet and physical duplex flip edge:
//!
//! - **Page 1 (Front):** center and corner target crosshairs, a 100 mm (or
//!   50 mm on small stock) scale-check bar to catch driver "Fit to Page"
//!   scaling, and a dashed flip-edge indicator.
//! - **Page 2 (Back):** numbered millimetre grids positioned at the exact
//!   mirrored front target coordinates, shifted by [`DuplexCalibration`].
//!   Reading where the front crosshair appears on the back grid yields the
//!   exact `(X, Y)` correction in millimetres with no sign inversion.

use std::fmt::Write as _;
use std::path::Path;

use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use pdf_units::{DuplexCalibration, FlipAxis, Length, Point, Size};
use thiserror::Error;

/// Default inset from sheet edges for the 4 corner targets (safely inside
/// typical printer non-printable margins).
pub const DEFAULT_CORNER_INSET_MM: f64 = 18.0;

/// Default half-range of the centre measurement grid (`-10..=+10 mm`).
pub const DEFAULT_GRID_RANGE_MM: u8 = 10;

/// Half-range of each corner mini-grid (`-5..=+5 mm`).
const CORNER_GRID_RANGE_MM: i32 = 5;

/// Errors produced when validating or emitting a calibration sheet.
#[derive(Debug, Error)]
pub enum CalibrationError {
    #[error("invalid calibration configuration: {0}")]
    InvalidConfig(String),
    #[error("PDF error: {0}")]
    Pdf(#[from] lopdf::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, CalibrationError>;

/// Configuration for generating a two-page duplex calibration or verification
/// sheet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationOptions {
    /// Physical sheet dimensions (width × height, honoring orientation).
    pub sheet: Size,
    /// Physical edge around which the printer flips the sheet.
    pub flip_axis: FlipAxis,
    /// Back-face offset applied to the back page. Leave at
    /// [`DuplexCalibration::ZERO`] for an initial calibration sheet, or set to
    /// the measured offset to print a verification sheet.
    pub calibration: DuplexCalibration,
    /// Inset from the sheet edges for the 4 corner diagnostic targets.
    pub corner_inset: Length,
    /// Half-range (in mm) of the centre measurement grid (`-range..=+range`).
    pub grid_range_mm: u8,
}

impl CalibrationOptions {
    pub fn new(sheet: Size, flip_axis: FlipAxis) -> Self {
        Self {
            sheet,
            flip_axis,
            calibration: DuplexCalibration::ZERO,
            corner_inset: Length::from_mm(DEFAULT_CORNER_INSET_MM),
            grid_range_mm: DEFAULT_GRID_RANGE_MM,
        }
    }

    #[must_use]
    pub const fn with_calibration(mut self, calibration: DuplexCalibration) -> Self {
        self.calibration = calibration;
        self
    }

    /// Suggested filename for saving this calibration or verification sheet.
    pub fn default_filename(&self) -> String {
        let kind = if self.calibration.is_zero() {
            "calibration"
        } else {
            "verification"
        };
        let flip = match self.flip_axis {
            FlipAxis::LongEdge => "long-edge",
            FlipAxis::ShortEdge => "short-edge",
        };
        let w = self.sheet.width.mm().round() as i64;
        let h = self.sheet.height.mm().round() as i64;
        format!("duplex-{kind}-{w}x{h}mm-{flip}.pdf")
    }

    /// Vertical distance (in mm) between the top and bottom corner targets on
    /// this calibration sheet, used to convert top/bottom X drift into a skew
    /// rotation angle.
    pub fn corner_vertical_span_mm(&self) -> f64 {
        let inset_mm = effective_corner_inset(self).mm();
        (self.sheet.height.mm() - 2.0 * inset_mm).max(1.0)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.sheet.is_valid() {
            return Err(CalibrationError::InvalidConfig(
                "sheet dimensions must be positive and finite".into(),
            ));
        }
        if self.sheet.width.mm() < 50.0 || self.sheet.height.mm() < 50.0 {
            return Err(CalibrationError::InvalidConfig(
                "sheet must be at least 50 x 50 mm".into(),
            ));
        }
        if !self.calibration.is_finite() {
            return Err(CalibrationError::InvalidConfig(
                "calibration offsets must be finite".into(),
            ));
        }
        if !self.corner_inset.is_finite() || self.corner_inset.mm() < 5.0 {
            return Err(CalibrationError::InvalidConfig(
                "corner inset must be at least 5 mm".into(),
            ));
        }
        if self.grid_range_mm < 2 || self.grid_range_mm > 30 {
            return Err(CalibrationError::InvalidConfig(
                "grid range must be between 2 and 30 mm".into(),
            ));
        }
        Ok(())
    }
}

/// Generate the two-page duplex calibration PDF as an in-memory `lopdf::Document`.
pub fn generate_calibration_pdf(options: &CalibrationOptions) -> Result<Document> {
    options.validate()?;

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let font_regular_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let font_bold_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica-Bold",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => font_regular_id,
            "F2" => font_bold_id,
        },
    });

    let front_stream = render_front_page(options);
    let back_stream = render_back_page(options);

    let front_id = add_page(
        &mut doc,
        pages_id,
        resources_id,
        front_stream,
        options.sheet,
    );
    let back_id = add_page(&mut doc, pages_id, resources_id, back_stream, options.sheet);

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(front_id), Object::Reference(back_id)],
            "Count" => 2,
        }),
    );

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    Ok(doc)
}

/// Generate the two-page duplex calibration PDF and serialize it to bytes.
pub fn generate_calibration_pdf_bytes(options: &CalibrationOptions) -> Result<Vec<u8>> {
    let mut doc = generate_calibration_pdf(options)?;
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)?;
    Ok(bytes)
}

/// Generate the two-page duplex calibration PDF and atomically write it to `path`.
pub fn save_calibration_pdf(options: &CalibrationOptions, path: &Path) -> Result<()> {
    let bytes = generate_calibration_pdf_bytes(options)?;
    pj_storage::write_atomic(path, &bytes)?;
    Ok(())
}

fn add_page(
    doc: &mut Document,
    pages_id: lopdf::ObjectId,
    resources_id: lopdf::ObjectId,
    content: String,
    sheet: Size,
) -> lopdf::ObjectId {
    let content_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let w = sheet.width.points();
    let h = sheet.height.points();
    doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.0.into(), 0.0.into(), w.into(), h.into()],
        "Resources" => resources_id,
        "Contents" => content_id,
    })
}

fn center_point(sheet: Size) -> Point {
    Point::new(sheet.width * 0.5, sheet.height * 0.5)
}

fn effective_corner_inset(options: &CalibrationOptions) -> Length {
    let min_dim = options.sheet.width.mm().min(options.sheet.height.mm());
    let max_inset = (min_dim * 0.25).max(8.0);
    Length::from_mm(options.corner_inset.mm().min(max_inset))
}

fn corner_targets(options: &CalibrationOptions) -> [(&'static str, Point); 4] {
    let inset = effective_corner_inset(options);
    let w = options.sheet.width;
    let h = options.sheet.height;
    [
        ("BL", Point::new(inset, inset)),
        ("BR", Point::new(w - inset, inset)),
        ("TL", Point::new(inset, h - inset)),
        ("TR", Point::new(w - inset, h - inset)),
    ]
}

fn effective_grid_range_mm(options: &CalibrationOptions) -> i32 {
    let min_dim = options.sheet.width.mm().min(options.sheet.height.mm());
    let max_range = ((min_dim * 0.15).floor() as i32).max(2);
    i32::from(options.grid_range_mm).min(max_range)
}

fn render_front_page(options: &CalibrationOptions) -> String {
    let mut ops = String::with_capacity(4096);
    let w = options.sheet.width;
    let h = options.sheet.height;
    let center = center_point(options.sheet);
    let inset = effective_corner_inset(options);
    let is_verification = !options.calibration.is_zero();

    // Header block (placed below top corner targets or centered between them).
    let header_y = h - inset - Length::from_mm(4.0);
    let title = if is_verification {
        "PRINT JUNK - DUPLEX VERIFICATION SHEET (FRONT)"
    } else {
        "PRINT JUNK - DUPLEX CALIBRATION SHEET (FRONT)"
    };
    draw_text_centered(&mut ops, "F2", 10.5, center.x, header_y, title);

    let subtitle = format!(
        "Sheet: {:.1} x {:.1} mm | Flip: {} | Print at 100% (Actual Size)",
        w.mm(),
        h.mm(),
        options.flip_axis.label()
    );
    draw_text_centered(
        &mut ops,
        "F1",
        8.0,
        center.x,
        header_y - Length::from_mm(4.5),
        &subtitle,
    );

    if is_verification {
        let applied = format!(
            "Applied back calibration: X {:+.2} mm, Y {:+.2} mm, Rot {:+.2} deg (crosshair should land on 0, 0)",
            options.calibration.back_offset_x.mm(),
            options.calibration.back_offset_y.mm(),
            options.calibration.back_rotation_deg,
        );
        draw_text_centered(
            &mut ops,
            "F2",
            7.5,
            center.x,
            header_y - Length::from_mm(8.5),
            &applied,
        );
    }

    // Top orientation indicator.
    draw_text_centered(
        &mut ops,
        "F2",
        8.0,
        center.x,
        h - Length::from_mm(9.0),
        "^ TOP EDGE (FRONT) ^",
    );

    // Flip-edge indicator along the physical fold/flip edge.
    draw_flip_edge_indicator(&mut ops, options);

    // Centre target crosshair (pin-prick + backlight friendly).
    draw_front_target(&mut ops, center, Length::from_mm(12.0), Some("CENTER"));

    // 4 corner targets for detecting scale or skew errors.
    for (label, pt) in corner_targets(options) {
        draw_front_target(&mut ops, pt, Length::from_mm(7.0), Some(label));
    }

    // Parallel-pair skew gauge (dashed vertical front reference lines).
    if let Some(gauge) = skew_gauge_layout(options) {
        draw_front_skew_gauge(&mut ops, options, &gauge);
    }

    // Scale verification bar near bottom-center.
    let bar_mm = if w.mm() >= 145.0 { 100 } else { 50 };
    let bar_y = inset + Length::from_mm(14.0);
    draw_scale_bar(&mut ops, center.x, bar_y, bar_mm);

    // Concise 3-step instructions above the bottom margin.
    let inst_y = inset + Length::from_mm(6.0);
    draw_text_centered(
        &mut ops,
        "F1",
        7.0,
        center.x,
        inst_y,
        "1. Print 2-sided at 100% (no Fit to Page) using the flip edge shown above.",
    );
    draw_text_centered(
        &mut ops,
        "F1",
        7.0,
        center.x,
        inst_y - Length::from_mm(3.4),
        "2. Look at the BACK against a light (or prick a pin through FRONT CENTER and flip over).",
    );
    draw_text_centered(
        &mut ops,
        "F1",
        7.0,
        center.x,
        inst_y - Length::from_mm(6.8),
        "3. Read (X, Y) mm where the front mark lands on the back grid and enter those exact values.",
    );

    ops
}

fn render_back_page(options: &CalibrationOptions) -> String {
    let mut ops = String::with_capacity(8192);
    let w = options.sheet.width;
    let h = options.sheet.height;
    let sheet_center = center_point(options.sheet);
    let inset = effective_corner_inset(options);
    let is_verification = !options.calibration.is_zero();

    // Header on the back side (unshifted so header stays safely inside margins).
    let header_y = h - inset - Length::from_mm(4.0);
    let title = if is_verification {
        "BACK SIDE - VERIFY FRONT CROSSHAIR LANDS AT (0, 0)"
    } else {
        "BACK SIDE - READ (X, Y) OFFSET FROM THIS SIDE"
    };
    draw_text_centered(&mut ops, "F2", 10.0, sheet_center.x, header_y, title);

    let sub = format!(
        "Sheet: {:.1} x {:.1} mm | Flip: {} | Back: X {:+.2} mm, Y {:+.2} mm, Rot {:+.2} deg",
        w.mm(),
        h.mm(),
        options.flip_axis.label(),
        options.calibration.back_offset_x.mm(),
        options.calibration.back_offset_y.mm(),
        options.calibration.back_rotation_deg,
    );
    draw_text_centered(
        &mut ops,
        "F1",
        7.5,
        sheet_center.x,
        header_y - Length::from_mm(4.2),
        &sub,
    );

    // Apply the exact back-face rigid transform (rotation about sheet centre +
    // translation) to all measurement grids so verification sheets match
    // production output identically.
    let tx = options.calibration.back_page_transform(options.sheet);
    let _ = writeln!(
        ops,
        "q {:.6} {:.6} {:.6} {:.6} {:.4} {:.4} cm",
        tx.a, tx.b, tx.c, tx.d, tx.e, tx.f
    );

    // Centre numbered millimetre grid at mirrored position.
    let back_center = options.flip_axis.mirror_point(options.sheet, sheet_center);
    let range_mm = effective_grid_range_mm(options);
    draw_back_grid(&mut ops, back_center, range_mm, true, None);

    // 4 corner mini-grids at mirrored positions.
    for (label, front_pt) in corner_targets(options) {
        let back_pt = options.flip_axis.mirror_point(options.sheet, front_pt);
        draw_back_grid(&mut ops, back_pt, CORNER_GRID_RANGE_MM, false, Some(label));
    }

    // Parallel-pair skew gauge (solid angled back lines labeled in degrees).
    if let Some(gauge) = skew_gauge_layout(options) {
        draw_back_skew_gauge(&mut ops, &gauge);
    }

    let _ = writeln!(ops, "Q");

    // Bottom diagnostic legend.
    let note_y = inset + Length::from_mm(4.0);
    draw_text_centered(
        &mut ops,
        "F1",
        7.0,
        sheet_center.x,
        note_y,
        "Read X (+right / -left) and Y (+up / -down) where the FRONT crosshair appears on the centre grid.",
    );
    let corner_note = format!(
        "Skew: find the parallel front/back pair on the SKEW GAUGE (or use corner X readings; Y span {:.1} mm).",
        options.corner_vertical_span_mm(),
    );
    draw_text_centered(
        &mut ops,
        "F1",
        7.0,
        sheet_center.x,
        note_y - Length::from_mm(3.4),
        &corner_note,
    );

    ops
}

fn draw_flip_edge_indicator(ops: &mut String, options: &CalibrationOptions) {
    let w = options.sheet.width;
    let h = options.sheet.height;
    let margin = Length::from_mm(5.0);
    let label = format!("FLIP EDGE ({})", options.flip_axis.label().to_uppercase());

    if options.flip_axis.mirrors_horizontally(options.sheet) {
        // Vertical flip axis → draw dashed line along left edge.
        let x = margin;
        let y0 = Length::from_mm(25.0);
        let y1 = h - Length::from_mm(25.0);
        let _ = writeln!(ops, "q 0.5 G 0.6 w [4 3] 0 d");
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S Q",
            x.points(),
            y0.points(),
            x.points(),
            y1.points()
        );
        // Rotated label along the left edge.
        let mid_y = (h * 0.5).points();
        let text_x = (margin + Length::from_mm(3.2)).points();
        let _ = writeln!(
            ops,
            "q 0.35 g BT /F2 7.0 Tf 0 1 -1 0 {text_x:.3} {:.3} Tm ({}) Tj ET Q",
            mid_y - 38.0,
            pdf_escape(&label)
        );
    } else {
        // Horizontal flip axis → draw dashed line along top edge.
        let y = h - margin;
        let x0 = Length::from_mm(25.0);
        let x1 = w - Length::from_mm(25.0);
        let _ = writeln!(ops, "q 0.5 G 0.6 w [4 3] 0 d");
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S Q",
            x0.points(),
            y.points(),
            x1.points(),
            y.points()
        );
        draw_text_centered(
            ops,
            "F2",
            7.0,
            w * 0.5,
            h - margin - Length::from_mm(3.2),
            &label,
        );
    }
}

fn draw_front_target(ops: &mut String, center: Point, arm: Length, label: Option<&str>) {
    let cx = center.x.points();
    let cy = center.y.points();
    let a = arm.points();
    let r = Length::from_mm(1.5).points();
    let dot_r = Length::from_mm(0.35).points();

    let _ = writeln!(ops, "q 0 G 0 g 0.35 w");
    // Crosshair arms.
    let _ = writeln!(ops, "{:.3} {:.3} m {:.3} {:.3} l S", cx - a, cy, cx + a, cy);
    let _ = writeln!(ops, "{:.3} {:.3} m {:.3} {:.3} l S", cx, cy - a, cx, cy + a);
    // Open circle around centre (4 cubic Bézier segments).
    draw_circle(ops, cx, cy, r, false);
    // Pin-prick centre dot.
    draw_circle(ops, cx, cy, dot_r, true);
    let _ = writeln!(ops, "Q");

    if let Some(text) = label {
        draw_text_left(
            ops,
            "F2",
            6.5,
            center.x + Length::from_mm(2.2),
            center.y + Length::from_mm(2.2),
            text,
        );
    }
}

fn draw_back_grid(
    ops: &mut String,
    center: Point,
    range_mm: i32,
    detailed: bool,
    corner_label: Option<&str>,
) {
    let cx = center.x.points();
    let cy = center.y.points();
    let extent = Length::from_mm(f64::from(range_mm)).points();

    // Fine 1 mm grid lines.
    let _ = writeln!(ops, "q 0.72 G 0.2 w");
    for mm in -range_mm..=range_mm {
        if mm == 0 || mm % 5 == 0 {
            continue;
        }
        let d = Length::from_mm(f64::from(mm)).points();
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S",
            cx + d,
            cy - extent,
            cx + d,
            cy + extent
        );
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S",
            cx - extent,
            cy + d,
            cx + extent,
            cy + d
        );
    }
    let _ = writeln!(ops, "Q");

    // 5 mm major grid lines.
    let _ = writeln!(ops, "q 0.35 G 0.4 w");
    for mm in -range_mm..=range_mm {
        if mm == 0 || mm % 5 != 0 {
            continue;
        }
        let d = Length::from_mm(f64::from(mm)).points();
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S",
            cx + d,
            cy - extent,
            cx + d,
            cy + extent
        );
        let _ = writeln!(
            ops,
            "{:.3} {:.3} m {:.3} {:.3} l S",
            cx - extent,
            cy + d,
            cx + extent,
            cy + d
        );
    }
    let _ = writeln!(ops, "Q");

    // Main X and Y axes (0 mm) with 0.5 mm half-ticks on the detailed centre grid.
    let _ = writeln!(ops, "q 0 G 0.65 w");
    let _ = writeln!(
        ops,
        "{:.3} {:.3} m {:.3} {:.3} l S",
        cx - extent,
        cy,
        cx + extent,
        cy
    );
    let _ = writeln!(
        ops,
        "{:.3} {:.3} m {:.3} {:.3} l S",
        cx,
        cy - extent,
        cx,
        cy + extent
    );
    if detailed {
        let half_tick = Length::from_mm(0.8).points();
        let _ = writeln!(ops, "0.25 w");
        for mm in -range_mm..range_mm {
            let d = Length::from_mm(f64::from(mm) + 0.5).points();
            let _ = writeln!(
                ops,
                "{:.3} {:.3} m {:.3} {:.3} l S",
                cx + d,
                cy - half_tick,
                cx + d,
                cy + half_tick
            );
            let _ = writeln!(
                ops,
                "{:.3} {:.3} m {:.3} {:.3} l S",
                cx - half_tick,
                cy + d,
                cx + half_tick,
                cy + d
            );
        }
    }
    let _ = writeln!(ops, "Q");

    if detailed {
        // Axis direction labels.
        draw_text_left(
            ops,
            "F2",
            7.5,
            center.x + Length::from_mm(f64::from(range_mm) + 1.8),
            center.y - Length::from_mm(0.9),
            "+X",
        );
        draw_text_right(
            ops,
            "F2",
            7.5,
            center.x - Length::from_mm(f64::from(range_mm) + 1.8),
            center.y - Length::from_mm(0.9),
            "-X",
        );
        draw_text_centered(
            ops,
            "F2",
            7.5,
            center.x,
            center.y + Length::from_mm(f64::from(range_mm) + 2.2),
            "+Y",
        );
        draw_text_centered(
            ops,
            "F2",
            7.5,
            center.x,
            center.y - Length::from_mm(f64::from(range_mm) + 4.0),
            "-Y",
        );

        // Numeric tick labels at multiples of 5 mm.
        for mm in (-range_mm..=range_mm).step_by(5) {
            if mm == 0 {
                continue;
            }
            let lbl = format!("{mm:+}");
            draw_text_centered(
                ops,
                "F1",
                6.0,
                center.x + Length::from_mm(f64::from(mm)),
                center.y - Length::from_mm(f64::from(range_mm) + 2.4),
                &lbl,
            );
            draw_text_left(
                ops,
                "F1",
                6.0,
                center.x + Length::from_mm(f64::from(range_mm) + 1.0),
                center.y + Length::from_mm(f64::from(mm) - 0.8),
                &lbl,
            );
        }
    } else if let Some(label) = corner_label {
        draw_text_centered(
            ops,
            "F2",
            6.0,
            center.x,
            center.y + Length::from_mm(f64::from(range_mm) + 1.6),
            label,
        );
    }
}

struct SkewGaugeLayout {
    /// Centre-X of the leftmost back-side gauge line.
    back_start_x: Length,
    /// Horizontal spacing between adjacent gauge lines.
    spacing: Length,
    /// Vertical midpoint of the gauge lines (in back-page coordinates).
    center_y: Length,
    /// Total vertical length of each gauge line.
    height: Length,
    /// Angles in tenths of a degree (e.g. `-10..=10` step 2 → `-1.0°..=+1.0°`).
    angles_tenths: Vec<i32>,
}

fn skew_gauge_layout(options: &CalibrationOptions) -> Option<SkewGaugeLayout> {
    let w = options.sheet.width.mm();
    let h = options.sheet.height.mm();
    let inset = effective_corner_inset(options).mm();
    let range = f64::from(effective_grid_range_mm(options));

    // Prefer a tall side band to the right of the centre grid when the sheet is
    // wide enough (Letter, A4, A3, 302x430, landscape stock, etc.).
    let side_left = w * 0.5 + range + 10.0;
    let side_right = w - inset - 8.0;
    let side_width = side_right - side_left;
    let side_bottom = inset + 15.0;
    let side_top = h - inset - 18.0;
    let side_height = side_top - side_bottom;

    if side_width >= 44.0 && side_height >= 60.0 {
        let angles_tenths: Vec<i32> = (-10..=10).step_by(2).collect();
        let count = angles_tenths.len();
        let spacing_mm = (side_width / (count - 1) as f64).clamp(4.4, 7.0);
        let total_w = spacing_mm * (count - 1) as f64;
        let start_x = side_left + (side_width - total_w) * 0.5;
        return Some(SkewGaugeLayout {
            back_start_x: Length::from_mm(start_x),
            spacing: Length::from_mm(spacing_mm),
            center_y: Length::from_mm(f64::midpoint(side_bottom, side_top)),
            height: Length::from_mm(side_height),
            angles_tenths,
        });
    }

    // Compact fallback for narrow sheets (e.g. A5/A6 portrait): place above the
    // centre grid, below the header.
    let top_bottom = h * 0.5 + range + 12.0;
    let top_top = h - inset - 16.0;
    let top_height = top_top - top_bottom;
    if top_height >= 30.0 && w >= 85.0 {
        let angles_tenths: Vec<i32> = (-6..=6).step_by(2).collect();
        let count = angles_tenths.len();
        let spacing_mm = 5.0;
        let total_w = spacing_mm * (count - 1) as f64;
        let start_x = w * 0.5 - total_w * 0.5;
        return Some(SkewGaugeLayout {
            back_start_x: Length::from_mm(start_x),
            spacing: Length::from_mm(spacing_mm),
            center_y: Length::from_mm(f64::midpoint(top_bottom, top_top)),
            height: Length::from_mm(top_height),
            angles_tenths,
        });
    }

    None
}

fn draw_front_skew_gauge(ops: &mut String, options: &CalibrationOptions, gauge: &SkewGaugeLayout) {
    let half_h = gauge.height * 0.5;
    let _ = writeln!(ops, "q 0 G 0.35 w [4 2] 0 d");
    for i in 0..gauge.angles_tenths.len() {
        let back_center = Point::new(
            gauge.back_start_x + gauge.spacing * (i as f64),
            gauge.center_y,
        );
        let front_center = options.flip_axis.mirror_point(options.sheet, back_center);
        let x = front_center.x.points();
        let y0 = (front_center.y - half_h).points();
        let y1 = (front_center.y + half_h).points();
        let _ = writeln!(ops, "{x:.3} {y0:.3} m {x:.3} {y1:.3} l S");
    }
    let _ = writeln!(ops, "Q");
}

fn draw_back_skew_gauge(ops: &mut String, gauge: &SkewGaugeLayout) {
    let half_h = gauge.height.points() * 0.5;
    let count = gauge.angles_tenths.len();
    let gauge_center_x = gauge.back_start_x + gauge.spacing * ((count - 1) as f64 * 0.5);
    let top_y = gauge.center_y + gauge.height * 0.5;
    let bot_y = gauge.center_y - gauge.height * 0.5;

    draw_text_centered(
        ops,
        "F2",
        6.2,
        gauge_center_x,
        top_y + Length::from_mm(2.2),
        "SKEW GAUGE (deg) - find parallel pair",
    );

    for (i, &tenths) in gauge.angles_tenths.iter().enumerate() {
        let deg = f64::from(tenths) * 0.1;
        let rad = deg.to_radians();
        let (sin_a, cos_a) = rad.sin_cos();
        let cx = (gauge.back_start_x + gauge.spacing * (i as f64)).points();
        let cy = gauge.center_y.points();

        // Rotate vertical segment (0, ±half_h) CCW by `deg`:
        // top = (-half_h * sin, +half_h * cos), bot = (+half_h * sin, -half_h * cos).
        let x_top = cx - half_h * sin_a;
        let y_top = cy + half_h * cos_a;
        let x_bot = cx + half_h * sin_a;
        let y_bot = cy - half_h * cos_a;

        let width = if tenths == 0 { 0.5 } else { 0.25 };
        let _ = writeln!(
            ops,
            "q 0 G {width:.2} w {x_bot:.3} {y_bot:.3} m {x_top:.3} {y_top:.3} l S Q"
        );

        let label = if tenths == 0 {
            "0".to_string()
        } else {
            format!("{deg:+.1}")
        };
        let font = if tenths == 0 { "F2" } else { "F1" };
        // Stagger odd/even labels slightly so adjacent numbers stay legible on
        // narrow spacing.
        let y_offset = if i % 2 == 0 { 2.8 } else { 5.2 };
        draw_text_centered(
            ops,
            font,
            5.0,
            Length::from_points(x_bot),
            bot_y - Length::from_mm(y_offset),
            &label,
        );
    }
}

fn draw_scale_bar(ops: &mut String, center_x: Length, y: Length, length_mm: i32) {
    let half = Length::from_mm(f64::from(length_mm) * 0.5);
    let x0 = (center_x - half).points();
    let x1 = (center_x + half).points();
    let yp = y.points();

    let _ = writeln!(ops, "q 0 G 0.5 w");
    let _ = writeln!(ops, "{x0:.3} {yp:.3} m {x1:.3} {yp:.3} l S");
    for mm in (0..=length_mm).step_by(5) {
        let tx = x0 + Length::from_mm(f64::from(mm)).points();
        let tick = if mm % 10 == 0 {
            Length::from_mm(2.8).points()
        } else {
            Length::from_mm(1.5).points()
        };
        let _ = writeln!(ops, "{tx:.3} {yp:.3} m {tx:.3} {:.3} l S", yp + tick);
    }
    let _ = writeln!(ops, "Q");

    let label = format!(
        "SCALE CHECK: {length_mm} mm (measure with ruler - if shorter, disable Fit to Page)"
    );
    draw_text_centered(ops, "F1", 6.8, center_x, y + Length::from_mm(4.2), &label);
}

fn draw_circle(ops: &mut String, cx: f64, cy: f64, r: f64, fill: bool) {
    // Standard 4-segment cubic Bézier circle approximation (k = 4*(sqrt(2)-1)/3).
    const KAPPA: f64 = 0.552_284_749_8;
    let k = r * KAPPA;
    let _ = writeln!(ops, "{:.3} {:.3} m", cx + r, cy);
    let _ = writeln!(
        ops,
        "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c",
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cx,
        cy + r
    );
    let _ = writeln!(
        ops,
        "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c",
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cy
    );
    let _ = writeln!(
        ops,
        "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c",
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cx,
        cy - r
    );
    let _ = writeln!(
        ops,
        "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c {}",
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
        cy,
        if fill { "f" } else { "S" }
    );
}

fn approx_text_width_pt(text: &str, font_size_pt: f64) -> f64 {
    text.len() as f64 * font_size_pt * 0.52
}

fn draw_text_left(
    ops: &mut String,
    font: &str,
    size_pt: f64,
    x: Length,
    y: Length,
    text: &str,
) {
    let _ = writeln!(
        ops,
        "q 0 g BT /{font} {size_pt:.2} Tf {:.3} {:.3} Td ({}) Tj ET Q",
        x.points(),
        y.points(),
        pdf_escape(text)
    );
}

fn draw_text_centered(
    ops: &mut String,
    font: &str,
    size_pt: f64,
    center_x: Length,
    y: Length,
    text: &str,
) {
    let width = approx_text_width_pt(text, size_pt);
    let x = Length::from_points(center_x.points() - width * 0.5);
    draw_text_left(ops, font, size_pt, x, y, text);
}

fn draw_text_right(
    ops: &mut String,
    font: &str,
    size_pt: f64,
    right_x: Length,
    y: Length,
    text: &str,
) {
    let width = approx_text_width_pt(text, size_pt);
    let x = Length::from_points(right_x.points() - width);
    draw_text_left(ops, font, size_pt, x, y, text);
}

fn pdf_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_units::{Orientation, PaperSize};

    #[test]
    fn generates_valid_two_page_pdf_for_all_flip_and_orientation_combos() {
        for orientation in [Orientation::Portrait, Orientation::Landscape] {
            let (w, h) = PaperSize::A4.dimensions_with_orientation(orientation);
            let sheet = Size::from_mm(f64::from(w), f64::from(h));
            for flip_axis in [FlipAxis::LongEdge, FlipAxis::ShortEdge] {
                let opts = CalibrationOptions::new(sheet, flip_axis);
                let bytes = generate_calibration_pdf_bytes(&opts).expect("generates PDF bytes");
                let parsed = Document::load_mem(&bytes).expect("valid PDF output");
                assert_eq!(parsed.get_pages().len(), 2);
            }
        }
    }

    #[test]
    fn verification_sheet_shifts_back_grid_and_updates_filename() {
        let sheet = Size::from_mm(210.0, 297.0);
        let cal = DuplexCalibration::from_mm_and_deg(2.0, -1.5, -0.35);
        let opts = CalibrationOptions::new(sheet, FlipAxis::LongEdge).with_calibration(cal);
        assert!(opts.default_filename().contains("verification"));
        assert!(opts.default_filename().contains("210x297mm"));
        assert!(opts.default_filename().contains("long-edge"));

        let doc = generate_calibration_pdf(&opts).expect("generates verification PDF");
        let pages = doc.get_pages();
        let back_id = *pages.get(&2).expect("back page exists");
        let content = doc.get_page_content(back_id).expect("back page content");
        let text = String::from_utf8_lossy(&content);
        assert!(text.contains("VERIFY FRONT CROSSHAIR"));
        assert!(text.contains("+2.00 mm"));
        assert!(text.contains("-1.50 mm"));
        assert!(text.contains("-0.35 deg"));
        assert!(text.contains("SKEW GAUGE"));
        assert!(text.contains(" cm\n"));
    }

    #[test]
    fn rejects_invalid_sheet_dimensions() {
        let tiny = CalibrationOptions::new(Size::from_mm(20.0, 20.0), FlipAxis::LongEdge);
        assert!(generate_calibration_pdf(&tiny).is_err());

        let nan_cal = CalibrationOptions::new(Size::from_mm(210.0, 297.0), FlipAxis::LongEdge)
            .with_calibration(DuplexCalibration::from_mm(f64::NAN, 0.0));
        assert!(generate_calibration_pdf(&nan_cal).is_err());
    }

    #[test]
    fn saves_calibration_pdf_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cal.pdf");
        let opts = CalibrationOptions::new(Size::from_mm(215.9, 279.4), FlipAxis::ShortEdge);
        save_calibration_pdf(&opts, &path).expect("saves PDF");
        let doc = Document::load(&path).expect("loads saved PDF");
        assert_eq!(doc.get_pages().len(), 2);
    }
}
