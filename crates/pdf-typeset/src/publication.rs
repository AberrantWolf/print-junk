//! Orchestration over source-neutral publications.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use pj_document::{
    AnchorPlacement, Block, Diagnostic, FixedLayoutClass, GeneratedContent, Inline, InsertionPoint,
    LayoutIntent, PageLabel, PageSide, Publication, PublicationEdit, PublicationEditPlan, Severity,
    StructureId, StyleMode,
};
use pj_html::{
    FulgurLayoutEngine, HtmlBundle, HtmlLayoutEngine, HtmlLayoutOptions, HtmlProfile,
    XhtmlImageFit, prepare_xhtml_fragment_for_layout, xhtml_image_references,
    xhtml_stylesheet_references,
};
use scraper::{Html, Selector};

use crate::{
    ImportStats, OutlineEntry, PreparedDocument, SectionOverride, TypesetConfig, TypesetError,
    assemble_body, compile_prepared,
};

/// Complete request shared by CLI, GUI, and worker handlers.
#[derive(Debug, Clone)]
pub struct TypesetRequest {
    pub revision: u64,
    pub publication: Arc<Publication>,
    pub edits: Arc<PublicationEditPlan>,
    pub style_mode: StyleMode,
    pub config: TypesetConfig,
    pub overrides: HashMap<String, SectionOverride>,
    pub experimental_fixed_layout: bool,
}

/// Backend-neutral result including preflight information.
#[derive(Debug, Clone)]
pub struct TypesetOutput {
    pub revision: u64,
    pub pdf: Vec<u8>,
    pub outline: Vec<OutlineEntry>,
    pub anchors: Vec<AnchorPlacement>,
    pub page_labels: Vec<PageLabel>,
    pub stats: ImportStats,
    pub diagnostics: Vec<Diagnostic>,
    pub page_count: usize,
}

pub fn typeset_publication(request: &TypesetRequest) -> Result<TypesetOutput, TypesetError> {
    let reconciled_edits = request.edits.reconciled_for(&request.publication);
    let effective_publication = Arc::new(apply_publication_edits(
        &request.publication,
        &reconciled_edits,
    ));
    let mut effective_overrides = request.overrides.clone();
    apply_section_edits(
        &request.publication,
        &reconciled_edits,
        &mut effective_overrides,
    );
    let effective = TypesetRequest {
        revision: request.revision,
        publication: effective_publication,
        edits: Arc::new(PublicationEditPlan::default()),
        style_mode: request.style_mode,
        config: request.config.clone(),
        overrides: effective_overrides,
        experimental_fixed_layout: request.experimental_fixed_layout,
    };
    typeset_effective_publication(&effective)
}

/// Render a small source-local proof around one structure node. This is not a
/// substitute for whole-book pagination: its page numbers are deliberately
/// local. It exists so structure review stays responsive while the accurate
/// full publication continues rendering in the background.
pub fn typeset_publication_focus(
    request: &TypesetRequest,
    focus: &StructureId,
    neighboring_items: usize,
) -> Result<TypesetOutput, TypesetError> {
    let index = request
        .publication
        .reading_order_index_for_structure(focus)
        .ok_or_else(|| TypesetError::Unsupported(format!("unknown structure node {focus}")))?;
    let start = index.saturating_sub(neighboring_items);
    let end = (index + neighboring_items + 1).min(request.publication.reading_order.len());
    let mut publication = (*request.publication).clone();
    publication.reading_order = publication.reading_order[start..end].to_vec();
    publication.navigation.clear();
    for item in &mut publication.reading_order {
        item.page_start = None;
        item.page_side = None;
    }
    let mut config = request.config.clone();
    config.doc_title.clear();
    config.doc_author.clear();
    config.generate_toc = false;
    typeset_effective_publication(&TypesetRequest {
        revision: request.revision,
        publication: Arc::new(publication),
        edits: Arc::new(PublicationEditPlan::default()),
        style_mode: request.style_mode,
        config,
        overrides: HashMap::new(),
        experimental_fixed_layout: request.experimental_fixed_layout,
    })
}

fn typeset_effective_publication(request: &TypesetRequest) -> Result<TypesetOutput, TypesetError> {
    let has_fixed = request
        .publication
        .reading_order
        .iter()
        .any(|item| item.layout == LayoutIntent::Fixed);
    let prepared = semantic_prepared(&request.publication);
    let (pdf, resolved_anchors) = if has_fixed
        && request
            .publication
            .reading_order
            .iter()
            .all(|item| item.layout == LayoutIntent::Fixed)
        && request
            .publication
            .reading_order
            .iter()
            .all(|item| item.fixed_class == Some(FixedLayoutClass::StableFacsimile))
    {
        (render_facsimile(request)?, None)
    } else if request.style_mode == StyleMode::Publisher {
        if request
            .publication
            .reading_order
            .iter()
            .any(|item| item.media_type == "application/x-pj-contents")
        {
            let (pdf, anchors) = render_publisher_converged(request, &prepared.outline)?;
            (pdf, Some(anchors))
        } else {
            (render_publisher(request)?, None)
        }
    } else if has_fixed {
        return Err(TypesetError::Unsupported(
            "fixed-layout content cannot be silently retypeset; choose Publisher styling".into(),
        ));
    } else {
        (render_retypeset(request)?, None)
    };
    let pdf_document =
        lopdf::Document::load_mem(&pdf).map_err(|error| TypesetError::Pdf(error.to_string()))?;
    let page_count = pdf_document.get_pages().len();
    let mut anchors = resolved_anchors
        .unwrap_or_else(|| resolve_outline_anchors(&pdf_document, &prepared.outline));
    augment_item_anchors(&request.publication, &mut anchors);
    let mut diagnostics = request.publication.diagnostics.clone();
    diagnostics.extend(print_preflight(request));
    Ok(TypesetOutput {
        revision: request.revision,
        pdf,
        outline: prepared.outline,
        anchors,
        page_labels: (1..=page_count)
            .map(|physical_page| PageLabel {
                physical_page,
                label: physical_page.to_string(),
            })
            .collect(),
        stats: prepared.stats,
        diagnostics,
        page_count,
    })
}

