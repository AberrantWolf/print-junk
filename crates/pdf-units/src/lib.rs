//! Shared print units, paper sizes, orientation, and margin types.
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
    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }
    pub fn translate(x: f64, y: f64) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }
    pub fn scale(x: f64, y: f64) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }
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
    Millimetres,
    Inches,
    Points,
}
impl MeasurementUnit {
    pub fn from_points(self, points: f64) -> f64 {
        match self {
            Self::Millimetres => points / POINTS_PER_MM_F64,
            Self::Inches => points / 72.0,
            Self::Points => points,
        }
    }
    pub fn to_points(self, value: f64) -> f64 {
        match self {
            Self::Millimetres => value * POINTS_PER_MM_F64,
            Self::Inches => value * 72.0,
            Self::Points => value,
        }
    }
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Millimetres => "mm",
            Self::Inches => "in",
            Self::Points => "pt",
        }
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

/// Standard paper sizes
///
/// All dimensions are stored in portrait orientation (width < height).
/// Use `dimensions_with_orientation` to get landscape dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PaperSize {
    /// ISO A3 (297mm × 420mm)
    A3,
    /// ISO A4 (210mm × 297mm)
    A4,
    /// ISO A5 (148mm × 210mm)
    A5,
    /// ISO B4 (250mm × 353mm)
    B4,
    /// ISO B5 (176mm × 250mm)
    B5,
    /// US Letter (8.5" × 11")
    #[default]
    Letter,
    /// US Legal (8.5" × 14")
    Legal,
    /// US Tabloid (11" × 17")
    Tabloid,
    /// Custom dimensions in millimeters
    Custom { width_mm: f32, height_mm: f32 },
}

impl PaperSize {
    /// Get base dimensions in millimeters (always portrait: width < height for standard sizes)
    pub fn dimensions_mm(self) -> (f32, f32) {
        match self {
            PaperSize::A3 => (297.0, 420.0),
            PaperSize::A4 => (210.0, 297.0),
            PaperSize::A5 => (148.0, 210.0),
            PaperSize::B4 => (250.0, 353.0),
            PaperSize::B5 => (176.0, 250.0),
            PaperSize::Letter => (215.9, 279.4),
            PaperSize::Legal => (215.9, 355.6),
            PaperSize::Tabloid => (279.4, 431.8),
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
        for paper in [
            Self::A3,
            Self::A4,
            Self::A5,
            Self::B4,
            Self::B5,
            Self::Letter,
            Self::Legal,
            Self::Tabloid,
        ] {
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
            PaperSize::A3 => serializer.serialize_str("A3"),
            PaperSize::A4 => serializer.serialize_str("A4"),
            PaperSize::A5 => serializer.serialize_str("A5"),
            PaperSize::B4 => serializer.serialize_str("B4"),
            PaperSize::B5 => serializer.serialize_str("B5"),
            PaperSize::Letter => serializer.serialize_str("Letter"),
            PaperSize::Legal => serializer.serialize_str("Legal"),
            PaperSize::Tabloid => serializer.serialize_str("Tabloid"),
            PaperSize::Custom {
                width_mm,
                height_mm,
            } => {
                let mut s = serializer.serialize_struct("Custom", 2)?;
                s.serialize_field("width_mm", width_mm)?;
                s.serialize_field("height_mm", height_mm)?;
                s.end()
            }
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
                match value {
                    "A3" => Ok(PaperSize::A3),
                    "A4" => Ok(PaperSize::A4),
                    "A5" => Ok(PaperSize::A5),
                    "B4" => Ok(PaperSize::B4),
                    "B5" => Ok(PaperSize::B5),
                    "Letter" => Ok(PaperSize::Letter),
                    "Legal" => Ok(PaperSize::Legal),
                    "Tabloid" => Ok(PaperSize::Tabloid),
                    _ => Err(de::Error::unknown_variant(
                        value,
                        &[
                            "A3", "A4", "A5", "B4", "B5", "Letter", "Legal", "Tabloid", "Custom",
                        ],
                    )),
                }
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
// Margins
// =============================================================================

/// Sheet margins - printer-safe area around the entire output sheet.
///
/// These margins ensure content stays within the printer's printable area.
/// 10mm default ensures printer's marks (crop marks, registration marks) remain visible
/// even on consumer printers that can't print to the edge.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SheetMargins {
    pub top_mm: f32,
    pub bottom_mm: f32,
    pub left_mm: f32,
    pub right_mm: f32,
}

impl Default for SheetMargins {
    fn default() -> Self {
        Self::uniform(10.0)
    }
}

impl SheetMargins {
    /// Create uniform margins on all sides
    pub fn uniform(margin_mm: f32) -> Self {
        Self {
            top_mm: margin_mm,
            bottom_mm: margin_mm,
            left_mm: margin_mm,
            right_mm: margin_mm,
        }
    }

    /// Create with no margins (borderless)
    pub fn none() -> Self {
        Self::uniform(0.0)
    }

    /// Total horizontal margin (left + right)
    pub fn horizontal_mm(&self) -> f32 {
        self.left_mm + self.right_mm
    }

    /// Total vertical margin (top + bottom)
    pub fn vertical_mm(&self) -> f32 {
        self.top_mm + self.bottom_mm
    }
}

/// Leaf margins - applied to each logical page within the imposed sheet.
///
/// These provide:
/// - Trim space for cutting after folding
/// - Spine gutter for readability when bound
/// - Consistent page margins in the final book
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LeafMargins {
    /// Top margin (head) of each leaf
    pub top_mm: f32,
    /// Bottom margin (tail) of each leaf
    pub bottom_mm: f32,
    /// Outer margin (fore edge) - the edge opposite the spine
    pub fore_edge_mm: f32,
    /// Inner margin (spine/gutter) - extra space near the binding
    pub spine_mm: f32,
    /// Trim allowance - extra material around fold edges, trimmed away after binding (3mm standard)
    pub trim_allowance_mm: f32,
}

impl Default for LeafMargins {
    fn default() -> Self {
        Self {
            top_mm: 0.0,
            bottom_mm: 0.0,
            fore_edge_mm: 0.0,
            spine_mm: 0.0,
            trim_allowance_mm: 3.0,
        }
    }
}

impl LeafMargins {
    /// Create uniform margins (except spine and trim allowance)
    pub fn uniform(margin_mm: f32) -> Self {
        Self {
            top_mm: margin_mm,
            bottom_mm: margin_mm,
            fore_edge_mm: margin_mm,
            spine_mm: margin_mm,
            trim_allowance_mm: 3.0,
        }
    }
}

/// Combined margins for imposition
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Margins {
    /// Printer-safe margins around the entire output sheet
    pub sheet: SheetMargins,
    /// Margins for each logical page/leaf
    pub leaf: LeafMargins,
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
    }

    #[test]
    fn paper_dimensions_are_portrait() {
        assert_eq!(PaperSize::A5.dimensions_mm(), (148.0, 210.0));
        assert_eq!(PaperSize::A4.dimensions_mm(), (210.0, 297.0));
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
    }
}
