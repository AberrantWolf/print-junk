use std::collections::HashMap;
use std::fmt::Write as _;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use pj_geometry::create_page_form;
use pj_units::AffineTransform;
#[cfg(test)]
use pj_units::{Length, Rect};

#[cfg(test)]
use crate::bleed_repair::checked_raster_size;
#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
use crate::bleed_repair::{RasterRepairForm, create_raster_form, raster_repeat_commands};
use crate::bleed_repair::{matrix, vector_mirror_commands};
use crate::{
    BleedRepair, ImposeError, ImpositionPlan, OutputRole, PlannedPlacement, ProductionMarks,
    RenderControl, Result,
};

pub struct RoleDocument {
    pub role: OutputRole,
    pub filename_suffix: &'static str,
    pub document: Document,
}
pub struct ImpositionOutput {
    pub documents: Vec<RoleDocument>,
}

impl ImpositionOutput {
    pub fn save(mut self, base: &std::path::Path) -> Result<Vec<std::path::PathBuf>> {
        let paths: Vec<_> = self
            .documents
            .iter()
            .map(|output| output_path(base, output.filename_suffix))
            .collect();
        pj_storage::publish_batch(&paths, |index, file| {
            self.documents[index].document.save_to(file)
        })?;
        Ok(paths)
    }

    /// Serialize single-file output (Interleaved Duplex or Simplex) directly to
    /// in-memory PDF bytes for `stdout` Unix pipe streaming.
    pub fn into_single_pdf_bytes(mut self) -> Result<Vec<u8>> {
        if self.documents.len() != 1 {
            return Err(ImposeError::Config(
                "stdout streaming requires a single-PDF output organization (interleaved duplex or simplex), not separate front/back files".into(),
            ));
        }
        let mut doc = self.documents.pop().expect("checked length == 1").document;
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes)?;
        Ok(bytes)
    }
}

fn output_path(base: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    if suffix.is_empty() {
        return base.to_owned();
    }
    let mut name = base
        .file_stem()
        .unwrap_or(std::ffi::OsStr::new("imposed"))
        .to_os_string();
    name.push(suffix);
    name.push(".");
    name.push(base.extension().unwrap_or(std::ffi::OsStr::new("pdf")));
    base.with_file_name(name)
}

/// Render an imposition plan into a single interleaved 72-DPI preview PDF in memory.
/// Returns `Ok(None)` when the plan produces no output pages.
pub fn render_preview_bytes(
    plan: &ImpositionPlan,
    render_control: &RenderControl,
) -> Result<Option<(Vec<u8>, usize)>> {
    let mut preview_plan = plan.clone();
    if matches!(
        preview_plan.options.bleed.repair,
        BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
    ) {
        preview_plan.options.bleed.raster_resolution = crate::RasterResolution(72);
    }
    preview_plan.outputs = vec![crate::PlannedOutput {
        role: crate::OutputRole::Interleaved,
        printer_pages: (0..preview_plan.printer_pages.len()).collect(),
        filename_suffix: "",
    }];
    let mut rendered = render_imposition(&preview_plan, render_control)?;
    let Some(mut preview_document) = rendered.documents.pop().map(|output| output.document) else {
        return Ok(None);
    };
    let page_count = preview_document.get_pages().len();
    let mut pdf_bytes = Vec::new();
    preview_document.save_to(&mut pdf_bytes)?;
    Ok(Some((pdf_bytes, page_count)))
}