fn resolve_outline_anchors(
    pdf: &lopdf::Document,
    outline: &[OutlineEntry],
) -> Vec<AnchorPlacement> {
    let Ok(toc) = pdf.get_toc() else {
        return Vec::new();
    };
    let mut cursor = 0;
    outline
        .iter()
        .filter_map(|entry| {
            let expected = normalized_outline_title(&entry.title);
            let relative = toc.toc[cursor..]
                .iter()
                .position(|candidate| normalized_outline_title(&candidate.title) == expected)?;
            cursor += relative + 1;
            let physical_page = toc.toc[cursor - 1].page;
            Some(AnchorPlacement {
                id: StructureId::new(entry.id.clone()),
                physical_page,
                page_label: Some(physical_page.to_string()),
            })
        })
        .collect()
}

fn normalized_outline_title(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn augment_item_anchors(publication: &Publication, anchors: &mut Vec<AnchorPlacement>) {
    for item in &publication.reading_order {
        if anchors.iter().any(|anchor| anchor.id.0 == item.id) {
            continue;
        }
        let Some(heading_id) = first_heading_id(&item.blocks) else {
            continue;
        };
        let Some(heading) = anchors.iter().find(|anchor| anchor.id.0 == heading_id) else {
            continue;
        };
        anchors.push(AnchorPlacement {
            id: StructureId::new(item.id.clone()),
            physical_page: heading.physical_page,
            page_label: heading.page_label.clone(),
        });
    }
}

fn first_heading_id(blocks: &[Block]) -> Option<&str> {
    for block in blocks {
        match block {
            Block::Heading { id, .. } => return Some(id),
            Block::Quote { blocks } => {
                if let Some(id) = first_heading_id(blocks) {
                    return Some(id);
                }
            }
            Block::List { items, .. } => {
                for blocks in items {
                    if let Some(id) = first_heading_id(blocks) {
                        return Some(id);
                    }
                }
            }
            Block::Paragraph { .. }
            | Block::Code { .. }
            | Block::Table { .. }
            | Block::ThematicBreak => {}
        }
    }
    None
}

fn apply_publication_edits(publication: &Publication, edits: &PublicationEditPlan) -> Publication {
    let mut publication = publication.clone();
    let original_ids: Vec<_> = publication
        .reading_order
        .iter()
        .map(|item| StructureId::new(item.id.clone()))
        .collect();
    let mut excluded = BTreeSet::new();
    let mut generated = Vec::<(usize, pj_document::ContentItem)>::new();
    for operation in &edits.operations {
        match operation {
            PublicationEdit::SetIncluded { target, included } if original_ids.contains(target) => {
                if *included {
                    excluded.remove(target);
                } else {
                    excluded.insert(target.clone());
                }
            }
            PublicationEdit::Insert { id, point, content } => {
                generated.push((
                    insertion_index(point, &original_ids),
                    generated_item(id, content, &publication),
                ));
            }
            PublicationEdit::ReplaceRange { id, range, content } => {
                let start = original_ids
                    .iter()
                    .position(|candidate| candidate == &range.start);
                let end = original_ids
                    .iter()
                    .position(|candidate| candidate == &range.end);
                if let (Some(start), Some(end)) = (start, end) {
                    for target in &original_ids[start.min(end)..=start.max(end)] {
                        excluded.insert(target.clone());
                    }
                    generated.push((start.min(end), generated_item(id, content, &publication)));
                }
            }
            PublicationEdit::SetIncluded { .. }
            | PublicationEdit::SetPageStart { .. }
            | PublicationEdit::SetTitle { .. }
            | PublicationEdit::SetLevel { .. } => {}
        }
    }
    publication
        .reading_order
        .retain(|item| !excluded.contains(&StructureId::new(item.id.clone())));
    generated.sort_by_key(|(index, _)| *index);
    for (offset, (original_index, item)) in generated.into_iter().enumerate() {
        let preceding_excluded = original_ids[..original_index.min(original_ids.len())]
            .iter()
            .filter(|id| excluded.contains(*id))
            .count();
        let index = original_index
            .saturating_sub(preceding_excluded)
            .saturating_add(offset)
            .min(publication.reading_order.len());
        publication.reading_order.insert(index, item);
    }
    for item in &mut publication.reading_order {
        let item_id = StructureId::new(item.id.clone());
        if let Some(value) = edits.page_start(&item_id) {
            item.page_start = value;
        }
        if let Some(title) = edits.title_override(&item_id) {
            item.title = Some(title.to_owned());
        }
        apply_block_edits(&mut item.blocks, edits);
    }
    publication
}

fn insertion_index(point: &InsertionPoint, ids: &[StructureId]) -> usize {
    match point {
        InsertionPoint::Beginning => 0,
        InsertionPoint::End => ids.len(),
        InsertionPoint::Before { target } => ids
            .iter()
            .position(|candidate| candidate == target)
            .unwrap_or(ids.len()),
        InsertionPoint::After { target } => ids
            .iter()
            .position(|candidate| candidate == target)
            .map_or(ids.len(), |index| index + 1),
    }
}

fn generated_item(
    id: &StructureId,
    content: &GeneratedContent,
    publication: &Publication,
) -> pj_document::ContentItem {
    let (media_type, title, page_start, blocks) = match content {
        GeneratedContent::Contents(options) => (
            "application/x-pj-contents",
            Some(options.title.clone()),
            Some(pj_document::PageStart::Next),
            vec![Block::Code {
                language: Some("pj-contents-depth".into()),
                text: options.depth.to_string(),
            }],
        ),
        GeneratedContent::TitlePage(options) => {
            let title = options
                .title
                .clone()
                .or_else(|| publication.metadata.title.clone())
                .unwrap_or_else(|| "Untitled".into());
            let creators = if options.creators.is_empty() {
                publication.metadata.creators.clone()
            } else {
                options.creators.clone()
            };
            let mut blocks = vec![Block::Heading {
                id: format!("{}-title", id.0),
                level: 1,
                content: vec![Inline::Text(title.clone())],
                page_start: None,
            }];
            if !creators.is_empty() {
                blocks.push(Block::Paragraph {
                    content: vec![Inline::Text(creators.join(", "))],
                });
            }
            ("application/x-pj-title-page", Some(title), None, blocks)
        }
        GeneratedContent::IntentionalBlank => (
            "application/x-pj-blank",
            Some("Intentional blank".into()),
            Some(pj_document::PageStart::Next),
            Vec::new(),
        ),
        GeneratedContent::PageBreak(start) => (
            "application/x-pj-page-break",
            Some("Page break".into()),
            Some(*start),
            Vec::new(),
        ),
    };
    pj_document::ContentItem {
        id: id.0.clone(),
        title,
        href: format!("pj-generated:{}", id.0),
        media_type: media_type.into(),
        layout: LayoutIntent::Reflowable,
        page_start,
        fixed_class: None,
        viewport: None,
        page_side: None,
        blocks,
    }
}

fn apply_block_edits(blocks: &mut Vec<Block>, edits: &PublicationEditPlan) {
    blocks.retain(|block| match block {
        Block::Heading { id, .. } => edits.included(&StructureId::new(id.clone())),
        _ => true,
    });
    for block in blocks {
        match block {
            Block::Heading {
                id,
                level,
                content,
                page_start,
            } => {
                let id = StructureId::new(id.clone());
                if let Some(value) = edits.page_start(&id) {
                    *page_start = value;
                }
                *level = edits.level(&id, *level);
                let fallback = plain_text(content);
                let title = edits.title(&id, &fallback);
                if title != fallback {
                    *content = vec![Inline::Text(title.to_owned())];
                }
            }
            Block::Quote { blocks } => apply_block_edits(blocks, edits),
            Block::List { items, .. } => {
                for blocks in items {
                    apply_block_edits(blocks, edits);
                }
            }
            Block::Paragraph { .. }
            | Block::Code { .. }
            | Block::Table { .. }
            | Block::ThematicBreak => {}
        }
    }
}

fn apply_section_edits(
    publication: &Publication,
    edits: &PublicationEditPlan,
    overrides: &mut HashMap<String, SectionOverride>,
) {
    let ordered: Vec<_> = publication
        .structure()
        .into_iter()
        .map(|node| node.id)
        .collect();
    for operation in &edits.operations {
        match operation {
            PublicationEdit::SetIncluded { target, included } => {
                overrides.entry(target.0.clone()).or_default().hidden = !included;
            }
            PublicationEdit::SetPageStart { target, value } => {
                overrides.entry(target.0.clone()).or_default().page_start = *value;
            }
            PublicationEdit::ReplaceRange { range, .. } => {
                let start = ordered.iter().position(|id| id == &range.start);
                let end = ordered.iter().position(|id| id == &range.end);
                if let (Some(start), Some(end)) = (start, end) {
                    for id in &ordered[start.min(end)..=start.max(end)] {
                        overrides.entry(id.0.clone()).or_default().hidden = true;
                    }
                }
            }
            PublicationEdit::SetTitle { .. }
            | PublicationEdit::SetLevel { .. }
            | PublicationEdit::Insert { .. } => {}
        }
    }
}

fn print_preflight(request: &TypesetRequest) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let (width_pt, height_pt) = request
        .config
        .page_size
        .dimensions_pt_with_orientation(request.config.orientation);
    let width_in = width_pt / 72.0;
    let height_in = height_pt / 72.0;
    let mut ratios = Vec::new();
    for item in &request.publication.reading_order {
        let Some(viewport) = item.viewport else {
            continue;
        };
        ratios.push(viewport.aspect_ratio());
        if item.layout == LayoutIntent::Fixed
            && item.media_type.starts_with("image/")
            && item.media_type != "image/svg+xml"
        {
            let ppi = (viewport.width / width_in).min(viewport.height / height_in);
            diagnostics.push(Diagnostic {
                severity: if ppi < 300.0 {
                    Severity::Warning
                } else {
                    Severity::Info
                },
                code: "fixed-raster-ppi".into(),
                message: format!("effective resolution at selected trim: {ppi:.0} PPI"),
                resource: Some(item.href.clone()),
                location: None,
            });
        }
    }
    if let Some(first) = ratios.first().copied()
        && ratios
            .iter()
            .skip(1)
            .any(|ratio| ((ratio / first) - 1.0).abs() > 0.01)
    {
        diagnostics.push(Diagnostic::warning(
            "mixed-trim-ratios",
            "fixed-layout pages use multiple source aspect ratios and will have different fitted margins",
        ));
    }
    diagnostics
}

