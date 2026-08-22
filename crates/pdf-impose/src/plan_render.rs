use std::collections::HashMap;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use pdf_geometry::create_page_form;
use pdf_units::{AffineTransform, Point, Rect};

use crate::{
    BleedRepair, ImposeError, ImpositionPlan, OutputRole, PlannedPlacement, ProductionMarks, Result,
};

pub struct RoleDocument {
    pub role: OutputRole,
    pub filename_suffix: &'static str,
    pub document: Document,
}
pub struct ImpositionOutput {
    pub documents: Vec<RoleDocument>,
}

/// Render exactly the already-validated geometry in `plan`; no layout is recalculated here.
pub fn render_imposition(sources: &[Document], plan: &ImpositionPlan) -> Result<ImpositionOutput> {
    if plan.has_blocking_errors() {
        return Err(ImposeError::Config(
            "imposition is blocked by preflight errors".into(),
        ));
    }
    if matches!(
        plan.options.bleed.repair,
        BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
    ) {
        return Err(ImposeError::Config(
            "raster bleed repair requires the desktop raster-bleed renderer".into(),
        ));
    }
    let mut documents = Vec::new();
    for output in &plan.outputs {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut refs = Vec::new();
        let mut caches: Vec<HashMap<ObjectId, ObjectId>> =
            (0..sources.len()).map(|_| HashMap::new()).collect();
        let mut forms: HashMap<usize, ObjectId> = HashMap::new();
        for page_index in &output.printer_pages {
            let planned = &plan.printer_pages[*page_index];
            let mut xobjects = Dictionary::new();
            let mut content = String::new();
            for (index, placement) in planned.placements.iter().enumerate() {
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
                        &sources[source.document_index],
                        &source.geometry,
                        &mut caches[source.document_index],
                    )?;
                    forms.insert(source_index, id);
                    id
                };
                let name = format!("P{index}");
                xobjects.set(name.as_bytes(), Object::Reference(form));
                content.push_str(&placement_commands(
                    &name,
                    placement,
                    source.finish_rect,
                    plan.options.bleed.repair,
                ));
            }
            content.push_str(&mark_commands(planned, &plan.options.marks));
            let page_id = add_page(
                &mut doc,
                pages_id,
                plan.options.press_sheet.width.points(),
                plan.options.press_sheet.height.points(),
                xobjects,
                content,
            );
            refs.push(Object::Reference(page_id));
        }
        finish_document(&mut doc, pages_id, refs);
        documents.push(RoleDocument {
            role: output.role,
            filename_suffix: output.filename_suffix,
            document: doc,
        });
    }
    Ok(ImpositionOutput { documents })
}

fn placement_commands(
    name: &str,
    p: &PlannedPlacement,
    source_finish: Rect,
    repair: BleedRepair,
) -> String {
    let mut out = String::new();
    let clip = p.clip_rect;
    let shift =
        AffineTransform::translate(-source_finish.min.x.points(), -source_finish.min.y.points())
            .then(p.transform);
    let placed = rotation(p.rotation_degrees, source_finish.size()).then(shift);
    out.push_str(&format!(
        "q {} {} {} {} re W n {} cm /{} Do Q\n",
        clip.min.x.points(),
        clip.min.y.points(),
        clip.width().points(),
        clip.height().points(),
        matrix(placed),
        name
    ));
    if repair == BleedRepair::VectorMirror && p.synthetic_bleed {
        out.push_str(&vector_mirror_commands(name, p, source_finish, placed));
    }
    out
}
fn rotation(degrees: i32, size: pdf_units::Size) -> AffineTransform {
    let (w, h) = (size.width.points(), size.height.points());
    match degrees.rem_euclid(360) {
        90 => AffineTransform::new(0.0, 1.0, -1.0, 0.0, h, 0.0),
        180 => AffineTransform::new(-1.0, 0.0, 0.0, -1.0, w, h),
        270 => AffineTransform::new(0.0, -1.0, 1.0, 0.0, 0.0, w),
        _ => AffineTransform::IDENTITY,
    }
}
fn matrix(m: AffineTransform) -> String {
    format!("{} {} {} {} {} {}", m.a, m.b, m.c, m.d, m.e, m.f)
}