/// Render exactly the already-validated geometry in `plan`; no layout is recalculated here.
pub fn render_imposition(
    plan: &ImpositionPlan,
    render_control: &RenderControl,
) -> Result<ImpositionOutput> {
    render_control.check()?;
    let sources = &plan.snapshots;
    if plan.has_blocking_errors() {
        return Err(ImposeError::Config(
            "imposition is blocked by preflight errors".into(),
        ));
    }
    if matches!(
        plan.options.bleed.repair,
        BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
    ) && !cfg!(all(feature = "raster-bleed", not(target_arch = "wasm32")))
    {
        return Err(ImposeError::Config(
            "raster bleed repair requires the desktop raster-bleed renderer".into(),
        ));
    }
    let mut documents = Vec::new();
    for output in &plan.outputs {
        render_control.check()?;
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut refs = Vec::new();
        let mut caches: Vec<HashMap<ObjectId, ObjectId>> =
            (0..sources.len()).map(|_| HashMap::new()).collect();
        let mut forms: HashMap<usize, ObjectId> = HashMap::new();
        #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
        let mut raster_forms: HashMap<usize, RasterRepairForm> = HashMap::new();
        let mut slug_font_id: Option<ObjectId> = None;
        for page_index in &output.printer_pages {
            render_control.check()?;
            let planned = &plan.printer_pages[*page_index];
            let mut xobjects = Dictionary::new();
            let mut content = String::new();
            let has_page_transform = planned.page_transform != AffineTransform::IDENTITY;
            if has_page_transform {
                let _ = writeln!(content, "q {} cm", matrix(planned.page_transform));
            }
            for (index, placement) in planned.placements.iter().enumerate() {
                render_control.check()?;
                let Some(source_index) = placement.source_page else {
                    continue;
                };
                let source = plan.sources.get(source_index).ok_or_else(|| {
                    ImposeError::Config("plan references a missing source page".into())
                })?;
                let form = if let Some(id) = forms.get(&source_index) {
                    *id
                } else {
                    let id = create_page_form(
                        &mut doc,
                        sources[source.document_index].document(),
                        &source.geometry,
                        &mut caches[source.document_index],
                    )?;
                    forms.insert(source_index, id);
                    id
                };
                let name = format!("P{index}");
                xobjects.set(name.as_bytes(), Object::Reference(form));
                // Vector repair is an underlay so the source clip is composited
                // against reflected artwork rather than white media.
                if plan.options.bleed.repair == BleedRepair::VectorMirror
                    && placement.synthetic_bleed_edges.contains(&true)
                {
                    // Reuse the unmodified source form. Text objects can set
                    // graphics state or clipping used by subsequent artwork;
                    // removing BT..ET blocks changes the page's semantics.
                    content.push_str(&vector_mirror_commands(
                        &name,
                        placement,
                        placement.source_reference_rect,
                        source_placement_transform(placement),
                    ));
                }
                #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
                let mut raster_repair = String::new();
                #[cfg(not(all(feature = "raster-bleed", not(target_arch = "wasm32"))))]
                let raster_repair = String::new();
                if matches!(
                    plan.options.bleed.repair,
                    BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
                ) && placement.synthetic_bleed_edges.contains(&true)
                {
                    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
                    {
                        let raster_form = if let Some(form) = raster_forms.get(&source_index) {
                            *form
                        } else {
                            let form = create_raster_form(
                                &mut doc,
                                &sources[source.document_index],
                                source,
                                placement,
                                plan.options.bleed.repair,
                                plan.options.bleed.raster_resolution.0,
                                render_control,
                            )?;
                            raster_forms.insert(source_index, form);
                            form
                        };
                        let raster_name = format!("R{index}");
                        xobjects.set(raster_name.as_bytes(), Object::Reference(raster_form.id));
                        let base = source_placement_transform(placement);
                        let repair_commands =
                            if plan.options.bleed.repair == BleedRepair::RasterMirror {
                                vector_mirror_commands(
                                    &raster_name,
                                    placement,
                                    source.finish_rect,
                                    base,
                                )
                            } else {
                                raster_repeat_commands(
                                    &raster_name,
                                    placement,
                                    source.finish_rect,
                                    base,
                                    raster_form.pixel_width,
                                    raster_form.pixel_height,
                                )
                            };
                        raster_repair.push_str(&repair_commands);
                    }
                }
                // Synthetic repair is an underlay outside trim. It never
                // replaces valid supplied artwork to hide antialiasing.
                content.push_str(&raster_repair);
                content.push_str(&placement_commands(&name, placement));
            }
            content.push_str(&mark_commands(planned, &plan.options.marks));
            if has_page_transform {
                content.push_str("Q\n");
            }
            let page_slug_font = if planned.slug_labels.is_empty() {
                None
            } else {
                Some(*slug_font_id.get_or_insert_with(|| {
                    doc.add_object(dictionary! {
                        "Type" => "Font",
                        "Subtype" => "Type1",
                        "BaseFont" => "Helvetica",
                    })
                }))
            };
            let page_id = add_page(
                &mut doc,
                pages_id,
                plan.options.press_sheet.width.points(),
                plan.options.press_sheet.height.points(),
                xobjects,
                page_slug_font,
                content,
            );
            refs.push(Object::Reference(page_id));
        }
        finish_document(&mut doc, pages_id, &refs);
        documents.push(RoleDocument {
            role: output.role,
            filename_suffix: output.filename_suffix,
            document: doc,
        });
    }
    Ok(ImpositionOutput { documents })
}