fn render_retypeset(request: &TypesetRequest) -> Result<Vec<u8>, TypesetError> {
    let mut prepared = semantic_prepared(&request.publication);
    prepared.body =
        assemble_body(&prepared.body, &prepared.outline, &request.overrides).into_owned();
    compile_prepared(&prepared, &request.config)
}

fn semantic_prepared(publication: &Publication) -> PreparedDocument {
    let mut body = String::new();
    let mut outline = Vec::new();
    for item in &publication.reading_order {
        if let Some(start) = item.page_start {
            render_page_start(start, &mut body);
        }
        if item.media_type == "application/x-pj-contents" {
            let depth = item
                .blocks
                .iter()
                .find_map(|block| match block {
                    Block::Code { language, text }
                        if language.as_deref() == Some("pj-contents-depth") =>
                    {
                        text.parse::<u8>().ok()
                    }
                    _ => None,
                })
                .unwrap_or(3);
            let title = item.title.as_deref().unwrap_or("Contents");
            let _ = writeln!(
                body,
                "#outline(title: [{}], depth: {depth})\n",
                crate::markup::escape_inline(title)
            );
            continue;
        }
        if item.media_type == "application/x-pj-blank" {
            body.push_str("#pagebreak()\n#pagebreak()\n");
            continue;
        }
        if item.media_type == "application/x-pj-page-break" {
            continue;
        }
        if let Some(title) = &item.title
            && !item
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Heading { .. }))
        {
            outline.push(OutlineEntry {
                id: item.id.clone(),
                level: 1,
                title: title.clone(),
                offset: body.len(),
            });
            let _ = writeln!(body, "= {}\n", crate::markup::escape_inline(title));
        }
        for block in &item.blocks {
            render_block(block, &mut body, &mut outline);
        }
    }
    let assets = publication
        .assets
        .iter()
        .map(|asset| (asset.name.clone(), asset.bytes.clone()))
        .collect();
    PreparedDocument {
        body,
        assets,
        outline,
        title: publication.metadata.title.clone(),
        stats: ImportStats::default(),
    }
}

