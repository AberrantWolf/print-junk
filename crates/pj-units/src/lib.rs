//! Shared print units, paper sizes, orientation, and geometry types.
//!
//! This crate is the single source of truth for physical-unit handling across
//! the print-junk tools (imposition, flashcards, typesetting). Keeping it free
//! of PDF/I-O dependencies lets every feature crate — and the WASM build —
//! reuse the same dimensions and conversions.

// =============================================================================
// Unit Conversion
// =============================================================================

/// Points per millimeter (1 inch = 72 points, 1 inch = 25.4mm)
pub const POINTS_PER_MM: f32 = 72.0 / 25.4; // ≈ 2.83465
/// Double-precision points per millimetre used by production geometry.
pub const POINTS_PER_MM_F64: f64 = 72.0 / 25.4;

/// Convert millimeters to points
#[inline]
pub fn mm_to_pt(mm: f32) -> f32 {
    mm * POINTS_PER_MM
}

/// Convert points to millimeters
#[inline]
pub fn pt_to_mm(pt: f32) -> f32 {
    pt / POINTS_PER_MM
}

/// A physical length stored canonically in PDF points.
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Length(f64);

impl Length {
    pub const ZERO: Self = Self(0.0);
    pub const fn from_points(points: f64) -> Self {
        Self(points)
    }
    pub fn from_mm(mm: f64) -> Self {
        Self(mm * POINTS_PER_MM_F64)
    }
    pub fn from_inches(inches: f64) -> Self {
        Self(inches * 72.0)
    }
    pub const fn points(self) -> f64 {
        self.0
    }
    pub fn mm(self) -> f64 {
        self.0 / POINTS_PER_MM_F64
    }
    pub fn inches(self) -> f64 {
        self.0 / 72.0
    }
    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }
    #[must_use]
    pub fn min(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }
    #[must_use]
    pub fn max(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }
}