fn placement_commands(name: &str, p: &PlannedPlacement) -> String {
    let mut out = String::new();
    let clip = p.clip_rect;
    let placed = source_placement_transform(p);
    let _ = writeln!(
        out,
        "q {} {} {} {} re W n {} cm {} {} {} {} re W n /{} Do Q",
        clip.min.x.points(),
        clip.min.y.points(),
        clip.width().points(),
        clip.height().points(),
        matrix(placed),
        p.source_bleed_rect.min.x.points(),
        p.source_bleed_rect.min.y.points(),
        p.source_bleed_rect.width().points(),
        p.source_bleed_rect.height().points(),
        name
    );
    out
}
fn source_placement_transform(p: &PlannedPlacement) -> AffineTransform {
    p.transform
}

fn mark_commands(page: &crate::PlannedPrinterPage, marks: &ProductionMarks) -> String {
    if page.marks.is_empty() && page.filled_marks.is_empty() && page.slug_labels.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "q {} G {} g {} w\n",
        marks.gray,
        marks.gray,
        marks.weight.points()
    );
    for line in &page.marks {
        let _ = writeln!(
            out,
            "{} {} m {} {} l S",
            line.start.x.points(),
            line.start.y.points(),
            line.end.x.points(),
            line.end.y.points()
        );
    }
    for rect in &page.filled_marks {
        let _ = writeln!(
            out,
            "{} {} {} {} re f",
            rect.min.x.points(),
            rect.min.y.points(),
            rect.width().points(),
            rect.height().points()
        );
    }
    for slug in &page.slug_labels {
        let _ = writeln!(
            out,
            "BT /FSlug {:.2} Tf {:.2} {:.2} Td ({}) Tj ET",
            slug.font_size_pt,
            slug.position.x.points(),
            slug.position.y.points(),
            escape_pdf_literal(&slug.text)
        );
    }
    out.push_str("Q\n");
    out
}

fn escape_pdf_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

fn add_page(
    doc: &mut Document,
    parent: ObjectId,
    width: f64,
    height: f64,
    xobjects: Dictionary,
    slug_font: Option<ObjectId>,
    content: String,
) -> ObjectId {
    let boxes = vec![
        Object::Integer(0),
        Object::Integer(0),
        Object::Real(width as f32),
        Object::Real(height as f32),
    ];
    let mut resources = dictionary! { "XObject" => xobjects };
    if let Some(font_id) = slug_font {
        resources.set("Font", dictionary! { "FSlug" => font_id });
    }
    let stream = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => parent,
        "MediaBox" => boxes.clone(),
        "CropBox" => boxes.clone(),
        "TrimBox" => boxes.clone(),
        "BleedBox" => boxes,
        "Resources" => resources,
        "Contents" => stream,
    })
}
fn finish_document(doc: &mut Document, pages: ObjectId, kids: &[Object]) {
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids.to_owned(),
            "Count" => i64::try_from(kids.len()).unwrap_or(i64::MAX),
        }),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    doc.compress();
}