fn render_page_start(start: pj_document::PageStart, body: &mut String) {
    match start {
        pj_document::PageStart::Continue => {}
        pj_document::PageStart::Next => body.push_str("#pagebreak(weak: true)\n"),
        pj_document::PageStart::Recto => {
            body.push_str("#pagebreak(weak: true, to: \"odd\")\n");
        }
        pj_document::PageStart::Verso => {
            body.push_str("#pagebreak(weak: true, to: \"even\")\n");
        }
    }
}

fn render_block(block: &Block, body: &mut String, outline: &mut Vec<OutlineEntry>) {
    match block {
        Block::Heading {
            id,
            level,
            content,
            page_start,
        } => {
            if let Some(start) = page_start {
                render_page_start(*start, body);
            }
            outline.push(OutlineEntry {
                id: id.clone(),
                level: *level,
                title: plain_text(content),
                offset: body.len(),
            });
            let _ = writeln!(
                body,
                "{} {}\n",
                "=".repeat(usize::from(*level)),
                render_inlines(content)
            );
        }
        Block::Paragraph { content } => {
            let _ = writeln!(body, "{}\n", render_inlines(content));
        }
        Block::Code { language, text } => {
            let language = language.as_deref().unwrap_or_default();
            let _ = writeln!(body, "```{language}\n{text}\n```\n");
        }
        Block::Quote { blocks } => {
            body.push_str("#quote(block: true)[\n");
            for block in blocks {
                render_block(block, body, outline);
            }
            body.push_str("]\n");
        }
        Block::List { ordered, items } => {
            for item in items {
                body.push_str(if *ordered { "+ " } else { "- " });
                for block in item {
                    render_block(block, body, outline);
                }
            }
            body.push('\n');
        }
        Block::Table { header, rows } => {
            let columns = header
                .len()
                .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                .max(1);
            let _ = writeln!(body, "#table(columns: {columns},");
            if !header.is_empty() {
                body.push_str("  table.header(");
                for cell in header {
                    let _ = write!(body, "[{}],", render_inlines(cell));
                }
                body.push_str("),\n");
            }
            for cell in rows.iter().flatten() {
                let _ = writeln!(body, "  [{}],", render_inlines(cell));
            }
            body.push_str(")\n");
        }
        Block::ThematicBreak => body.push_str("#line(length: 100%)\n"),
    }
}

fn render_inlines(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text(text) => crate::markup::escape_inline(text),
            // Explicit content functions remain well-formed when HTML style
            // spans touch an adjacent OCR word without whitespace. Typst's
            // shorthand `_..._` / `*...*` delimiters do not.
            Inline::Emphasis(content) => format!("#emph[{}]", render_inlines(content)),
            Inline::Strong(content) => format!("#strong[{}]", render_inlines(content)),
            Inline::Code(text) => format!("`{}`", text.replace('`', "\\`")),
            Inline::Link { href, content } => {
                format!(
                    "#link(\"{}\")[{}]",
                    escape_string(href),
                    render_inlines(content)
                )
            }
            Inline::Image { src, alt } => format!(
                "#figure(image(\"{}\", width: 100%), caption: [{}])",
                escape_string(src),
                crate::markup::escape_inline(alt)
            ),
            Inline::Math(math) => format!("${}$", math.replace('$', "\\$")),
        })
        .collect()
}

fn plain_text(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text(value) | Inline::Code(value) | Inline::Math(value) => value.clone(),
            Inline::Emphasis(content) | Inline::Strong(content) | Inline::Link { content, .. } => {
                plain_text(content)
            }
            Inline::Image { alt, .. } => alt.clone(),
        })
        .collect()
}

fn escape_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn render_publisher(request: &TypesetRequest) -> Result<Vec<u8>, TypesetError> {
    render_publisher_with_labels(request, None)
}

fn render_publisher_converged(
    request: &TypesetRequest,
    outline: &[OutlineEntry],
) -> Result<(Vec<u8>, Vec<AnchorPlacement>), TypesetError> {
    let mut labels = HashMap::<String, usize>::new();
    let mut last_pdf = Vec::new();
    for _ in 0..4 {
        let pdf = render_publisher_with_labels(request, Some(&labels))?;
        let document = lopdf::Document::load_mem(&pdf)
            .map_err(|error| TypesetError::Pdf(error.to_string()))?;
        let anchors = resolve_outline_anchors(&document, outline);
        let next: HashMap<_, _> = anchors
            .iter()
            .map(|anchor| (anchor.id.0.clone(), anchor.physical_page))
            .collect();
        last_pdf = pdf;
        if !labels.is_empty() && labels == next {
            return Ok((last_pdf, anchors));
        }
        labels = next;
    }
    if labels.is_empty() {
        return Err(TypesetError::Publisher(
            "generated contents could not resolve publication anchors".into(),
        ));
    }
    Err(TypesetError::Publisher(format!(
        "generated contents did not stabilize after four layout passes (last preview was {} bytes)",
        last_pdf.len()
    )))
}

