//! Reports are projections of the authoritative source and placement records.
use crate::{PlannedPhysicalSheet, PlannedPrinterPage, PlannedSourcePage};
use pdf_geometry::BoxOrigin;
use pdf_units::{Insets, Length};

#[derive(Debug, Clone, PartialEq)]
pub struct PageScaleStatistics {
    pub minimum: (f64, f64),
    pub maximum: (f64, f64),
}
#[derive(Debug, Clone, PartialEq)]
pub struct SourceBleedStatistics {
    /// One-based page numbers in the combined source job.
    pub pages: Vec<usize>,
    pub available: Insets,
    pub explicit_bleed_box: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct OutputBleedStatistics {
    /// One-based page numbers in the combined source job.
    pub pages: Vec<usize>,
    pub supplied: Insets,
    pub required: Insets,
    pub effective: Insets,
    pub synthetic_edges: [bool; 4],
}
#[derive(Debug, Clone, PartialEq)]
pub struct PlanStatistics {
    pub source_pages: usize,
    pub blank_pages: usize,
    pub physical_sheets: usize,
    pub printer_pages: usize,
    pub signatures: Option<usize>,
    pub maximum_creep: Length,
    pub scale: PageScaleStatistics,
    pub synthetic_bleed_pages: usize,
    pub synthetic_bleed_edges: usize,
    pub source_bleed: Vec<SourceBleedStatistics>,
    pub output_bleed: Vec<OutputBleedStatistics>,
}

pub(crate) fn plan_statistics(
    sources: &[PlannedSourcePage],
    printer_pages: &[PlannedPrinterPage],
    physical_sheets: &[PlannedPhysicalSheet],
    blank_pages: usize,
    signatures: Option<usize>,
    maximum_creep: Length,
) -> PlanStatistics {
    let mut minimum_scale = (f64::INFINITY, f64::INFINITY);
    let mut maximum_scale = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut synthetic_pages = vec![false; sources.len()];
    let mut synthetic_bleed_edges = 0;
    let mut output_bleed: Vec<OutputBleedStatistics> = Vec::new();
    for placement in printer_pages
        .iter()
        .flat_map(|printer_page| &printer_page.placements)
    {
        let Some(source_page) = placement.source_page else {
            continue;
        };
        minimum_scale.0 = minimum_scale.0.min(placement.scale_percent.0);
        minimum_scale.1 = minimum_scale.1.min(placement.scale_percent.1);
        maximum_scale.0 = maximum_scale.0.max(placement.scale_percent.0);
        maximum_scale.1 = maximum_scale.1.max(placement.scale_percent.1);
        let repaired_edges = placement
            .synthetic_bleed_edges
            .iter()
            .filter(|enabled| **enabled)
            .count();
        synthetic_bleed_edges += repaired_edges;
        synthetic_pages[source_page] |= repaired_edges > 0;
        if let Some(group) = output_bleed.iter_mut().find(|group| {
            displayed_insets_match(group.supplied, placement.available_bleed)
                && displayed_insets_match(group.required, placement.required_bleed())
                && displayed_insets_match(group.effective, placement.effective_bleed)
                && group.synthetic_edges == placement.synthetic_bleed_edges
        }) {
            group.pages.push(source_page + 1);
        } else {
            output_bleed.push(OutputBleedStatistics {
                pages: vec![source_page + 1],
                supplied: placement.available_bleed,
                required: placement.required_bleed(),
                effective: placement.effective_bleed,
                synthetic_edges: placement.synthetic_bleed_edges,
            });
        }
    }
    if !minimum_scale.0.is_finite() {
        minimum_scale = (100.0, 100.0);
        maximum_scale = minimum_scale;
    }

    let mut source_bleed: Vec<SourceBleedStatistics> = Vec::new();
    for (source_index, source) in sources.iter().enumerate() {
        if let Some(group) = source_bleed.iter_mut().find(|group| {
            group.explicit_bleed_box == (source.geometry.bleed_box.origin == BoxOrigin::Explicit)
                && displayed_insets_match(group.available, source.available_bleed)
        }) {
            group.pages.push(source_index + 1);
        } else {
            source_bleed.push(SourceBleedStatistics {
                pages: vec![source_index + 1],
                available: source.available_bleed,
                explicit_bleed_box: source.geometry.bleed_box.origin == BoxOrigin::Explicit,
            });
        }
    }

    for group in &mut output_bleed {
        group.pages.sort_unstable();
    }
    output_bleed.sort_by_key(|group| group.pages[0]);
    PlanStatistics {
        source_pages: sources.len(),
        blank_pages,
        physical_sheets: physical_sheets.len(),
        printer_pages: printer_pages.len(),
        signatures,
        maximum_creep,
        scale: PageScaleStatistics {
            minimum: minimum_scale,
            maximum: maximum_scale,
        },
        synthetic_bleed_pages: synthetic_pages
            .into_iter()
            .filter(|repaired| *repaired)
            .count(),
        synthetic_bleed_edges,
        source_bleed,
        output_bleed,
    }
}

fn displayed_insets_match(a: Insets, b: Insets) -> bool {
    const DISPLAY_TOLERANCE_MM: f64 = 0.005;
    (a.top.mm() - b.top.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.bottom.mm() - b.bottom.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.left.mm() - b.left.mm()).abs() < DISPLAY_TOLERANCE_MM
        && (a.right.mm() - b.right.mm()).abs() < DISPLAY_TOLERANCE_MM
}