#[cfg(test)]
mod tests {
    use pj_units::{Insets, Point};
    fn mark_commands(page: &crate::PlannedPrinterPage, marks: &crate::ProductionMarks) -> String {
        let mut page = page.clone();
        let planned = crate::marks::plan_marks(
            &page,
            marks,
            None,
            0,
            0,
            pj_units::Size::from_mm(500.0, 500.0),
            pj_units::Insets::default(),
        );
        page.marks = planned.lines;
        page.filled_marks = planned.filled_rects;
        page.slug_labels = planned.slugs;
        super::mark_commands(&page, marks)
    }

    #[test]
    fn enormous_raster_is_rejected_before_rendering() {
        assert!(
            super::checked_raster_size(pj_units::Size::from_mm(100_000.0, 100_000.0), 2400)
                .is_err()
        );
        assert!(super::checked_raster_size(pj_units::Size::from_mm(210.0, 297.0), 300).is_ok());
    }
    use super::*;
    #[test]
    fn vector_repair_has_eight_independent_clips() {
        use pj_units::{Length, Size};
        let p = PlannedPlacement {
            source_page: Some(0),
            book_page: Some(0),
            trim_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 106.0, 206.0),
            clip_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
            available_bleed: pj_units::Insets::default(),
            effective_bleed: Insets::uniform(Length::ZERO),
            synthetic_bleed_edges: [true; 4],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let c = vector_mirror_commands(
            "P0",
            &p,
            Rect::from_origin_size(
                Point::default(),
                Size::new(Length::from_points(100.0), Length::from_points(200.0)),
            ),
            AffineTransform::IDENTITY,
        );
        assert_eq!(c.matches(" re W n ").count(), 8);
        assert_eq!(c.matches("/P0 Do").count(), 8);
    }

    #[test]
    fn mirrored_artwork_reaches_each_sheet_edge_after_rotation() {
        let source = Rect::from_points(10.0, 20.0, 110.0, 220.0);
        for turns in 0..4 {
            let base = AffineTransform::translate(-10.0, -20.0)
                .then(AffineTransform::quarter_turn_clockwise(
                    turns,
                    source.size(),
                ))
                .then(AffineTransform::scale(0.8, 1.2))
                .then(AffineTransform::translate(30.0, 40.0));
            let trim = base.transform_rect(source);
            let p = PlannedPlacement {
                source_page: Some(0),
                book_page: Some(0),
                trim_rect: trim,
                bleed_rect: Rect::from_points(
                    trim.min.x.points() - 3.0,
                    trim.min.y.points() - 3.0,
                    trim.max.x.points() + 3.0,
                    trim.max.y.points() + 3.0,
                ),
                clip_rect: trim,
                source_reference_rect: source,
                source_bleed_rect: source,
                transform: base,
                rotation_degrees: i32::from(turns) * 90,
                edge_roles: [crate::EdgeRole::TrimCut; 4],
                available_bleed: Insets::default(),
                effective_bleed: Insets::uniform(Length::from_points(3.0)),
                synthetic_bleed_edges: [true; 4],
                scale_percent: (80.0, 120.0),
                creep: Length::ZERO,
            };
            let commands = vector_mirror_commands("P0", &p, source, base);
            for line in commands.lines() {
                let values: Vec<_> = line.split_whitespace().collect();
                let number = |index: usize| values[index].parse::<f64>().unwrap();
                let sample = Point::new(
                    Length::from_points(number(1) + number(3) / 2.0),
                    Length::from_points(number(2) + number(4) / 2.0),
                );
                let matrix = AffineTransform::new(
                    number(8),
                    number(9),
                    number(10),
                    number(11),
                    number(12),
                    number(13),
                );
                // Every bleed strip/corner must sample artwork inside the source,
                // even when the corresponding source edge rotates onto another side.
                let sampled = matrix.inverse().unwrap().transform_point(sample);
                assert!(
                    sampled.x >= source.min.x
                        && sampled.x <= source.max.x
                        && sampled.y >= source.min.y
                        && sampled.y <= source.max.y,
                    "rotation {} samples outside source: {sampled:?}",
                    i32::from(turns) * 90,
                );
            }
        }
    }