fn render_publisher_with_labels(
    request: &TypesetRequest,
    page_numbers: Option<&HashMap<String, usize>>,
) -> Result<Vec<u8>, TypesetError> {
    for item in &request.publication.reading_order {
        match item.fixed_class {
            Some(FixedLayoutClass::Unsupported) => {
                return Err(TypesetError::Unsupported(format!(
                    "{} is not a renderable fixed-layout page",
                    item.href
                )));
            }
            Some(FixedLayoutClass::ExperimentalComplex) if !request.experimental_fixed_layout => {
                return Err(TypesetError::Unsupported(format!(
                    "{} requires the experimental complex fixed-layout option",
                    item.href
                )));
            }
            _ => {}
        }
    }

    let (page_width_mm, page_height_mm) = request
        .config
        .page_size
        .dimensions_with_orientation(request.config.orientation);
    let content_width_mm =
        (page_width_mm - request.config.margin_inner_mm - request.config.margin_outer_mm).max(1.0);
    // Reserve 40% of the content height for a figure's surrounding flow,
    // publisher-supplied margins, and caption. The raster itself is fitted
    // explicitly because Fulgur 0.6 can discard a replaced element whose CSS
    // box exceeds the remaining page width/height.
    let content_height_mm =
        (page_height_mm - request.config.margin_top_mm - request.config.margin_bottom_mm).max(1.0);
    let content_image_height_mm = content_height_mm * 0.6;
    let image_fit = XhtmlImageFit {
        max_width_px: mm_to_css_px(content_width_mm),
        max_height_px: mm_to_css_px(content_image_height_mm),
    };

    let mut styles = String::new();
    let mut stylesheet_refs = BTreeSet::new();
    for level in 1..=6_u8 {
        if let Some(value) = request
            .config
            .heading_style(level)
            .page_start
            .css_break_before()
        {
            let _ = writeln!(styles, "h{level} {{ break-before: {value}; }}");
        }
    }
    for (id, section) in &request.overrides {
        let selector = css_id(id);
        if section.hidden {
            let _ = writeln!(styles, "#{selector} {{ display: none !important; }}");
        }
        if let Some(start) = section.page_start {
            let value = start.css_break_before().unwrap_or("auto");
            let _ = writeln!(
                styles,
                "#{selector} {{ break-before: {value} !important; }}"
            );
        }
    }
    let mut body = String::new();
    for item in &request.publication.reading_order {
        let mut references_resolved = false;
        let mut fragment = if item.media_type == "application/x-pj-contents" {
            publisher_contents(&request.publication, item, page_numbers)
        } else if item.media_type == "application/x-pj-blank"
            || item.media_type == "application/x-pj-page-break"
        {
            String::new()
        } else if item.layout == LayoutIntent::Fixed
            && item.fixed_class == Some(FixedLayoutClass::StableFacsimile)
            && let Some(reference) = stable_facsimile_reference(item, &request.publication)
        {
            references_resolved = true;
            let (width_mm, height_mm, top_mm) = fitted_facsimile_geometry(item, &request.config);
            format!(
                "<img src=\"{}\" alt=\"\" style=\"display:block;width:{width_mm}mm;height:{height_mm}mm;margin:{top_mm}mm auto 0\">",
                html_escape(&reference),
            )
        } else {
            let asset = request.publication.assets.get(&item.href).ok_or_else(|| {
                TypesetError::Unsupported(format!("missing spine resource {}", item.href))
            })?;
            if item.media_type.starts_with("image/") && item.media_type != "image/svg+xml" {
                format!("<img src=\"{}\" alt=\"\">", item.href)
            } else {
                let source = std::str::from_utf8(&asset.bytes).map_err(|_| {
                    TypesetError::Unsupported(format!("spine resource is not text: {}", item.href))
                })?;
                let document = Html::parse_document(source);
                let style_selector = Selector::parse("style").expect("static selector");
                for style in document.select(&style_selector) {
                    styles.push_str(&style.inner_html());
                    styles.push('\n');
                }
                if item.media_type == "application/xhtml+xml" {
                    stylesheet_refs.extend(
                        xhtml_stylesheet_references(source, &item.href).unwrap_or_default(),
                    );
                    let prepared = prepare_xhtml_fragment_for_layout(
                        source,
                        &item.href,
                        &request.publication.assets,
                        image_fit,
                    )
                    .map_err(|error| TypesetError::Publisher(error.to_string()))?;
                    references_resolved = true;
                    prepared.body
                } else {
                    let body_selector = Selector::parse("body").expect("static selector");
                    document
                        .select(&body_selector)
                        .next()
                        .map_or_else(|| source.to_string(), |node| node.inner_html())
                }
            }
        };
        if let Some(title) = &item.title
            && !item
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Heading { .. }))
            && !item.media_type.starts_with("application/x-pj-")
        {
            fragment = format!(
                "<h1 id=\"{}\" class=\"pj-structure-anchor\">{}</h1>{fragment}",
                html_escape(&item.id),
                html_escape(title)
            );
        }
        let inherited_start = request
            .overrides
            .get(&item.id)
            .and_then(|section| section.page_start);
        let start = inherited_start.map_or_else(
            || match item.page_start {
                Some(value) => value.css_break_before().unwrap_or("auto"),
                None => match item.page_side {
                    Some(PageSide::Recto) => "right",
                    Some(PageSide::Verso) => "left",
                    None => "auto",
                },
            },
            |start| start.css_break_before().unwrap_or("auto"),
        );
        let class = if item.layout == LayoutIntent::Fixed {
            "pj-spine pj-fixed"
        } else if item.media_type == "application/x-pj-blank" {
            "pj-spine pj-blank"
        } else if item.media_type == "application/x-pj-contents" {
            "pj-spine pj-generated-contents"
        } else {
            "pj-spine"
        };
        let fixed_height = if item.layout == LayoutIntent::Fixed {
            let (_, page_height_mm) = request
                .config
                .page_size
                .dimensions_with_orientation(request.config.orientation);
            format!(
                ";height:{}mm;overflow:hidden",
                (page_height_mm - request.config.margin_top_mm - request.config.margin_bottom_mm)
                    .max(1.0)
            )
        } else {
            String::new()
        };
        let fragment = if references_resolved {
            fragment
        } else {
            absolutize_references(&fragment, &item.href, &request.publication)
        };
        let _ = write!(
            body,
            "<section id=\"{}\" class=\"{class}\" style=\"break-before:{start}{fixed_height}\">{}</section>",
            html_escape(&item.id),
            fragment
        );
    }
    let title = html_escape(
        request
            .publication
            .metadata
            .title
            .as_deref()
            .unwrap_or_default(),
    );
    let author = html_escape(&request.publication.metadata.creators.join(", "));
    let compatibility_styles = pj_html::PUBLISHER_COMPATIBILITY_CSS;
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title><meta name=\"author\" content=\"{author}\"><style>{styles}\n{compatibility_styles}\nbody{{margin:0!important;padding:0!important;width:auto!important}} .pj-spine figure,.pj-spine [role=figure]{{width:auto!important;max-width:100%!important;page-break-inside:avoid!important}} .pj-fixed{{break-after:page}} .pj-blank{{height:100vh;break-after:page}} .pj-structure-anchor{{font-size:0;line-height:0;height:0;margin:0;padding:0;overflow:hidden;color:transparent}} .pj-generated-contents ol{{list-style:none;padding:0}} .pj-generated-contents li{{display:flex;gap:1em}} .pj-generated-contents a{{flex:1}}</style></head><body>{body}</body></html>"
    );
    let bundle = HtmlBundle {
        html,
        base: String::new(),
        profile: HtmlProfile::Epub,
        stylesheets: stylesheet_refs.into_iter().collect(),
    };
    FulgurLayoutEngine
        .render(
            &bundle,
            &request.publication.assets,
            &HtmlLayoutOptions {
                width_mm: page_width_mm,
                height_mm: page_height_mm,
                margin_top_mm: request.config.margin_top_mm,
                margin_right_mm: request.config.margin_outer_mm,
                margin_bottom_mm: request.config.margin_bottom_mm,
                margin_left_mm: request.config.margin_inner_mm,
                experimental_fixed_layout: request.experimental_fixed_layout,
            },
        )
        .map_err(|error| TypesetError::Publisher(error.to_string()))
        .and_then(|rendered| crate::finalize_pdf(&rendered.pdf))
        .and_then(|pdf| crate::add_page_numbers(&pdf, &request.config))
}

