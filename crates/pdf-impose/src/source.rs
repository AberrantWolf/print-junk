//! Source geometry is resolved from immutable snapshots before placement.
use crate::preflight::block;
use crate::{FinishSizeBasis, ImposeError, PreflightIssue, ProductionOptions, Result, Rotation};
use pdf_geometry::{BoxOrigin, PageGeometry, PdfSourceSnapshot};
use pdf_units::{Insets, Rect, Size};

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
    pub finish_size: Size,
}

pub(crate) fn analyze_sources(
    documents: &[PdfSourceSnapshot],
    options: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) -> Result<SourceAnalysis> {
    let mut sources = Vec::new();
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
        for geometry in doc.geometry().iter().cloned() {
            let page = sources.len() + 1;
            let raw = match options.finish_size {
                FinishSizeBasis::ExplicitTrimBox => {
                    if geometry.trim_box.origin != BoxOrigin::Explicit {
                        issues.push(block(Some(page),"TrimBox is not explicit; select CropBox, MediaBox, or a custom finished size"));
                    }
                    geometry.trim_box.rect
                }
                FinishSizeBasis::CropBoxOverride => geometry.crop_box.rect,
                FinishSizeBasis::MediaBoxOverride => geometry.media_box,
                FinishSizeBasis::Custom(_) => geometry
                    .explicit_trim_box()
                    .unwrap_or(geometry.crop_box.rect),
            };
            let finish_rect = geometry.normalized_rect(raw);
            let bleed_rect = geometry.normalized_rect(geometry.bleed_box.rect);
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
                geometry,
                finish_rect,
                bleed_rect,
                available_bleed: available,
            });
        }
    }
    if sources.is_empty() {
        return Err(ImposeError::NoPages);
    }
    let finish_size = match options.finish_size {
        FinishSizeBasis::Custom(s) => s,
        _ => sources[0].finish_rect.size(),
    };
    if !matches!(options.finish_size, FinishSizeBasis::Custom(_)) {
        for (index, source) in sources.iter().enumerate().skip(1) {
            if !sizes_match(finish_size, source.finish_rect.size()) {
                issues.push(block(Some(index + 1),"finished size differs from the first page; choose a custom finished size to normalize the job"));
            }
        }
    }

    Ok(SourceAnalysis {
        pages: sources,
        finish_size,
    })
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