    #[test]
    fn rotated_non_zero_finish_origin_is_normalized_before_rotation() {
        let placement = PlannedPlacement {
            source_page: Some(0),
            book_page: Some(0),
            trim_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            clip_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            source_reference_rect: Rect::from_points(10.0, 20.0, 110.0, 220.0),
            source_bleed_rect: Rect::from_points(10.0, 20.0, 110.0, 220.0),
            transform: AffineTransform::new(0.0, -1.0, 1.0, 0.0, -20.0, 110.0),
            rotation_degrees: 90,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
            available_bleed: pj_units::Insets::default(),
            effective_bleed: Insets::uniform(Length::ZERO),
            synthetic_bleed_edges: [false; 4],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let source = Rect::from_points(10.0, 20.0, 110.0, 220.0);
        let transformed = source_placement_transform(&placement).transform_rect(source);
        assert!((transformed.min.x.points()).abs() < 0.001);
        assert!((transformed.min.y.points()).abs() < 0.001);
        assert!((transformed.width().points() - 200.0).abs() < 0.001);
        assert!((transformed.height().points() - 100.0).abs() < 0.001);
    }

    #[test]
    fn trim_and_bleed_marks_skip_a_folio_spine() {
        let placement = PlannedPlacement {
            source_page: Some(0),
            book_page: Some(0),
            trim_rect: Rect::from_points(10.0, 10.0, 110.0, 210.0),
            bleed_rect: Rect::from_points(7.0, 7.0, 110.0, 213.0),
            clip_rect: Rect::from_points(7.0, 7.0, 110.0, 213.0),
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [
                crate::EdgeRole::TrimCut,
                crate::EdgeRole::TrimCut,
                crate::EdgeRole::TrimCut,
                crate::EdgeRole::Spine,
            ],
            available_bleed: pj_units::Insets::default(),
            effective_bleed: Insets::uniform(Length::ZERO),
            synthetic_bleed_edges: [true, true, true, false],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let page = crate::PlannedPrinterPage {
            physical_sheet: 0,
            signature: Some(0),
            marks: Vec::new(),
            filled_marks: Vec::new(),
            slug_labels: Vec::new(),
            face: crate::SheetFace::Front,
            placements: vec![placement],
            fold_lines: Vec::new(),
            trim_lines: Vec::new(),
            bleed_lines: Vec::new(),
            page_transform: AffineTransform::IDENTITY,
        };
        let marks = ProductionMarks {
            trim: true,
            bleed: true,
            ..ProductionMarks::default()
        };

        let commands = mark_commands(&page, &marks);

        assert_eq!(commands.matches(" l S").count(), 8);
    }

    #[test]
    fn trim_open_fold_draws_two_trim_boundaries_around_the_fold() {
        let placement = |trim: Rect, bleed: Rect, edge_roles| PlannedPlacement {
            source_page: Some(0),
            book_page: Some(0),
            trim_rect: trim,
            bleed_rect: bleed,
            clip_rect: bleed,
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles,
            available_bleed: pj_units::Insets::default(),
            effective_bleed: Insets::uniform(Length::ZERO),
            synthetic_bleed_edges: [false; 4],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let page = crate::PlannedPrinterPage {
            physical_sheet: 0,
            signature: Some(0),
            marks: Vec::new(),
            filled_marks: Vec::new(),
            slug_labels: Vec::new(),
            face: crate::SheetFace::Front,
            page_transform: AffineTransform::IDENTITY,
            placements: vec![
                placement(
                    Rect::from_points(10.0, 10.0, 110.0, 210.0),
                    Rect::from_points(7.0, 7.0, 113.0, 213.0),
                    [
                        crate::EdgeRole::FoldTrim,
                        crate::EdgeRole::TrimCut,
                        crate::EdgeRole::TrimCut,
                        crate::EdgeRole::TrimCut,
                    ],
                ),
                placement(
                    Rect::from_points(10.0, 216.0, 110.0, 416.0),
                    Rect::from_points(7.0, 213.0, 113.0, 419.0),
                    [
                        crate::EdgeRole::TrimCut,
                        crate::EdgeRole::FoldTrim,
                        crate::EdgeRole::TrimCut,
                        crate::EdgeRole::TrimCut,
                    ],
                ),
            ],
            fold_lines: vec![(
                Point::new(Length::from_points(10.0), Length::from_points(213.0)),
                Point::new(Length::from_points(110.0), Length::from_points(213.0)),
            )],
            trim_lines: Vec::new(),
            bleed_lines: Vec::new(),
        };
        let fold_commands = mark_commands(
            &page,
            &ProductionMarks {
                fold: true,
                ..ProductionMarks::default()
            },
        );
        let trim_commands = mark_commands(
            &page,
            &ProductionMarks {
                trim: true,
                ..ProductionMarks::default()
            },
        );
        let horizontal_coordinates = |commands: &str| {
            commands
                .lines()
                .filter_map(|command| {
                    let fields = command.split_whitespace().collect::<Vec<_>>();
                    if fields.len() != 7 || fields[2] != "m" || fields[5] != "l" {
                        return None;
                    }
                    let first_y = fields[1].parse::<f64>().ok()?;
                    let second_y = fields[4].parse::<f64>().ok()?;
                    ((first_y - second_y).abs() < 0.01).then_some(first_y)
                })
                .collect::<Vec<_>>()
        };
        let fold_y = horizontal_coordinates(&fold_commands);
        let trim_y = horizontal_coordinates(&trim_commands);

        assert!(
            fold_y.iter().any(|actual| (actual - 213.0).abs() < 0.01),
            "missing fold-center mark in {fold_commands}"
        );
        assert!(
            !fold_y.iter().any(|actual| [210.0, 216.0].contains(actual)),
            "fold marks unexpectedly included trim boundaries in {fold_commands}"
        );
        for expected in [210.0, 216.0] {
            assert!(
                trim_y.iter().any(|actual| (actual - expected).abs() < 0.01),
                "missing y={expected} trim boundary in {trim_commands}"
            );
        }
        assert!(
            !trim_y.iter().any(|actual| (actual - 213.0).abs() < 0.01),
            "trim marks unexpectedly included the fold center in {trim_commands}"
        );
    }

    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
    #[test]
    fn raster_repeat_fills_four_edges_and_four_corners() {
        let p = PlannedPlacement {
            source_page: Some(0),
            book_page: Some(0),
            trim_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 106.0, 206.0),
            clip_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
            available_bleed: pj_units::Insets::default(),
            effective_bleed: Insets::uniform(Length::ZERO),
            synthetic_bleed_edges: [true; 4],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let commands = raster_repeat_commands(
            "P0",
            &p,
            Rect::from_points(0.0, 0.0, 100.0, 200.0),
            AffineTransform::IDENTITY,
            0.24,
            0.24,
        );
        assert_eq!(commands.matches(" re W n ").count(), 8);
        assert_eq!(commands.matches("/P0 Do").count(), 8);
        let first_clip_width: f64 = commands
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(3)
            .unwrap()
            .parse()
            .unwrap();
        // Exactly the requested 3 pt bleed, never the former 2 pt artwork overlay.
        assert!((first_clip_width - 3.0).abs() < 0.001);
    }

    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
    #[test]
    fn raster_mirror_embeds_lossless_rgb_at_requested_resolution() {
        let mut source = Document::with_version("1.7");
        let pages = source.new_object_id();
        let content = source.add_object(Stream::new(
            Dictionary::new(),
            b"0 0 1 rg 0 0 200 300 re f".to_vec(),
        ));
        let page=source.add_object(dictionary!{"Type"=>"Page","Parent"=>pages,"MediaBox"=>vec![0.into(),0.into(),200.into(),300.into()],"TrimBox"=>vec![5.into(),5.into(),195.into(),295.into()],"BleedBox"=>vec![0.into(),0.into(),200.into(),300.into()],"Contents"=>content,"Resources"=>Dictionary::new()});
        source.objects.insert(
            pages,
            Object::Dictionary(
                dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1},
            ),
        );
        let catalog = source.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        source.trailer.set("Root", catalog);
        let options = crate::ProductionOptions {
            press_sheet: pj_units::Size::from_mm(500.0, 500.0),
            bleed: crate::BleedOptions {
                auto_detect: false,
                repair: BleedRepair::RasterMirror,
                raster_resolution: crate::RasterResolution(300),
                ..crate::BleedOptions::default()
            },
            ..crate::ProductionOptions::default()
        };
        let source = crate::PdfSourceSnapshot::from_document(
            crate::SourceIdentity::Generated("raster-test".into()),
            source,
        )
        .unwrap();
        let plan = crate::analyze_imposition(&[source], &options).unwrap();
        let rendered = render_imposition(&plan, &RenderControl::never_cancelled()).unwrap();
        let images = rendered.documents[0]
            .document
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .filter(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .ok()
                    .and_then(|o| o.as_name().ok())
                    == Some(b"Image".as_slice())
            })
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 5, "three cut edges and two cut-edge corners");
        assert_eq!(
            images
                .iter()
                .filter(|image| {
                    image.dict.get(b"Width").unwrap().as_i64().unwrap() <= 128
                        && image.dict.get(b"Height").unwrap().as_i64().unwrap() <= 128
                })
                .count(),
            2,
            "corner repairs must use dedicated two-dimensional samples"
        );
        assert!(images.iter().all(
            |image| image.dict.get(b"ColorSpace").unwrap().as_name().unwrap() == b"DeviceRGB"
        ));
        assert!(images.iter().all(|image| image.dict.get(b"Filter").is_ok()));
        assert!(images.iter().all(|image| {
            let width = image.dict.get(b"Width").unwrap().as_i64().unwrap();
            let height = image.dict.get(b"Height").unwrap().as_i64().unwrap();
            width <= 128 || height <= 128
        }));
    }

    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
    #[test]
    fn a5_on_a3_raster_repeat_has_continuous_bleed_and_visible_marks() {
        let mut source = Document::with_version("1.7");
        let pages = source.new_object_id();
        let content = source.add_object(Stream::new(
            Dictionary::new(),
            b"0.1 0.7 0.7 rg 10 10 419.53 595.28 re f".to_vec(),
        ));
        let page = source.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 439.53.into(), 615.28.into()],
            "CropBox" => vec![10.into(), 10.into(), 429.53.into(), 605.28.into()],
            "TrimBox" => vec![10.into(), 10.into(), 429.53.into(), 605.28.into()],
            "Resources" => Dictionary::new(),
            "Contents" => content,
        });
        source.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page)],
                "Count" => 1,
            }),
        );
        let catalog = source.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
        source.trailer.set("Root", catalog);

        let mut options = crate::ProductionOptions {
            press_sheet: pj_units::Size::from_mm(420.0, 297.0),
            bleed: crate::BleedOptions {
                auto_detect: false,
                repair: BleedRepair::RasterRepeatEdge,
                raster_resolution: crate::RasterResolution(300),
                ..crate::BleedOptions::default()
            },
            ..crate::ProductionOptions::default()
        };
        options.marks.trim = true;
        options.marks.bleed = true;
        options.marks.registration = true;
        let source = crate::PdfSourceSnapshot::from_document(
            crate::SourceIdentity::Generated("raster-test".into()),
            source,
        )
        .unwrap();
        let plan = crate::analyze_imposition(&[source], &options).unwrap();
        let placement = plan.printer_pages[0]
            .placements
            .iter()
            .find(|placement| placement.source_page.is_some())
            .unwrap()
            .clone();
        let mut rendered = render_imposition(&plan, &RenderControl::never_cancelled()).unwrap();
        let raster = rendered.documents[0]
            .document
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .find(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .ok()
                    .and_then(|value| value.as_name().ok())
                    == Some(b"Image".as_slice())
            })
            .unwrap();
        let raster_bytes = raster.decompressed_content().unwrap();
        let raster_width = raster.dict.get(b"Width").unwrap().as_i64().unwrap() as usize;
        let raster_height = raster.dict.get(b"Height").unwrap().as_i64().unwrap() as usize;
        assert!(
            raster_bytes
                .as_chunks::<3>()
                .0
                .iter()
                .any(|pixel| pixel[1] > 100 && pixel[2] > 100 && pixel[0] < 150),
            "source raster unexpectedly contains no cyan pixels"
        );
        let first_interior_pixel = (raster_height / 2 * raster_width + 1) * 3;
        assert!(
            raster_bytes[first_interior_pixel + 1] > 100
                && raster_bytes[first_interior_pixel + 2] > 100,
            "the first fully interior source pixel should contain artwork"
        );
        let mut bytes = Vec::new();
        rendered.documents[0].document.save_to(&mut bytes).unwrap();
        let scale = 2.0;
        let (image, _) = junk_libs_platen::render_page_bitmap_from_bytes(&bytes, 0, scale).unwrap();
        let sheet_height = options.press_sheet.height.points();
        let pixel_at = |point: Point| {
            let x = (point.x.points() * f64::from(scale)).round() as u32;
            let y = ((sheet_height - point.y.points()) * f64::from(scale)).round() as u32;
            image.get_pixel(x.min(image.width() - 1), y.min(image.height() - 1))
        };

        let seam_y = (placement.trim_rect.min.y + placement.trim_rect.max.y) / 2.0;
        let (seam_x, direction) = if placement.synthetic_bleed_edges[2] {
            (placement.trim_rect.min.x, 1.0)
        } else {
            assert!(placement.synthetic_bleed_edges[3]);
            (placement.trim_rect.max.x, -1.0)
        };
        for offset_mm in [-2.5, -1.0, -0.2, 0.0, 0.2, 1.0] {
            let pixel = pixel_at(Point::new(
                seam_x + Length::from_mm(offset_mm * direction),
                seam_y,
            ));
            assert!(
                pixel[1] > 100 && pixel[2] > 100 && pixel[0] < 150,
                "unexpected light seam pixel at {offset_mm} mm: {pixel:?}"
            );
        }
        let (preview, _) = junk_libs_platen::render_page_bitmap_from_bytes(&bytes, 0, 1.0).unwrap();
        let seam_row = ((sheet_height - placement.trim_rect.max.y.points()).round() as u32)
            .min(preview.height() - 1);
        let start_x = (placement.trim_rect.min.x + Length::from_mm(5.0))
            .points()
            .round() as u32;
        let end_x = (placement.trim_rect.max.x - Length::from_mm(5.0))
            .points()
            .round() as u32;
        for x in start_x..end_x {
            let pixel = preview.get_pixel(x.min(preview.width() - 1), seam_row);
            assert!(
                pixel[1] > 100 && pixel[2] > 100 && pixel[0] < 150,
                "low-resolution trim/repair join exposed a light seam at x={x}: {pixel:?}"
            );
        }
        let outside_x = if placement.synthetic_bleed_edges[2] {
            placement.bleed_rect.min.x + Length::from_mm(1.0)
        } else {
            placement.bleed_rect.max.x - Length::from_mm(1.0)
        };
        for y in [
            placement.bleed_rect.min.y + Length::from_mm(1.0),
            placement.bleed_rect.max.y - Length::from_mm(1.0),
        ] {
            let pixel = pixel_at(Point::new(outside_x, y));
            assert!(
                pixel[1] > 100 && pixel[2] > 100 && pixel[0] < 150,
                "synthetic bleed corner was not filled: {pixel:?}"
            );
        }

        let mut dark_mark_pixels = 0;
        for pixel in image.pixels() {
            if pixel[0] < 80 && pixel[1] < 80 && pixel[2] < 80 {
                dark_mark_pixels += 1;
            }
        }
        assert!(
            dark_mark_pixels > 100,
            "expected visible black printer marks"
        );
    }
}