fn mm_to_css_px(value: f32) -> u32 {
    (value * 96.0 / 25.4).floor().max(1.0) as u32
}

fn publisher_contents(
    publication: &Publication,
    contents: &pj_document::ContentItem,
    page_numbers: Option<&HashMap<String, usize>>,
) -> String {
    let mut entries = Vec::new();
    for item in &publication.reading_order {
        if item.id == contents.id || item.media_type.starts_with("application/x-pj-") {
            continue;
        }
        if let Some(title) = &item.title {
            entries.push((item.id.clone(), title.clone(), 1_u8));
        }
        collect_publisher_headings(&item.blocks, &mut entries);
    }
    let mut html = format!(
        "<h1>{}</h1><ol>",
        html_escape(contents.title.as_deref().unwrap_or("Contents"))
    );
    for (id, title, level) in entries {
        let number = page_numbers
            .and_then(|numbers| numbers.get(&id))
            .map_or_else(|| "…".into(), usize::to_string);
        let _ = write!(
            html,
            "<li style=\"margin-left:{}em\"><a href=\"#{}\">{}</a><span>{number}</span></li>",
            level.saturating_sub(1),
            html_escape(&id),
            html_escape(&title)
        );
    }
    html.push_str("</ol>");
    html
}

fn collect_publisher_headings(blocks: &[Block], entries: &mut Vec<(String, String, u8)>) {
    for block in blocks {
        match block {
            Block::Heading {
                id, level, content, ..
            } => {
                entries.push((id.clone(), plain_text(content), *level));
            }
            Block::Quote { blocks } => collect_publisher_headings(blocks, entries),
            Block::List { items, .. } => {
                for blocks in items {
                    collect_publisher_headings(blocks, entries);
                }
            }
            Block::Paragraph { .. }
            | Block::Code { .. }
            | Block::Table { .. }
            | Block::ThematicBreak => {}
        }
    }
}

fn css_id(id: &str) -> String {
    id.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character.to_string()
            } else {
                format!("\\{:x} ", u32::from(character))
            }
        })
        .collect()
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn absolutize_references(fragment: &str, item_href: &str, publication: &Publication) -> String {
    let mut result = fragment.to_string();
    let dir = Path::new(item_href)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default();
    for asset in publication.assets.iter() {
        let Some(relative) = asset
            .name
            .strip_prefix(dir)
            .and_then(|value| value.strip_prefix('/'))
        else {
            continue;
        };
        for attribute in ["src", "href"] {
            result = result.replace(
                &format!("{attribute}=\"{relative}\""),
                &format!("{attribute}=\"{}\"", asset.name),
            );
            result = result.replace(
                &format!("{attribute}='{relative}'"),
                &format!("{attribute}='{}'", asset.name),
            );
        }
    }
    result
}

fn fitted_facsimile_geometry(
    item: &pj_document::ContentItem,
    config: &TypesetConfig,
) -> (f32, f32, f32) {
    let (page_width_mm, page_height_mm) = config
        .page_size
        .dimensions_with_orientation(config.orientation);
    let box_width = (page_width_mm - config.margin_inner_mm - config.margin_outer_mm).max(1.0);
    let box_height = (page_height_mm - config.margin_top_mm - config.margin_bottom_mm).max(1.0);
    let ratio = item.viewport.map_or(box_width / box_height, |viewport| {
        viewport.width / viewport.height
    });
    let (width, height) = if ratio > box_width / box_height {
        (box_width, box_width / ratio)
    } else {
        (box_height * ratio, box_height)
    };
    (width, height, ((box_height - height) / 2.0).max(0.0))
}

fn stable_facsimile_reference(
    item: &pj_document::ContentItem,
    publication: &Publication,
) -> Option<String> {
    if item.media_type.starts_with("image/") {
        return publication
            .assets
            .get(&item.href)
            .map(|_| item.href.clone());
    }
    let source = publication
        .assets
        .get(&item.href)
        .and_then(|asset| std::str::from_utf8(&asset.bytes).ok())?;
    xhtml_image_references(source, &item.href)
        .ok()?
        .into_iter()
        .find(|resolved| publication.assets.get(resolved).is_some())
}

