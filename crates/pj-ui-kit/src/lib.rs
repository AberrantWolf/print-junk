//! Shared "Pressroom" UI kit for the Print Junk suite (`pj-impose`, `pj-typeset`,
//! `pj-cards`). Owns the theme, embedded UI typography, dual-mode CLI/GUI
//! argument classification, hayro/platen PDF preview cache & transactional
//! viewer canvas, shared `~/.config/print-junk/printers.json` dialog, and
//! cross-tool suite discovery/handoff.

pub mod dispatch;
pub mod fonts;
pub mod logger;
pub mod printer_dialog;
pub mod suite_ipc;
pub mod theme;
pub mod viewer;
pub mod viewer_worker;
pub mod widgets;

pub use dispatch::{InvocationMode, classify_invocation, strip_internal_gui_flags};
pub use fonts::{load_app_icon, setup_fonts};
pub use logger::{AppLogger, LogEntry};
pub use printer_dialog::{CalibrationExportRequest, PrinterDialogState};
pub use viewer::{OverlayPainter, ViewerLoadPolicy, ViewerState, show_press_bed};
pub use viewer_worker::{SharedViewerBackend, ViewerBackend, handle_viewer_command};