impl std::ops::Add for Length {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}
impl std::ops::Sub for Length {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}
impl std::ops::Mul<f64> for Length {
    type Output = Self;
    fn mul(self, rhs: f64) -> Self {
        Self(self.0 * rhs)
    }
}
impl std::ops::Div<f64> for Length {
    type Output = Self;
    fn div(self, rhs: f64) -> Self {
        Self(self.0 / rhs)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Size {
    pub width: Length,
    pub height: Length,
}
impl Size {
    pub const fn new(width: Length, height: Length) -> Self {
        Self { width, height }
    }
    pub fn from_mm(width: f64, height: f64) -> Self {
        Self::new(Length::from_mm(width), Length::from_mm(height))
    }
    pub fn is_valid(self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && self.width.0 > 0.0
            && self.height.0 > 0.0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Point {
    pub x: Length,
    pub y: Length,
}
impl Point {
    pub const fn new(x: Length, y: Length) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}
impl Rect {
    pub const fn new(min: Point, max: Point) -> Self {
        Self { min, max }
    }
    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self::new(
            Point::new(Length::from_points(x0), Length::from_points(y0)),
            Point::new(Length::from_points(x1), Length::from_points(y1)),
        )
    }
    pub fn from_origin_size(origin: Point, size: Size) -> Self {
        Self::new(
            origin,
            Point::new(origin.x + size.width, origin.y + size.height),
        )
    }
    pub fn width(self) -> Length {
        self.max.x - self.min.x
    }
    pub fn height(self) -> Length {
        self.max.y - self.min.y
    }
    pub fn size(self) -> Size {
        Size::new(self.width(), self.height())
    }
    pub fn is_valid(self) -> bool {
        self.min.x.is_finite()
            && self.min.y.is_finite()
            && self.max.x.is_finite()
            && self.max.y.is_finite()
            && self.width().0 > 0.0
            && self.height().0 > 0.0
    }
    pub fn contains(self, other: Self) -> bool {
        other.min.x.0 >= self.min.x.0
            && other.min.y.0 >= self.min.y.0
            && other.max.x.0 <= self.max.x.0
            && other.max.y.0 <= self.max.y.0
    }
    pub fn intersection(self, other: Self) -> Option<Self> {
        let r = Self::from_points(
            self.min.x.0.max(other.min.x.0),
            self.min.y.0.max(other.min.y.0),
            self.max.x.0.min(other.max.x.0),
            self.max.y.0.min(other.max.y.0),
        );
        r.is_valid().then_some(r)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Insets {
    pub top: Length,
    pub bottom: Length,
    pub left: Length,
    pub right: Length,
}
impl Insets {
    pub fn uniform(value: Length) -> Self {
        Self {
            top: value,
            bottom: value,
            left: value,
            right: value,
        }
    }
    pub fn from_mm(top: f64, bottom: f64, left: f64, right: f64) -> Self {
        Self {
            top: Length::from_mm(top),
            bottom: Length::from_mm(bottom),
            left: Length::from_mm(left),
            right: Length::from_mm(right),
        }
    }
    pub fn is_non_negative_finite(self) -> bool {
        [self.top, self.bottom, self.left, self.right]
            .into_iter()
            .all(|v| v.is_finite() && v.0 >= 0.0)
    }
}

/// PDF affine matrix `[a b c d e f]` using column-vector composition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AffineTransform {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}
impl Default for AffineTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}
impl AffineTransform {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };
    pub const fn new(
        matrix_a: f64,
        matrix_b: f64,
        matrix_c: f64,
        matrix_d: f64,
        translate_x: f64,
        translate_y: f64,
    ) -> Self {
        Self {
            a: matrix_a,
            b: matrix_b,
            c: matrix_c,
            d: matrix_d,
            e: translate_x,
            f: translate_y,
        }
    }
    pub fn translate(x: f64, y: f64) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }
    pub fn scale(x: f64, y: f64) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }
    /// Counter-clockwise rotation in PDF's bottom-left, y-up coordinate system.
    pub fn rotate_ccw(radians: f64) -> Self {
        let (s, c) = radians.sin_cos();
        Self::new(c, s, -s, c, 0.0, 0.0)
    }
    /// Clockwise quarter-turn in PDF's bottom-left, y-up coordinate system,
    /// translated so the rotated rectangle still starts at the origin.
    pub fn quarter_turn_clockwise(turns: u8, size: Size) -> Self {
        let (w, h) = (size.width.points(), size.height.points());
        match turns % 4 {
            1 => Self::new(0.0, -1.0, 1.0, 0.0, 0.0, w),
            2 => Self::new(-1.0, 0.0, 0.0, -1.0, w, h),
            3 => Self::new(0.0, 1.0, -1.0, 0.0, h, 0.0),
            _ => Self::IDENTITY,
        }
    }
    #[must_use]
    pub fn then(self, next: Self) -> Self {
        Self::new(
            next.a * self.a + next.c * self.b,
            next.b * self.a + next.d * self.b,
            next.a * self.c + next.c * self.d,
            next.b * self.c + next.d * self.d,
            next.a * self.e + next.c * self.f + next.e,
            next.b * self.e + next.d * self.f + next.f,
        )
    }
    pub fn transform_point(self, p: Point) -> Point {
        Point::new(
            Length::from_points(self.a * p.x.0 + self.c * p.y.0 + self.e),
            Length::from_points(self.b * p.x.0 + self.d * p.y.0 + self.f),
        )
    }
    pub fn transform_rect(self, r: Rect) -> Rect {
        let ps = [
            self.transform_point(r.min),
            self.transform_point(Point::new(r.max.x, r.min.y)),
            self.transform_point(r.max),
            self.transform_point(Point::new(r.min.x, r.max.y)),
        ];
        Rect::from_points(
            ps.iter().map(|p| p.x.0).fold(f64::INFINITY, f64::min),
            ps.iter().map(|p| p.y.0).fold(f64::INFINITY, f64::min),
            ps.iter().map(|p| p.x.0).fold(f64::NEG_INFINITY, f64::max),
            ps.iter().map(|p| p.y.0).fold(f64::NEG_INFINITY, f64::max),
        )
    }
    pub fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < f64::EPSILON {
            return None;
        }
        Some(Self::new(
            self.d / det,
            -self.b / det,
            -self.c / det,
            self.a / det,
            (self.c * self.f - self.d * self.e) / det,
            (self.b * self.e - self.a * self.f) / det,
        ))
    }
    pub fn is_finite(self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .into_iter()
            .all(f64::is_finite)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MeasurementUnit {
    #[default]
    #[cfg_attr(feature = "serde", serde(alias = "Millimetres"))]
    Millimeters,
    Inches,
    Points,
}
impl MeasurementUnit {
    pub fn from_points(self, points: f64) -> f64 {
        match self {
            Self::Millimeters => points / POINTS_PER_MM_F64,
            Self::Inches => points / 72.0,
            Self::Points => points,
        }
    }
    pub fn to_points(self, value: f64) -> f64 {
        match self {
            Self::Millimeters => value * POINTS_PER_MM_F64,
            Self::Inches => value * 72.0,
            Self::Points => value,
        }
    }
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Millimeters => "mm",
            Self::Inches => "in",
            Self::Points => "pt",
        }
    }

    pub fn to_mm(self, value: f32) -> f32 {
        match self {
            Self::Millimeters => value,
            Self::Inches => value * 25.4,
            Self::Points => pt_to_mm(value),
        }
    }

    pub fn from_mm(self, value: f32) -> f32 {
        match self {
            Self::Millimeters => value,
            Self::Inches => value / 25.4,
            Self::Points => mm_to_pt(value),
        }
    }

    pub const fn name(self) -> &'static str {
        self.suffix()
    }
}

// =============================================================================
// Orientation
// =============================================================================

/// Paper orientation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Orientation {
    /// Portrait: height > width
    Portrait,
    /// Landscape: width > height (default for imposition — pages are arranged side by side)
    #[default]
    Landscape,
}

impl Orientation {
    /// Returns true if landscape orientation
    pub fn is_landscape(self) -> bool {
        matches!(self, Orientation::Landscape)
    }