fn render_facsimile(request: &TypesetRequest) -> Result<Vec<u8>, TypesetError> {
    let publication = &request.publication;
    let config = &request.config;
    let mut body = String::new();
    let mut assets = Vec::new();
    for (index, item) in publication.reading_order.iter().enumerate() {
        let override_start = request
            .overrides
            .get(&item.id)
            .and_then(|section| section.page_start);
        if index > 0 || item.page_side.is_some() || override_start.is_some() {
            match override_start {
                Some(pj_document::PageStart::Continue) if index == 0 => {}
                Some(pj_document::PageStart::Continue | pj_document::PageStart::Next) => {
                    body.push_str("#pagebreak()\n");
                }
                Some(pj_document::PageStart::Recto) => {
                    body.push_str("#pagebreak(to: \"odd\")\n");
                }
                Some(pj_document::PageStart::Verso) => {
                    body.push_str("#pagebreak(to: \"even\")\n");
                }
                None => match item.page_side {
                    Some(PageSide::Recto) => body.push_str("#pagebreak(to: \"odd\")\n"),
                    Some(PageSide::Verso) => body.push_str("#pagebreak(to: \"even\")\n"),
                    None => body.push_str("#pagebreak()\n"),
                },
            }
        }
        let (name, bytes) = facsimile_asset(item, publication)?;
        assets.push((name.clone(), bytes));
        let _ = writeln!(
            body,
            "#align(center + horizon, image(\"{}\", width: 100%, height: 100%, fit: \"contain\"))",
            escape_string(&name)
        );
    }
    let mut full_page = config.clone();
    full_page.margin_top_mm = 0.0;
    full_page.margin_bottom_mm = 0.0;
    full_page.margin_inner_mm = 0.0;
    full_page.margin_outer_mm = 0.0;
    compile_prepared(
        &PreparedDocument {
            body,
            assets,
            outline: Vec::new(),
            title: publication.metadata.title.clone(),
            stats: ImportStats::default(),
        },
        &full_page,
    )
}

