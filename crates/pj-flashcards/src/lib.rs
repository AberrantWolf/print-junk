mod csv;
mod layout;
mod options;
mod pdf;
mod persistence;
mod summary;
mod table;
mod types;

/// Bundled Noto Sans JP Bold, shared by PDF output and GUI glyph fallbacks.
pub const NOTO_SANS_JP_BOLD: &[u8] = include_bytes!("../fonts/NotoSansJP-Bold.ttf");

pub use csv::{load_table_from_csv, parse_pasted_table, parse_table};
pub use layout::{CardCell, FlashcardLayoutPlan};
pub use options::{Duplex, FlashcardOptions};
pub use pdf::{generate_pdf, generate_pdf_bytes};
pub use persistence::{FlashcardDeck, LoadedFile, load_flashcard_file};
pub use pj_units::MeasurementUnit as MeasurementSystem;
pub use summary::FlashcardSummary;
pub use table::{ColumnRole, CsvTable};
pub use types::{Flashcard, FlashcardError, FlashcardWarning, Result};
mod async_fs;