    /// Returns the opposite orientation
    #[must_use]
    pub fn flip(self) -> Self {
        match self {
            Orientation::Portrait => Orientation::Landscape,
            Orientation::Landscape => Orientation::Portrait,
        }
    }
}

// =============================================================================
// Paper Sizes
// =============================================================================

/// Named paper sizes used for document trim and press sheets.
///
/// All dimensions are stored in portrait orientation (width < height).
/// Use `dimensions_with_orientation` to get landscape dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PaperSize {
    /// ISO A2 (420mm × 594mm)
    A2,
    /// Japanese A3 oversize / A3+ (329mm × 483mm)
    A3Nobi,
    /// ISO A3 (297mm × 420mm)
    A3,
    /// ISO A4 (210mm × 297mm)
    A4,
    /// ISO A5 (148mm × 210mm)
    A5,
    /// ISO A6 (105mm × 148mm)
    A6,
    /// Supplementary raw format A2 (450mm × 640mm)
    Sra2,
    /// Supplementary raw format A3 (320mm × 450mm)
    Sra3,
    /// Supplementary raw format A4 (225mm × 320mm)
    Sra4,
    /// ISO B3 (353mm × 500mm)
    B3,
    /// ISO B4 (250mm × 353mm)
    B4,
    /// ISO B5 (176mm × 250mm)
    B5,
    /// Japanese Industrial Standard B3 (364mm × 515mm)
    JisB3,
    /// Japanese Industrial Standard B4 (257mm × 364mm)
    JisB4,
    /// Japanese Industrial Standard B5 (182mm × 257mm)
    JisB5,
    /// US Letter (8.5" × 11")
    #[default]
    Letter,
    /// US Legal (8.5" × 14")
    Legal,
    /// US Tabloid (11" × 17")
    Tabloid,
    /// North American 12" × 18" press sheet
    TwelveByEighteen,
    /// North American Super B / 13" × 19" photo sheet
    SuperB,
    /// Custom dimensions in millimeters
    Custom { width_mm: f32, height_mm: f32 },
}