fn facsimile_asset(
    item: &pj_document::ContentItem,
    publication: &Publication,
) -> Result<(String, Vec<u8>), TypesetError> {
    if item.media_type.starts_with("image/") {
        let asset = publication.assets.get(&item.href).ok_or_else(|| {
            TypesetError::Unsupported(format!("missing page asset {}", item.href))
        })?;
        return Ok((asset.name.clone(), asset.bytes.clone()));
    }
    let source = publication
        .assets
        .get(&item.href)
        .and_then(|asset| std::str::from_utf8(&asset.bytes).ok())
        .ok_or_else(|| TypesetError::Unsupported(format!("missing page source {}", item.href)))?;
    if item.media_type == "image/svg+xml" {
        return Ok((item.href.clone(), source.as_bytes().to_vec()));
    }
    let document = Html::parse_document(source);
    let image_selector = Selector::parse("body img[src]").expect("static selector");
    if let Some(image) = document.select(&image_selector).next() {
        let relative = image.value().attr("src").unwrap_or_default();
        let path = Path::new(&item.href)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(relative)
            .to_string_lossy()
            .replace('\\', "/");
        let asset = publication
            .assets
            .get(&path)
            .ok_or_else(|| TypesetError::Unsupported(format!("missing comic image {path}")))?;
        return Ok((asset.name.clone(), asset.bytes.clone()));
    }
    let svg_selector = Selector::parse("body svg").expect("static selector");
    if let Some(svg) = document.select(&svg_selector).next() {
        return Ok((
            format!("pj-inline-{}.svg", item.id),
            svg.html().into_bytes(),
        ));
    }
    Err(TypesetError::Unsupported(format!(
        "{} has no facsimile image",
        item.href
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use pj_document::{ContentItem, LayoutIntent, SourceRef, Viewport};

    #[test]
    fn semantic_text_escapes_every_typst_markup_delimiter() {
        let publication = Publication {
            reading_order: vec![ContentItem {
                id: "body".into(),
                title: None,
                href: "body.xhtml".into(),
                media_type: "application/xhtml+xml".into(),
                layout: LayoutIntent::Reflowable,
                page_start: None,
                fixed_class: None,
                viewport: None,
                page_side: None,
                blocks: vec![Block::Paragraph {
                    content: vec![Inline::Text(
                        "literal `tick`, ^caret, ~tilde, =equals, +plus, -minus, [brackets]".into(),
                    )],
                }],
            }],
            ..Publication::default()
        };
        let output = typeset_publication(&TypesetRequest {
            revision: 1,
            publication: Arc::new(publication),
            edits: Arc::new(PublicationEditPlan::default()),
            style_mode: StyleMode::Retypeset,
            config: TypesetConfig::default(),
            overrides: HashMap::new(),
            experimental_fixed_layout: false,
        })
        .expect("literal source punctuation must not become Typst syntax");
        assert_eq!(output.page_count, 1);
    }

    #[test]
    fn focused_proof_limits_layout_to_item_and_neighbors() {
        let publication = Publication {
            reading_order: (0..5)
                .map(|index| ContentItem {
                    id: format!("item-{index}"),
                    title: Some(format!("Item {index}")),
                    href: format!("item-{index}.xhtml"),
                    media_type: "application/xhtml+xml".into(),
                    layout: LayoutIntent::Reflowable,
                    page_start: None,
                    fixed_class: None,
                    viewport: None,
                    page_side: None,
                    blocks: vec![Block::Paragraph {
                        content: vec![Inline::Text(format!("Body {index}"))],
                    }],
                })
                .collect(),
            ..Publication::default()
        };
        let request = TypesetRequest {
            revision: 7,
            publication: Arc::new(publication),
            edits: Arc::new(PublicationEditPlan::default()),
            style_mode: StyleMode::Retypeset,
            config: TypesetConfig::default(),
            overrides: HashMap::new(),
            experimental_fixed_layout: false,
        };
        let output = typeset_publication_focus(&request, &StructureId::new("item-2"), 1)
            .expect("small local proof");
        assert_eq!(output.revision, 7);
        assert_eq!(output.outline.len(), 3);
        assert_eq!(output.outline[0].id, "item-1");
        assert_eq!(output.outline[2].id, "item-3");
        assert!(
            output
                .anchors
                .iter()
                .any(|anchor| anchor.id == StructureId::new("item-2"))
        );
    }

    #[test]
    fn raster_facsimile_is_one_uncropped_trim_page_with_ppi_preflight() {
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DAAAAEAQEARwbK3gAAAABJRU5ErkJggg==")
            .unwrap();
        let mut publication = Publication {
            source: Some(SourceRef::Embedded {
                name: "comic.epub".into(),
            }),
            ..Publication::default()
        };
        publication
            .assets
            .insert("page.png", Some("image/png".into()), png);
        publication.reading_order.push(ContentItem {
            id: "page-1".into(),
            title: None,
            href: "page.png".into(),
            media_type: "image/png".into(),
            layout: LayoutIntent::Fixed,
            page_start: None,
            fixed_class: Some(FixedLayoutClass::StableFacsimile),
            viewport: Some(Viewport {
                width: 1.0,
                height: 1.0,
            }),
            page_side: None,
            blocks: Vec::new(),
        });
        let output = typeset_publication(&TypesetRequest {
            revision: 1,
            publication: Arc::new(publication),
            edits: Arc::new(PublicationEditPlan::default()),
            style_mode: StyleMode::Publisher,
            config: TypesetConfig::default(),
            overrides: HashMap::new(),
            experimental_fixed_layout: false,
        })
        .unwrap();
        assert_eq!(output.page_count, 1);
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "fixed-raster-ppi")
        );
        let document = lopdf::Document::load_mem(&output.pdf).unwrap();
        let geometry = pdf_geometry::analyze_document(&document).unwrap();
        assert_eq!(geometry.len(), 1);
        assert_eq!(
            geometry[0].trim_box.origin,
            pdf_geometry::BoxOrigin::Explicit
        );
    }

    #[test]
    fn publisher_a5_retains_an_oversized_reflowable_raster() {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_luma8(504, 800)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();

        let xhtml = br#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml">
              <head><style>body{margin:10%}.fig{width:504px;text-align:center}.fig img{width:100%;height:auto}</style></head>
              <body><p>Front matter</p><div class="fig" role="figure"><img src="large.png"/><p>THE ILLUSTRATION CAPTION</p></div></body>
            </html>"#;
        let mut publication = Publication::default();
        publication.assets.insert(
            "OEBPS/chapter.xhtml",
            Some("application/xhtml+xml".into()),
            xhtml.to_vec(),
        );
        publication.assets.insert(
            "OEBPS/large.png",
            Some("image/png".into()),
            encoded.into_inner(),
        );
        publication.reading_order.push(ContentItem {
            id: "chapter".into(),
            title: None,
            href: "OEBPS/chapter.xhtml".into(),
            media_type: "application/xhtml+xml".into(),
            layout: LayoutIntent::Reflowable,
            page_start: None,
            fixed_class: None,
            viewport: None,
            page_side: None,
            blocks: Vec::new(),
        });

        let output = typeset_publication(&TypesetRequest {
            revision: 1,
            publication: Arc::new(publication),
            edits: Arc::new(PublicationEditPlan::default()),
            style_mode: StyleMode::Publisher,
            config: TypesetConfig::default(),
            overrides: HashMap::new(),
            experimental_fixed_layout: false,
        })
        .unwrap();
        let document = lopdf::Document::load_mem(&output.pdf).unwrap();
        let image_objects = document
            .objects
            .values()
            .filter(|object| {
                let lopdf::Object::Stream(stream) = object else {
                    return false;
                };
                matches!(
                    stream.dict.get(b"Subtype"),
                    Ok(lopdf::Object::Name(name)) if name.as_slice() == b"Image"
                )
            })
            .count();
        assert_eq!(image_objects, 1, "publisher PDF silently dropped its image");
    }

    #[test]
    fn resolves_xhtml_svg_image_facsimile_reference() {
        let wrapper = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 500 763"><image xlink:href="images/cover.jpg"/></svg></body></html>"#;
        let mut publication = Publication::default();
        publication.assets.insert(
            "EPUB/cover.xhtml",
            Some("application/xhtml+xml".into()),
            wrapper.to_vec(),
        );
        publication.assets.insert(
            "EPUB/images/cover.jpg",
            Some("image/jpeg".into()),
            vec![1, 2, 3],
        );
        let item = ContentItem {
            id: "cover".into(),
            title: None,
            href: "EPUB/cover.xhtml".into(),
            media_type: "application/xhtml+xml".into(),
            layout: LayoutIntent::Fixed,
            page_start: None,
            fixed_class: Some(FixedLayoutClass::StableFacsimile),
            viewport: Some(Viewport {
                width: 500.0,
                height: 763.0,
            }),
            page_side: None,
            blocks: Vec::new(),
        };
        assert_eq!(
            stable_facsimile_reference(&item, &publication).as_deref(),
            Some("EPUB/images/cover.jpg")
        );

        let config = TypesetConfig::default();
        let (width, height, top) = fitted_facsimile_geometry(&item, &config);
        let (page_width, page_height) = config
            .page_size
            .dimensions_with_orientation(config.orientation);
        let available_width = page_width - config.margin_inner_mm - config.margin_outer_mm;
        let available_height = page_height - config.margin_top_mm - config.margin_bottom_mm;
        assert!(width <= available_width);
        assert!(height <= available_height);
        assert!((width / height - 500.0 / 763.0).abs() < 0.001);
        assert!((top * 2.0 + height - available_height).abs() < 0.001);
    }

    #[test]
    fn publisher_anchor_titles_ignore_source_layout_whitespace() {
        assert_eq!(
            normalized_outline_title("Adventure I\n\nA SCANDAL IN BOHEMIA"),
            "Adventure I A SCANDAL IN BOHEMIA"
        );
    }

    #[test]
    fn reading_order_items_inherit_their_first_heading_anchor() {
        let publication = Publication {
            reading_order: vec![ContentItem {
                id: "spine-item".into(),
                title: Some("Chapter file".into()),
                href: "chapter.xhtml".into(),
                media_type: "application/xhtml+xml".into(),
                layout: LayoutIntent::Reflowable,
                page_start: None,
                fixed_class: None,
                viewport: None,
                page_side: None,
                blocks: vec![Block::Heading {
                    id: "chapter".into(),
                    level: 1,
                    content: vec![Inline::Text("Chapter".into())],
                    page_start: None,
                }],
            }],
            ..Publication::default()
        };
        let mut anchors = vec![AnchorPlacement {
            id: StructureId::new("chapter"),
            physical_page: 9,
            page_label: Some("7".into()),
        }];
        augment_item_anchors(&publication, &mut anchors);
        assert!(anchors.iter().any(|anchor| {
            anchor.id == StructureId::new("spine-item")
                && anchor.physical_page == 9
                && anchor.page_label.as_deref() == Some("7")
        }));
    }
}
