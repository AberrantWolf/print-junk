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
    Geometry(#[from] pdf_geometry::GeometryError),
    #[error("no pages to impose")]
    NoPages,
    #[error("imposition render cancelled")]
    Cancelled,
}
pub type Result<T> = std::result::Result<T, ImposeError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum BindingType {
    #[default]
    SaddleStitch,
    SewnCase,
    GatheredPerfect,
    LoosePerfect,
    SideStitch,
    SpiralCoil,
}
impl BindingType {
    pub fn uses_signatures(self) -> bool {
        matches!(
            self,
            Self::SaddleStitch | Self::SewnCase | Self::GatheredPerfect
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PageArrangement {
    Folio,
    #[default]
    Quarto,
    Octavo,
}
impl PageArrangement {
    pub fn pages_per_sheet(self) -> usize {
        match self {
            Self::Folio => 4,
            Self::Quarto => 8,
            Self::Octavo => 16,
        }
    }
    pub fn grid_dimensions(self) -> (usize, usize) {
        match self {
            Self::Folio => (2, 1),
            Self::Quarto => (2, 2),
            Self::Octavo => (4, 2),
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
    pub fn degrees(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Clockwise90 => 90,
            Self::Clockwise180 => 180,
            Self::Clockwise270 => 270,
        }
    }

    /// Compose this rotation with another clockwise rotation.
    #[must_use]
    pub fn then(self, next: Self) -> Self {
        match (self.degrees() + next.degrees()).rem_euclid(360) {
            0 => Self::None,
            90 => Self::Clockwise90,
            180 => Self::Clockwise180,
            270 => Self::Clockwise270,
            _ => unreachable!("quarter-turn rotations always compose to a quarter turn"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FlipAxis {
    #[default]
    LongEdge,
    ShortEdge,
}

/// Whether the press sheet should be oriented to match the imposed page grid
/// or retain the orientation explicitly selected by the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PressSheetOrientationMode {
    #[default]
    Automatic,
    Manual,
}
