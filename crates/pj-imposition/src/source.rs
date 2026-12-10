//! Source geometry, page curation, spread splitting, and smart box/bleed inference.

use crate::config::{SourcePageSpec, parse_one_based_ranges};
use crate::preflight::{AssumedSetting, PreflightFix, block, warn_with_fixes};
use crate::{
    BindingDirection, FinishSizeBasis, ImposeError, PreflightIssue, ProductionOptions, Result,
    Rotation, ScalingPolicy, SpreadSplitMode,
};
use pj_geometry::{BoxOrigin, PageGeometry, PdfSourceSnapshot};
use pj_units::{Insets, Length, Point, Rect, Size};

#[derive(Debug, Clone)]
pub struct PlannedSourcePage {
    pub document_index: usize,
    pub geometry: PageGeometry,
    pub finish_rect: Rect,
    pub bleed_rect: Rect,
    pub available_bleed: Insets,
}

pub(crate) struct SourceAnalysis {
    pub pages: Vec<PlannedSourcePage>,
    /// Ordered book-block sequence (`Some(source_idx)` for content, `None` for flyleaves/parity blanks).
    pub book_sequence: Vec<Option<usize>>,
    /// Modal (or custom) source-derived finish size before `FitSheet` resolution.
    pub base_finish_size: Size,
    /// Effective required bleed after `auto_detect` inspection.
    pub resolved_required_bleed: Insets,
    pub assumptions: Vec<AssumedSetting>,
}