impl PaperSize {
    /// All named sizes offered by shared GUI paper pickers.
    ///
    /// Keep physically distinct formats separate even when their marketing
    /// names overlap. In particular, Japanese A3ノビ is 329 × 483mm while
    /// North American Super B is exactly 13 × 19 inches.
    pub const STANDARD: &'static [(Self, &'static str)] = &[
        (Self::A2, "A2"),
        (Self::A3Nobi, "A3ノビ / A3+"),
        (Self::A3, "A3"),
        (Self::A4, "A4"),
        (Self::A5, "A5"),
        (Self::A6, "A6"),
        (Self::Sra2, "SRA2"),
        (Self::Sra3, "SRA3"),
        (Self::Sra4, "SRA4"),
        (Self::B3, "B3 (ISO)"),
        (Self::B4, "B4 (ISO)"),
        (Self::B5, "B5 (ISO)"),
        (Self::JisB3, "B3 (JIS)"),
        (Self::JisB4, "B4 (JIS)"),
        (Self::JisB5, "B5 (JIS)"),
        (Self::Letter, "Letter"),
        (Self::Legal, "Legal"),
        (Self::Tabloid, "Tabloid / 11 × 17 in"),
        (Self::TwelveByEighteen, "12 × 18 in"),
        (Self::SuperB, "Super B / 13 × 19 in"),
    ];

    /// Get base dimensions in millimeters (always portrait: width < height for standard sizes)
    pub fn dimensions_mm(self) -> (f32, f32) {
        match self {
            PaperSize::A2 => (420.0, 594.0),
            PaperSize::A3Nobi => (329.0, 483.0),
            PaperSize::A3 => (297.0, 420.0),
            PaperSize::A4 => (210.0, 297.0),
            PaperSize::A5 => (148.0, 210.0),
            PaperSize::A6 => (105.0, 148.0),
            PaperSize::Sra2 => (450.0, 640.0),
            PaperSize::Sra3 => (320.0, 450.0),
            PaperSize::Sra4 => (225.0, 320.0),
            PaperSize::B3 => (353.0, 500.0),
            PaperSize::B4 => (250.0, 353.0),
            PaperSize::B5 => (176.0, 250.0),
            PaperSize::JisB3 => (364.0, 515.0),
            PaperSize::JisB4 => (257.0, 364.0),
            PaperSize::JisB5 => (182.0, 257.0),
            PaperSize::Letter => (215.9, 279.4),
            PaperSize::Legal => (215.9, 355.6),
            PaperSize::Tabloid => (279.4, 431.8),
            PaperSize::TwelveByEighteen => (304.8, 457.2),
            PaperSize::SuperB => (330.2, 482.6),
            PaperSize::Custom {
                width_mm,
                height_mm,
            } => (width_mm, height_mm),
        }
    }

    /// Get dimensions with orientation applied
    pub fn dimensions_with_orientation(self, orientation: Orientation) -> (f32, f32) {
        let (w, h) = self.dimensions_mm();
        match orientation {
            Orientation::Portrait => (w, h),
            Orientation::Landscape => (h, w),
        }
    }

    /// Get dimensions in points (1/72 inch)
    pub fn dimensions_pt(self) -> (f32, f32) {
        let (w, h) = self.dimensions_mm();
        (mm_to_pt(w), mm_to_pt(h))
    }

    /// Get dimensions in points with orientation applied
    pub fn dimensions_pt_with_orientation(self, orientation: Orientation) -> (f32, f32) {
        let (w, h) = self.dimensions_with_orientation(orientation);
        (mm_to_pt(w), mm_to_pt(h))
    }

    /// Reverse-map portrait dimensions (mm) to a standard size, falling back to
    /// [`PaperSize::Custom`] when they don't match a known size within tolerance.
    /// Used when loading a saved layout to restore the paper-size selection.
    pub fn from_dimensions_mm(width_mm: f32, height_mm: f32) -> Self {
        const TOLERANCE_MM: f32 = 0.5;
        for &(paper, _) in Self::STANDARD {
            let (w, h) = paper.dimensions_mm();
            if (w - width_mm).abs() < TOLERANCE_MM && (h - height_mm).abs() < TOLERANCE_MM {
                return paper;
            }
        }
        Self::Custom {
            width_mm,
            height_mm,
        }
    }

    /// Human-facing name used consistently by every paper picker.
    pub fn name(self) -> &'static str {
        Self::STANDARD
            .iter()
            .find_map(|(paper, name)| (*paper == self).then_some(*name))
            .unwrap_or("Custom")
    }

    #[cfg(feature = "serde")]
    fn wire_name(self) -> Option<&'static str> {
        match self {
            Self::A2 => Some("A2"),
            Self::A3Nobi => Some("A3Nobi"),
            Self::A3 => Some("A3"),
            Self::A4 => Some("A4"),
            Self::A5 => Some("A5"),
            Self::A6 => Some("A6"),
            Self::Sra2 => Some("SRA2"),
            Self::Sra3 => Some("SRA3"),
            Self::Sra4 => Some("SRA4"),
            Self::B3 => Some("B3"),
            Self::B4 => Some("B4"),
            Self::B5 => Some("B5"),
            Self::JisB3 => Some("JISB3"),
            Self::JisB4 => Some("JISB4"),
            Self::JisB5 => Some("JISB5"),
            Self::Letter => Some("Letter"),
            Self::Legal => Some("Legal"),
            Self::Tabloid => Some("Tabloid"),
            Self::TwelveByEighteen => Some("12x18"),
            Self::SuperB => Some("SuperB"),
            Self::Custom { .. } => None,
        }
    }

    #[cfg(feature = "serde")]
    fn from_wire_name(value: &str) -> Option<Self> {
        Self::STANDARD.iter().find_map(|(paper, _)| {
            paper
                .wire_name()
                .is_some_and(|candidate| candidate == value)
                .then_some(*paper)
        })
    }
}

// A hand-written serde representation so saved configs stay human-readable:
// standard sizes serialize as a plain string ("A5"), and `Custom` as a bare
// `{ "width_mm": …, "height_mm": … }` object.
#[cfg(feature = "serde")]
impl serde::Serialize for PaperSize {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;
        match self {
            PaperSize::Custom {
                width_mm,
                height_mm,
            } => {
                let mut s = serializer.serialize_struct("Custom", 2)?;
                s.serialize_field("width_mm", width_mm)?;
                s.serialize_field("height_mm", height_mm)?;
                s.end()
            }
            standard => serializer.serialize_str(
                standard
                    .wire_name()
                    .expect("every non-custom paper size has a wire name"),
            ),
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for PaperSize {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{self, MapAccess, Visitor};
        use std::fmt;

        struct PaperSizeVisitor;

        impl<'de> Visitor<'de> for PaperSizeVisitor {
            type Value = PaperSize;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a paper size")
            }

            fn visit_str<E>(self, value: &str) -> std::result::Result<PaperSize, E>
            where
                E: de::Error,
            {
                PaperSize::from_wire_name(value).ok_or_else(|| {
                    de::Error::unknown_variant(
                        value,
                        &[
                            "A2", "A3Nobi", "A3", "A4", "A5", "A6", "SRA2", "SRA3", "SRA4", "B3",
                            "B4", "B5", "JISB3", "JISB4", "JISB5", "Letter", "Legal", "Tabloid",
                            "12x18", "SuperB", "Custom",
                        ],
                    )
                })
            }

            fn visit_map<M>(self, mut map: M) -> std::result::Result<PaperSize, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut width_mm = None;
                let mut height_mm = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "width_mm" => width_mm = Some(map.next_value()?),
                        "height_mm" => height_mm = Some(map.next_value()?),
                        _ => {
                            let _: serde::de::IgnoredAny = map.next_value()?;
                        }
                    }
                }