/// Reflect the same Form through independently clipped edge strips and corners.
fn vector_mirror_commands(
    name: &str,
    p: &PlannedPlacement,
    source: Rect,
    base: AffineTransform,
) -> String {
    let t = p.trim_rect;
    let b = p.bleed_rect;
    let strips = [
        Rect::from_points(
            b.min.x.points(),
            t.min.y.points(),
            t.min.x.points(),
            t.max.y.points(),
        ),
        Rect::from_points(
            t.max.x.points(),
            t.min.y.points(),
            b.max.x.points(),
            t.max.y.points(),
        ),
        Rect::from_points(
            t.min.x.points(),
            b.min.y.points(),
            t.max.x.points(),
            t.min.y.points(),
        ),
        Rect::from_points(
            t.min.x.points(),
            t.max.y.points(),
            t.max.x.points(),
            b.max.y.points(),
        ),
        Rect::from_points(
            b.min.x.points(),
            b.min.y.points(),
            t.min.x.points(),
            t.min.y.points(),
        ),
        Rect::from_points(
            t.max.x.points(),
            b.min.y.points(),
            b.max.x.points(),
            t.min.y.points(),
        ),
        Rect::from_points(
            b.min.x.points(),
            t.max.y.points(),
            t.min.x.points(),
            b.max.y.points(),
        ),
        Rect::from_points(
            t.max.x.points(),
            t.max.y.points(),
            b.max.x.points(),
            b.max.y.points(),
        ),
    ];
    let reflections = [
        AffineTransform::new(-1.0, 0.0, 0.0, 1.0, 2.0 * source.min.x.points(), 0.0),
        AffineTransform::new(-1.0, 0.0, 0.0, 1.0, 2.0 * source.max.x.points(), 0.0),
        AffineTransform::new(1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * source.min.y.points()),
        AffineTransform::new(1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * source.max.y.points()),
        AffineTransform::new(
            -1.0,
            0.0,
            0.0,
            -1.0,
            2.0 * source.min.x.points(),
            2.0 * source.min.y.points(),
        ),
        AffineTransform::new(
            -1.0,
            0.0,
            0.0,
            -1.0,
            2.0 * source.max.x.points(),
            2.0 * source.min.y.points(),
        ),
        AffineTransform::new(
            -1.0,
            0.0,
            0.0,
            -1.0,
            2.0 * source.min.x.points(),
            2.0 * source.max.y.points(),
        ),
        AffineTransform::new(
            -1.0,
            0.0,
            0.0,
            -1.0,
            2.0 * source.max.x.points(),
            2.0 * source.max.y.points(),
        ),
    ];
    let mut out = String::new();
    for (clip, reflection) in strips.into_iter().zip(reflections) {
        if clip.is_valid() {
            let m = reflection.then(base);
            out.push_str(&format!(
                "q {} {} {} {} re W n {} cm /{} Do Q\n",
                clip.min.x.points(),
                clip.min.y.points(),
                clip.width().points(),
                clip.height().points(),
                matrix(m),
                name
            ));
        }
    }
    out
}

fn mark_commands(page: &crate::PlannedPrinterPage, marks: &ProductionMarks) -> String {
    if !marks.any() {
        return String::new();
    }
    let mut out = format!("q {} G {} w\n", marks.gray, marks.weight.points());
    if marks.trim {
        draw_lines(&mut out, &page.trim_lines)
    }
    if marks.bleed {
        draw_lines(&mut out, &page.bleed_lines)
    }
    if marks.fold {
        draw_lines(&mut out, &page.fold_lines)
    }
    out.push_str("Q\n");
    out
}
fn draw_lines(out: &mut String, lines: &[(Point, Point)]) {
    for (a, b) in lines {
        out.push_str(&format!(
            "{} {} m {} {} l S\n",
            a.x.points(),
            a.y.points(),
            b.x.points(),
            b.y.points()
        ));
    }
}
fn add_page(
    doc: &mut Document,
    parent: ObjectId,
    width: f64,
    height: f64,
    xobjects: Dictionary,
    content: String,
) -> ObjectId {
    let boxes = vec![
        Object::Integer(0),
        Object::Integer(0),
        Object::Real(width as f32),
        Object::Real(height as f32),
    ];
    let stream = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    doc.add_object(dictionary!{"Type"=>"Page","Parent"=>parent,"MediaBox"=>boxes.clone(),"CropBox"=>boxes.clone(),"TrimBox"=>boxes.clone(),"BleedBox"=>boxes,"Resources"=>dictionary!{"XObject"=>xobjects},"Contents"=>stream})
}
fn finish_document(doc: &mut Document, pages: ObjectId, kids: Vec<Object>) {
    doc.objects.insert(
        pages,
        Object::Dictionary(
            dictionary! {"Type"=>"Pages","Kids"=>kids.clone(),"Count"=>kids.len()as i64},
        ),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    doc.compress();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vector_repair_has_eight_independent_clips() {
        use pdf_units::{Length, Size};
        let p = PlannedPlacement {
            source_page: Some(0),
            trim_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 106.0, 206.0),
            clip_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
            synthetic_bleed: true,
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
        assert_eq!(c.matches("/P0 Do").count(), 8)
    }
}