pub(crate) fn analyze_sources(
    documents: &[PdfSourceSnapshot],
    specs: &[SourcePageSpec],
    options: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) -> Result<SourceAnalysis> {
    let mut sources = Vec::new();
    let mut assumptions = Vec::new();
    let mut auto_used_trim_box = 0_usize;
    let mut auto_used_crop_box = 0_usize;

    for (document_index, doc) in documents.iter().enumerate() {
        if let Some(maximum_mapping_bytes) = doc
            .text_map_findings()
            .iter()
            .map(|issue| issue.maximum_mapping_bytes)
            .max()
        {
            issues.push(block(
                None,
                &format!(
                    "source document {} has a malformed PDF text map (one glyph expands to {maximum_mapping_bytes} bytes of text); regenerate or repair it before imposition because print pipelines can exhaust memory while flattening it",
                    document_index + 1
                ),
            ));
        }

        let spec = specs.get(document_index).cloned().unwrap_or_default();
        if !spec.trim_whitespace.is_non_negative_finite() {
            return Err(ImposeError::Config(
                "source whitespace trim insets must be finite and non-negative".into(),
            ));
        }
        let doc_geometries = doc.geometry();
        let total_doc_pages = doc_geometries.len();
        let selected_one_based = parse_one_based_ranges(&spec.page_range, total_doc_pages)?;

        for page_num in selected_one_based {
            if spec.skip_first_page && page_num == 1 {
                continue;
            }
            if spec.skip_last_page && page_num == total_doc_pages && total_doc_pages > 1 {
                continue;
            }
            let Some(geometry) = doc_geometries.get(page_num - 1).cloned() else {
                continue;
            };
            let raw = match options.finish_size {
                FinishSizeBasis::ExplicitTrimBox => {
                    if geometry.trim_box.origin != BoxOrigin::Explicit {
                        issues.push(block(
                            Some(sources.len() + 1),
                            "TrimBox is not explicit; switch finished size basis to Auto, CropBox, MediaBox, or Auto-size to sheet",
                        ));
                    }
                    geometry.trim_box.rect
                }
                FinishSizeBasis::Auto | FinishSizeBasis::FitSheet { .. } => {
                    if geometry.trim_box.origin == BoxOrigin::Explicit {
                        auto_used_trim_box += 1;
                        geometry.trim_box.rect
                    } else if geometry.crop_box.origin == BoxOrigin::Explicit
                        && geometry.crop_box.rect != geometry.media_box
                    {
                        auto_used_crop_box += 1;
                        geometry.crop_box.rect
                    } else {
                        geometry.media_box
                    }
                }
                FinishSizeBasis::CropBoxOverride => geometry.crop_box.rect,
                FinishSizeBasis::MediaBoxOverride => geometry.media_box,
                FinishSizeBasis::Custom(_) => geometry
                    .explicit_trim_box()
                    .unwrap_or(geometry.crop_box.rect),
            };

            let normalized_full = geometry.normalized_rect(raw);
            let normalized_bleed = geometry.normalized_rect(geometry.bleed_box.rect);

            let should_split = match spec.split_spreads {
                SpreadSplitMode::Off => false,
                SpreadSplitMode::AllPages => true,
                SpreadSplitMode::LandscapeOnly => {
                    normalized_full.width().points() > normalized_full.height().points() * 1.15
                }
            };

            let halves: Vec<Rect> = if should_split {
                let mid_x = (normalized_full.min.x + normalized_full.max.x) * 0.5;
                let left_half = Rect::new(
                    normalized_full.min,
                    Point::new(mid_x, normalized_full.max.y),
                );
                let right_half = Rect::new(
                    Point::new(mid_x, normalized_full.min.y),
                    normalized_full.max,
                );
                match options.direction {
                    BindingDirection::LeftToRight => vec![left_half, right_half],
                    BindingDirection::RightToLeft => vec![right_half, left_half],
                }
            } else {
                vec![normalized_full]
            };

            for half_rect in halves {
                let finish_rect = apply_whitespace_crop(half_rect, spec.trim_whitespace)?;
                let bleed_rect = if should_split || spec.trim_whitespace != Insets::default() {
                    finish_rect
                } else {
                    normalized_bleed
                };
                let available = rotate_insets(
                    Insets {
                        top: bleed_rect.max.y - finish_rect.max.y,
                        bottom: finish_rect.min.y - bleed_rect.min.y,
                        left: finish_rect.min.x - bleed_rect.min.x,
                        right: bleed_rect.max.x - finish_rect.max.x,
                    },
                    options.source_rotation,
                );
                sources.push(PlannedSourcePage {
                    document_index,
                    geometry: geometry.clone(),
                    finish_rect,
                    bleed_rect,
                    available_bleed: available,
                });
            }
        }
    }

    if sources.is_empty() {
        return Err(ImposeError::NoPages);
    }

    let modal_source_size = modal_size(&sources, options.source_rotation);
    let base_finish_size = match options.finish_size {
        FinishSizeBasis::Custom(s) => s,
        _ => modal_source_size,
    };

    if matches!(
        options.finish_size,
        FinishSizeBasis::Auto | FinishSizeBasis::FitSheet { .. }
    ) {
        let box_source = if auto_used_trim_box == sources.len() {
            "PDF TrimBox"
        } else if auto_used_crop_box > 0 && auto_used_trim_box == 0 {
            "PDF CropBox"
        } else if auto_used_trim_box > 0 {
            "mixed TrimBox / MediaBox"
        } else {
            "page MediaBox"
        };
        assumptions.push(AssumedSetting {
            summary: format!(
                "Source page {:.1} × {:.1} mm ({box_source})",
                modal_source_size.width.mm(),
                modal_source_size.height.mm()
            ),
            detail: format!("Detected finished source basis from {box_source}."),
        });
    }

    if !matches!(
        options.finish_size,
        FinishSizeBasis::Custom(_) | FinishSizeBasis::FitSheet { .. }
    ) {
        for (index, source) in sources.iter().enumerate() {
            let page_size = rotated_size(source.finish_rect.size(), options.source_rotation);
            if !sizes_match(base_finish_size, page_size) {
                if options.finish_size == FinishSizeBasis::ExplicitTrimBox {
                    issues.push(block(
                        Some(index + 1),
                        "finished size differs from the modal book page size; choose Auto, FitSheet, or a custom finished size to normalize the job",
                    ));
                } else {
                    let fixes = if options.scaling == ScalingPolicy::ActualSize {
                        vec![PreflightFix::ScalePagesToFit]
                    } else {
                        Vec::new()
                    };
                    issues.push(warn_with_fixes(
                        Some(index + 1),
                        format!(
                            "page size ({:.1} × {:.1} mm) differs from dominant book size ({:.1} × {:.1} mm)",
                            page_size.width.mm(),
                            page_size.height.mm(),
                            base_finish_size.width.mm(),
                            base_finish_size.height.mm(),
                        ),
                        fixes,
                    ));
                }
            }
        }
    }

    let resolved_required_bleed = resolve_bleed_requirement(&sources, options, &mut assumptions);

    // Build the logical book-block sequence with optional flyleaves and parity blanks.
    let mut book_sequence = Vec::with_capacity(
        sources.len()
            + (options.front_flyleaves + options.back_flyleaves) * 2
            + options.blank_pages_before.len(),
    );
    for _ in 0..(options.front_flyleaves * 2) {
        book_sequence.push(None);
    }
    for source_idx in 0..sources.len() {
        let one_based = source_idx + 1;
        let extra_blanks = options
            .blank_pages_before
            .iter()
            .filter(|&&p| p == one_based)
            .count();
        for _ in 0..extra_blanks {
            book_sequence.push(None);
        }
        book_sequence.push(Some(source_idx));
    }
    for _ in 0..(options.back_flyleaves * 2) {
        book_sequence.push(None);
    }

    Ok(SourceAnalysis {
        pages: sources,
        book_sequence,
        base_finish_size,
        resolved_required_bleed,
        assumptions,
    })
}