                match (width_mm, height_mm) {
                    (Some(w), Some(h)) => Ok(PaperSize::Custom {
                        width_mm: w,
                        height_mm: h,
                    }),
                    _ => Err(de::Error::missing_field("width_mm or height_mm")),
                }
            }
        }

        deserializer.deserialize_any(PaperSizeVisitor)
    }
}

// =============================================================================
// Duplex Flip & Alignment Calibration
// =============================================================================

/// Physical edge around which a duplex printer turns the sheet between front
/// and back faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FlipAxis {
    #[default]
    LongEdge,
    ShortEdge,
}

impl FlipAxis {
    /// Returns `true` when turning the sheet around this edge flips columns
    /// left ↔ right (a vertical flip axis on the sheet).
    ///
    /// A long-edge flip is vertical on portrait stock (`height >= width`) and
    /// horizontal on landscape stock (`width > height`); a short-edge flip is
    /// the opposite.
    pub fn mirrors_horizontally(self, sheet: Size) -> bool {
        let long_edge_is_vertical = sheet.height >= sheet.width;
        match self {
            Self::LongEdge => long_edge_is_vertical,
            Self::ShortEdge => !long_edge_is_vertical,
        }
    }

    /// Map a point on the front face (in PDF coordinates, origin bottom-left)
    /// to the point on the back face that lies directly behind it on the
    /// physical sheet.
    pub fn mirror_point(self, sheet: Size, point: Point) -> Point {
        if self.mirrors_horizontally(sheet) {
            Point::new(sheet.width - point.x, point.y)
        } else {
            Point::new(point.x, sheet.height - point.y)
        }
    }

    /// Human-readable label matching standard print dialogs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::LongEdge => "Long edge",
            Self::ShortEdge => "Short edge",
        }
    }
}

/// Back-face registration offset and skew rotation applied to compensate for a
/// printer's duplex feed shift and feed angle.
///
/// Values are expressed in the back page's PDF coordinate system (`+X` right,
/// `+Y` up, positive rotation counter-clockwise about the sheet centre): if a
/// calibration sheet read from the **back** shows the front target at
/// `(+1.5 mm, -0.5 mm)`, enter `(+1.5 mm, -0.5 mm)` directly.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DuplexCalibration {
    pub back_offset_x: Length,
    pub back_offset_y: Length,
    /// Counter-clockwise rotation of the back face about the sheet centre, in
    /// degrees (positive = CCW, negative = CW).
    pub back_rotation_deg: f64,
}

impl DuplexCalibration {
    pub const ZERO: Self = Self {
        back_offset_x: Length::ZERO,
        back_offset_y: Length::ZERO,
        back_rotation_deg: 0.0,
    };

    pub fn from_mm(back_offset_x_mm: f64, back_offset_y_mm: f64) -> Self {
        Self {
            back_offset_x: Length::from_mm(back_offset_x_mm),
            back_offset_y: Length::from_mm(back_offset_y_mm),
            back_rotation_deg: 0.0,
        }
    }

    pub fn from_mm_and_deg(
        back_offset_x_mm: f64,
        back_offset_y_mm: f64,
        back_rotation_deg: f64,
    ) -> Self {
        Self {
            back_offset_x: Length::from_mm(back_offset_x_mm),
            back_offset_y: Length::from_mm(back_offset_y_mm),
            back_rotation_deg,
        }
    }

    /// Compute the back-face correction angle (in degrees, CCW positive) from
    /// horizontal readings taken at the top and bottom calibration targets
    /// separated vertically by `vertical_span_mm`.
    pub fn rotation_deg_from_vertical_drift(
        top_x_mm: f64,
        bottom_x_mm: f64,
        vertical_span_mm: f64,
    ) -> f64 {
        if !top_x_mm.is_finite()
            || !bottom_x_mm.is_finite()
            || !vertical_span_mm.is_finite()
            || vertical_span_mm <= 0.0
        {
            return 0.0;
        }
        (bottom_x_mm - top_x_mm)
            .atan2(vertical_span_mm)
            .to_degrees()
    }

    pub fn is_zero(self) -> bool {
        self.back_offset_x.points().abs() < 1e-9
            && self.back_offset_y.points().abs() < 1e-9
            && self.back_rotation_deg.abs() < 1e-9
    }

    pub fn is_finite(self) -> bool {
        self.back_offset_x.is_finite()
            && self.back_offset_y.is_finite()
            && self.back_rotation_deg.is_finite()
    }

    /// Rigid affine transform applied to the back page's PDF content stream:
    /// rotates by `back_rotation_deg` around the sheet centre, then translates
    /// by `(back_offset_x, back_offset_y)`.
    pub fn back_page_transform(self, sheet: Size) -> AffineTransform {
        let dx = self.back_offset_x.points();
        let dy = self.back_offset_y.points();
        if self.back_rotation_deg.abs() < 1e-9 {
            return AffineTransform::translate(dx, dy);
        }
        let cx = (sheet.width * 0.5).points();
        let cy = (sheet.height * 0.5).points();
        AffineTransform::translate(-cx, -cy)
            .then(AffineTransform::rotate_ccw(
                self.back_rotation_deg.to_radians(),
            ))
            .then(AffineTransform::translate(cx + dx, cy + dy))
    }

