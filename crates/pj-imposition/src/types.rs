use thiserror::Error;

#[derive(Error, Debug)]
pub enum ImposeError {
    #[error("PDF error: {0}")]
    Pdf(#[from] lopdf::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("task join error: {0}")]
    TaskJoin(#[from] tokio::task::JoinError),
    #[error("page geometry error: {0}")]
    Geometry(#[from] pj_geometry::GeometryError),
    #[error("no pages to impose")]
    NoPages,
    #[error("imposition render cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, ImposeError>;

/// Reading progression and spine side when looking at Page 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BindingDirection {
    /// Western progression: spine on the left of Page 1 (odd rectos on right).
    #[default]
    LeftToRight,
    /// East Asian / RTL progression: spine on the right of Page 1 (odd pages on left).
    RightToLeft,
}

impl BindingDirection {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeftToRight => "Left-to-right (LTR)",
            Self::RightToLeft => "Right-to-left (RTL)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BindingType {
    /// Single nested signature stapled or sewn through the center spine fold.
    #[default]
    SaddleStitch,
    /// Multi-signature book block sewn through each signature's spine fold.
    SewnCase,
    /// Multi-signature book block gathered (not nested) and glued/milled at spine.
    GatheredPerfect,
    /// Cut flat leaves glued at the spine edge.
    LoosePerfect,
    /// Cut flat leaves stapled/stitched parallel to the spine edge.
    SideStitch,
    /// Cut flat leaves punched for coil, wire-o, comb, or ring binding.
    SpiralCoil,
}

impl BindingType {
    pub const fn uses_signatures(self) -> bool {
        matches!(
            self,
            Self::SaddleStitch | Self::SewnCase | Self::GatheredPerfect
        )
    }

    pub const fn uses_multiple_signatures(self) -> bool {
        matches!(self, Self::SewnCase | Self::GatheredPerfect)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::SaddleStitch => "Saddle-stitch booklet",
            Self::SewnCase => "Sewn signatures",
            Self::GatheredPerfect => "Gathered perfect bind",
            Self::LoosePerfect => "Cut & stack perfect bind",
            Self::SideStitch => "Side-stitch flat leaves",
            Self::SpiralCoil => "Spiral / coil / ring",
        }
    }
}

/// Folding format for signature bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PageArrangement {
    #[default]
    Folio,
    Quarto,
    Octavo,
}

impl PageArrangement {
    pub const fn pages_per_sheet(self) -> usize {
        match self {
            Self::Folio => 4,
            Self::Quarto => 8,
            Self::Octavo => 16,
        }
    }

    pub const fn grid_dimensions(self) -> (usize, usize) {
        match self {
            Self::Folio => (2, 1),
            Self::Quarto => (2, 2),
            Self::Octavo => (4, 2),
        }
    }

    /// Standard sheet count per signature yielding the classic 16-page (4-leaf) gathering.
    pub const fn recommended_sheets_for_16_pages(self) -> usize {
        match self {
            Self::Folio => 4,
            Self::Quarto => 2,
            Self::Octavo => 1,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Folio => "Folio (1 fold · 4 pp/sheet)",
            Self::Quarto => "Quarto (2 folds · 8 pp/sheet)",
            Self::Octavo => "Octavo (3 folds · 16 pp/sheet)",
        }
    }
}

/// Grid and collation method for flat (non-folded) bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FlatArrangement {
    /// One book leaf per physical sheet (pre-cut book stock).
    OneUp,
    /// Printshop 2-up Cut & Stack: left stack = first half of book, right stack = second half.
    /// One guillotine cut + placing Stack 1 onto Stack 2 yields 1..N order with zero hand-sorting.
    #[default]
    TwoUpCutAndStack,
    /// Printshop 4-up (2×2) Cut & Stack across four depth-first sub-stacks.
    FourUpCutAndStack,
    /// Legacy sheet-local 2-up (`[1, 3]` front, `[4, 2]` back).
    TwoUpSequential,
}

impl FlatArrangement {
    pub const fn grid_dimensions(self) -> (usize, usize) {
        match self {
            Self::OneUp => (1, 1),
            Self::TwoUpCutAndStack | Self::TwoUpSequential => (2, 1),
            Self::FourUpCutAndStack => (2, 2),
        }
    }

    pub const fn leaves_per_sheet(self) -> usize {
        let (c, r) = self.grid_dimensions();
        c * r
    }

    pub const fn uses_cut_and_stack(self) -> bool {
        matches!(self, Self::TwoUpCutAndStack | Self::FourUpCutAndStack)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::OneUp => "1-up single leaf",
            Self::TwoUpCutAndStack => "2-up Cut & Stack",
            Self::FourUpCutAndStack => "4-up Cut & Stack (2×2)",
            Self::TwoUpSequential => "2-up sheet-sequential",
        }
    }
}

/// Pre-imposition splitting for scanned 2-up reader-spread PDFs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SpreadSplitMode {
    #[default]
    Off,
    /// Split only pages whose width exceeds `1.15 × height` (preserves single portrait covers).
    LandscapeOnly,
    /// Split every selected page vertically down its center.
    AllPages,
}

impl SpreadSplitMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Do not split",
            Self::LandscapeOnly => "Split wide landscape spreads",
            Self::AllPages => "Split all pages in half",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    pub const fn degrees(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Clockwise90 => 90,
            Self::Clockwise180 => 180,
            Self::Clockwise270 => 270,
        }
    }

    /// Compose this rotation with another clockwise rotation.
    #[must_use]
    pub const fn then(self, next: Self) -> Self {
        match (self.degrees() + next.degrees()).rem_euclid(360) {
            0 => Self::None,
            90 => Self::Clockwise90,
            180 => Self::Clockwise180,
            270 => Self::Clockwise270,
            _ => unreachable!(),
        }
    }
}

pub use pj_units::{DuplexCalibration, FlipAxis, PaperStockPreset};

/// Whether the press sheet should be oriented to match the imposed page grid
/// or retain the orientation explicitly selected by the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PressSheetOrientationMode {
    #[default]
    Automatic,
    Manual,
}