fn apply_whitespace_crop(rect: Rect, trim: Insets) -> Result<Rect> {
    if trim == Insets::default() {
        return Ok(rect);
    }
    let cropped = Rect::new(
        Point::new(rect.min.x + trim.left, rect.min.y + trim.bottom),
        Point::new(rect.max.x - trim.right, rect.max.y - trim.top),
    );
    if !cropped.is_valid() {
        return Err(ImposeError::Config(
            "source whitespace trim insets exceed the page dimensions".into(),
        ));
    }
    Ok(cropped)
}

fn rotated_size(size: Size, rotation: Rotation) -> Size {
    if matches!(rotation, Rotation::Clockwise90 | Rotation::Clockwise270) {
        Size::new(size.height, size.width)
    } else {
        size
    }
}

fn modal_size(sources: &[PlannedSourcePage], rotation: Rotation) -> Size {
    let mut buckets: Vec<(Size, usize)> = Vec::new();
    for source in sources {
        let candidate = rotated_size(source.finish_rect.size(), rotation);
        if let Some((_, count)) = buckets
            .iter_mut()
            .find(|(existing, _)| sizes_match_loose(*existing, candidate))
        {
            *count += 1;
        } else {
            buckets.push((candidate, 1));
        }
    }
    buckets
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map_or_else(|| sources[0].finish_rect.size(), |(size, _)| size)
}

fn resolve_bleed_requirement(
    sources: &[PlannedSourcePage],
    options: &ProductionOptions,
    assumptions: &mut Vec<AssumedSetting>,
) -> Insets {
    if !options.bleed.auto_detect {
        return options.bleed.required;
    }
    // Only auto-enable bleed when pages carry an explicit TrimBox and at least
    // 1.0 mm of supplied bleed overshoot beyond trim on all four sides.
    let min_threshold = Length::from_mm(1.0);
    let mut supplied_candidates = Vec::new();
    for page in sources {
        if page.geometry.trim_box.origin == BoxOrigin::Explicit {
            let a = page.available_bleed;
            let min_edge = a
                .top
                .points()
                .min(a.bottom.points())
                .min(a.left.points())
                .min(a.right.points());
            if min_edge >= min_threshold.points() {
                supplied_candidates.push(min_edge);
            }
        }
    }
    if supplied_candidates.len() * 2 >= sources.len() && !supplied_candidates.is_empty() {
        supplied_candidates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_pts = supplied_candidates[supplied_candidates.len() / 2];
        let adopt = |cap: Length| Length::from_points(median_pts.min(cap.points()));
        let adopted = Insets {
            top: adopt(options.bleed.required.top),
            bottom: adopt(options.bleed.required.bottom),
            left: adopt(options.bleed.required.left),
            right: adopt(options.bleed.required.right),
        };
        assumptions.push(AssumedSetting {
            summary: format!("Preserving {:.1} mm supplied bleed", adopted.top.mm()),
            detail: "Detected explicit PDF TrimBox with bleed overshoot.".into(),
        });
        adopted
    } else {
        assumptions.push(AssumedSetting {
            summary: "0 mm bleed (white-margin book)".into(),
            detail: "Source PDF has no bleed overshoot; treating pages as white-margin trim."
                .into(),
        });
        Insets::uniform(Length::ZERO)
    }
}

fn rotate_insets(insets: Insets, rotation: Rotation) -> Insets {
    match rotation {
        Rotation::None => insets,
        Rotation::Clockwise90 => Insets {
            top: insets.right,
            bottom: insets.left,
            left: insets.top,
            right: insets.bottom,
        },
        Rotation::Clockwise180 => Insets {
            top: insets.bottom,
            bottom: insets.top,
            left: insets.right,
            right: insets.left,
        },
        Rotation::Clockwise270 => Insets {
            top: insets.left,
            bottom: insets.right,
            left: insets.bottom,
            right: insets.top,
        },
    }
}

fn sizes_match(a: Size, b: Size) -> bool {
    (a.width.mm() - b.width.mm()).abs() <= 0.01 && (a.height.mm() - b.height.mm()).abs() <= 0.01
}

fn sizes_match_loose(a: Size, b: Size) -> bool {
    (a.width.mm() - b.width.mm()).abs() <= 0.25 && (a.height.mm() - b.height.mm()).abs() <= 0.25
}