    pub fn apply_to_point(self, point: Point) -> Point {
        Point::new(point.x + self.back_offset_x, point.y + self.back_offset_y)
    }
}

// =============================================================================
// Paper Stock Caliper Presets & Shared Printer Profiles
// =============================================================================

/// Common bookbinding paper stocks with typical single-sheet caliper thickness,
/// used to estimate nested-signature creep without requiring a micrometer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PaperStockPreset {
    /// Lightweight bible / thin offset (~60 gsm, 0.08 mm).
    Lightweight60Gsm,
    /// Standard uncoated copy / office bond (~80 gsm, 0.10 mm).
    #[default]
    Office80Gsm,
    /// Uncoated book / novel stock (~100 gsm, 0.13 mm).
    Book100Gsm,
    /// Heavy text / zine stock (~120 gsm, 0.15 mm).
    Heavy120Gsm,
    /// Light card / cover stock (~160 gsm, 0.20 mm).
    Card160Gsm,
}

impl PaperStockPreset {
    pub const ALL: &'static [(Self, &'static str)] = &[
        (Self::Lightweight60Gsm, "60 gsm thin (0.08 mm)"),
        (Self::Office80Gsm, "80 gsm office (0.10 mm)"),
        (Self::Book100Gsm, "100 gsm book (0.13 mm)"),
        (Self::Heavy120Gsm, "120 gsm heavy (0.15 mm)"),
        (Self::Card160Gsm, "160 gsm light card (0.20 mm)"),
    ];

    pub fn caliper(self) -> Length {
        match self {
            Self::Lightweight60Gsm => Length::from_mm(0.08),
            Self::Office80Gsm => Length::from_mm(0.10),
            Self::Book100Gsm => Length::from_mm(0.13),
            Self::Heavy120Gsm => Length::from_mm(0.15),
            Self::Card160Gsm => Length::from_mm(0.20),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Lightweight60Gsm => "60 gsm thin (0.08 mm)",
            Self::Office80Gsm => "80 gsm office (0.10 mm)",
            Self::Book100Gsm => "100 gsm book (0.13 mm)",
            Self::Heavy120Gsm => "120 gsm heavy (0.15 mm)",
            Self::Card160Gsm => "160 gsm light card (0.20 mm)",
        }
    }
}

/// Physical characteristics and duplex calibration of a real printer in the
/// user's home or bindery, shared across `pj-impose` and `pj-cards`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PrinterProfile {
    pub id: String,
    pub name: String,
    pub paper: PaperSize,
    /// Non-printable hardware border around the sheet (`Insets::default()` for borderless/press).
    pub unprintable_margins: Insets,
    pub auto_duplex: bool,
    pub duplex_flip: FlipAxis,
    pub duplex_calibration: DuplexCalibration,
    /// For manual-duplex printers (e.g. face-up A3+ inkjets), reverse back-sheet order.
    pub manual_duplex_reverse_backs: bool,
}

impl Default for PrinterProfile {
    fn default() -> Self {
        Self::home_a4()
    }
}

impl PrinterProfile {
    pub fn home_a4() -> Self {
        Self {
            id: "home-a4".into(),
            name: "Home Duplex (A4)".into(),
            paper: PaperSize::A4,
            unprintable_margins: Insets::default(),
            auto_duplex: true,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            manual_duplex_reverse_backs: false,
        }
    }

    pub fn home_letter() -> Self {
        Self {
            id: "home-letter".into(),
            name: "Home Duplex (Letter)".into(),
            paper: PaperSize::Letter,
            unprintable_margins: Insets::default(),
            auto_duplex: true,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            manual_duplex_reverse_backs: false,
        }
    }

    pub fn large_format_a3() -> Self {
        Self {
            id: "bindery-a3".into(),
            name: "Bindery Large Format (A3)".into(),
            paper: PaperSize::A3,
            unprintable_margins: Insets::default(),
            auto_duplex: true,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            manual_duplex_reverse_backs: false,
        }
    }

    pub fn press_sra3() -> Self {
        Self {
            id: "press-sra3".into(),
            name: "Digital Press (SRA3)".into(),
            paper: PaperSize::Sra3,
            unprintable_margins: Insets::uniform(Length::from_mm(4.0)),
            auto_duplex: true,
            duplex_flip: FlipAxis::LongEdge,
            duplex_calibration: DuplexCalibration::ZERO,
            manual_duplex_reverse_backs: false,
        }
    }

    /// Portrait base dimensions of the profile's loaded paper.
    pub fn sheet_size(&self) -> Size {
        let (w, h) = self.paper.dimensions_mm();
        Size::from_mm(f64::from(w), f64::from(h))
    }
}

/// Suite-wide shop settings persisted in `~/.config/print-junk/printers.json`.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ShopConfig {
    pub display_unit: MeasurementUnit,
    pub active_printer_id: String,
    pub printers: Vec<PrinterProfile>,
}

impl Default for ShopConfig {
    fn default() -> Self {
        let a4 = PrinterProfile::home_a4();
        let active_id = a4.id.clone();
        Self {
            display_unit: MeasurementUnit::Millimeters,
            active_printer_id: active_id,
            printers: vec![
                a4,
                PrinterProfile::home_letter(),
                PrinterProfile::large_format_a3(),
                PrinterProfile::press_sra3(),
            ],
        }
    }
}

impl ShopConfig {
    pub fn active_printer(&self) -> &PrinterProfile {
        self.printers
            .iter()
            .find(|p| p.id == self.active_printer_id)
            .or_else(|| self.printers.first())
            .expect("shop config always retains at least one printer profile")
    }

    pub fn active_printer_mut(&mut self) -> &mut PrinterProfile {
        if self.printers.is_empty() {
            self.printers.push(PrinterProfile::default());
        }
        let idx = self
            .printers
            .iter()
            .position(|p| p.id == self.active_printer_id)
            .unwrap_or(0);
        self.active_printer_id.clone_from(&self.printers[idx].id);
        &mut self.printers[idx]
    }

    pub fn ensure_non_empty(&mut self) {
        if self.printers.is_empty() {
            let p = PrinterProfile::default();
            self.active_printer_id.clone_from(&p.id);
            self.printers.push(p);
        } else if !self.printers.iter().any(|p| p.id == self.active_printer_id) {
            self.active_printer_id.clone_from(&self.printers[0].id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_round_trips() {
        assert!((POINTS_PER_MM - 72.0 / 25.4).abs() < f32::EPSILON);
        assert!((pt_to_mm(mm_to_pt(123.4)) - 123.4).abs() < 1e-3);
        // A4 height in points (297mm) ≈ 841.89pt
        assert!((mm_to_pt(297.0) - 841.89).abs() < 0.1);
        assert!((MeasurementUnit::Inches.to_mm(1.0) - 25.4).abs() < f32::EPSILON);
        assert!((MeasurementUnit::Points.from_mm(25.4) - 72.0).abs() < 1e-4);
    }

    #[test]
    fn paper_dimensions_are_portrait() {
        assert_eq!(PaperSize::A3Nobi.dimensions_mm(), (329.0, 483.0));
        assert_eq!(PaperSize::Sra3.dimensions_mm(), (320.0, 450.0));
        assert_eq!(PaperSize::A5.dimensions_mm(), (148.0, 210.0));
        assert_eq!(PaperSize::A4.dimensions_mm(), (210.0, 297.0));
        assert_eq!(PaperSize::JisB4.dimensions_mm(), (257.0, 364.0));
        assert_eq!(PaperSize::SuperB.dimensions_mm(), (330.2, 482.6));
        // Landscape swaps the axes.
        assert_eq!(
            PaperSize::A5.dimensions_with_orientation(Orientation::Landscape),
            (210.0, 148.0)
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn paper_size_serde_wire_format() {
        // Standard sizes serialize as a bare string…
        assert_eq!(serde_json::to_string(&PaperSize::A5).unwrap(), "\"A5\"");
        assert_eq!(
            serde_json::from_str::<PaperSize>("\"Letter\"").unwrap(),
            PaperSize::Letter
        );
        // …and Custom as a flat object, round-tripping cleanly.
        let custom = PaperSize::Custom {
            width_mm: 156.0,
            height_mm: 234.0,
        };
        let json = serde_json::to_string(&custom).unwrap();
        assert_eq!(json, r#"{"width_mm":156.0,"height_mm":234.0}"#);
        assert_eq!(serde_json::from_str::<PaperSize>(&json).unwrap(), custom);

        for &(paper, _) in PaperSize::STANDARD {
            let encoded = serde_json::to_string(&paper).unwrap();
            assert_eq!(serde_json::from_str::<PaperSize>(&encoded).unwrap(), paper);
        }
    }

    #[test]
    fn named_sizes_reverse_map_without_conflating_similar_formats() {
        for &(paper, _) in PaperSize::STANDARD {
            let (width, height) = paper.dimensions_mm();
            assert_eq!(PaperSize::from_dimensions_mm(width, height), paper);
        }
        assert_ne!(PaperSize::A3Nobi, PaperSize::SuperB);
    }

    #[test]
    fn affine_transform_composition_and_inverse_round_trip() {
        let size = Size::new(Length::from_points(100.0), Length::from_points(200.0));
        let t = AffineTransform::translate(12.0, -5.0)
            .then(AffineTransform::scale(2.0, 0.5))
            .then(AffineTransform::quarter_turn_clockwise(1, size));
        let inv = t.inverse().expect("non-singular transform has inverse");
        let p = Point::new(Length::from_points(17.5), Length::from_points(42.25));
        let back = inv.transform_point(t.transform_point(p));
        assert!((back.x.points() - p.x.points()).abs() < 1e-9);
        assert!((back.y.points() - p.y.points()).abs() < 1e-9);

        // Singular matrix has no inverse.
        assert!(AffineTransform::scale(0.0, 1.0).inverse().is_none());
    }

    #[test]
    fn quarter_turns_preserve_origin_and_swap_dimensions_on_odd_turns() {
        let size = Size::new(Length::from_points(100.0), Length::from_points(200.0));
        let rect = Rect::from_origin_size(Point::new(Length::ZERO, Length::ZERO), size);

        let r90 = AffineTransform::quarter_turn_clockwise(1, size).transform_rect(rect);
        assert!((r90.min.x.points()).abs() < 1e-9);
        assert!((r90.min.y.points()).abs() < 1e-9);
        assert!((r90.width().points() - 200.0).abs() < 1e-9);
        assert!((r90.height().points() - 100.0).abs() < 1e-9);

        let r180 = AffineTransform::quarter_turn_clockwise(2, size).transform_rect(rect);
        assert!((r180.min.x.points()).abs() < 1e-9);
        assert!((r180.min.y.points()).abs() < 1e-9);
        assert!((r180.width().points() - 100.0).abs() < 1e-9);
        assert!((r180.height().points() - 200.0).abs() < 1e-9);

        let r270 = AffineTransform::quarter_turn_clockwise(3, size).transform_rect(rect);
        assert!((r270.min.x.points()).abs() < 1e-9);
        assert!((r270.min.y.points()).abs() < 1e-9);
        assert!((r270.width().points() - 200.0).abs() < 1e-9);
        assert!((r270.height().points() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn rect_intersection_and_containment() {
        let a = Rect::from_points(0.0, 0.0, 100.0, 100.0);
        let b = Rect::from_points(50.0, 25.0, 150.0, 125.0);
        let overlap = a.intersection(b).expect("rects overlap");
        assert_eq!(overlap, Rect::from_points(50.0, 25.0, 100.0, 100.0));
        assert!(a.contains(overlap));

        let disjoint = Rect::from_points(200.0, 200.0, 250.0, 250.0);
        assert!(a.intersection(disjoint).is_none());
    }

    #[test]
    fn flip_axis_mirrors_expected_axis_for_portrait_and_landscape() {
        let portrait = Size::from_mm(210.0, 297.0);
        let landscape = Size::from_mm(297.0, 210.0);
        let pt = Point::new(Length::from_mm(20.0), Length::from_mm(30.0));

        assert!(FlipAxis::LongEdge.mirrors_horizontally(portrait));
        assert!(!FlipAxis::ShortEdge.mirrors_horizontally(portrait));
        assert!(!FlipAxis::LongEdge.mirrors_horizontally(landscape));
        assert!(FlipAxis::ShortEdge.mirrors_horizontally(landscape));

        let p_long = FlipAxis::LongEdge.mirror_point(portrait, pt);
        assert!((p_long.x.mm() - 190.0).abs() < 1e-6);
        assert!((p_long.y.mm() - 30.0).abs() < 1e-6);

        let p_short = FlipAxis::ShortEdge.mirror_point(portrait, pt);
        assert!((p_short.x.mm() - 20.0).abs() < 1e-6);
        assert!((p_short.y.mm() - 267.0).abs() < 1e-6);

        let l_long = FlipAxis::LongEdge.mirror_point(landscape, pt);
        assert!((l_long.x.mm() - 20.0).abs() < 1e-6);
        assert!((l_long.y.mm() - 180.0).abs() < 1e-6);
    }

    #[test]
    fn duplex_calibration_zero_and_shift() {
        let zero = DuplexCalibration::default();
        assert!(zero.is_zero());
        assert!(zero.is_finite());

        let cal = DuplexCalibration::from_mm(1.5, -0.75);
        assert!(!cal.is_zero());
        let shifted = cal.apply_to_point(Point::new(Length::from_mm(100.0), Length::from_mm(50.0)));
        assert!((shifted.x.mm() - 101.5).abs() < 1e-6);
        assert!((shifted.y.mm() - 49.25).abs() < 1e-6);

        // Rotation from vertical drift: front top target at +1 mm, bottom at -1 mm
        // requires a clockwise (negative CCW) back rotation so top moves +1 mm right.
        let sheet = Size::from_mm(210.0, 297.0);
        let span = 297.0 - 36.0;
        let deg = DuplexCalibration::rotation_deg_from_vertical_drift(1.0, -1.0, span);
        assert!(deg < 0.0);
        let rot = DuplexCalibration::from_mm_and_deg(0.0, 0.0, deg);
        let tx = rot.back_page_transform(sheet);
        let top_after = tx.transform_point(Point::new(
            Length::from_mm(105.0),
            Length::from_mm(297.0 - 18.0),
        ));
        let bot_after =
            tx.transform_point(Point::new(Length::from_mm(105.0), Length::from_mm(18.0)));
        assert!((top_after.x.mm() - 106.0).abs() < 0.01);
        assert!((bot_after.x.mm() - 104.0).abs() < 0.01);
    }
}
