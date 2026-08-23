use std::collections::HashMap;
use std::fmt::Write as _;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use pdf_geometry::create_page_form;
use pdf_units::{AffineTransform, Length, Point, Rect};

use crate::{
    BleedRepair, ImposeError, ImpositionPlan, MarkOffset, OutputRole, PlannedPlacement,
    ProductionMarks, Result,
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
    ) && !cfg!(all(feature = "raster-bleed", not(target_arch = "wasm32")))
    {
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
        #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
        let mut raster_forms: HashMap<usize, ObjectId> = HashMap::new();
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
                let vector_repair = if plan.options.bleed.repair == BleedRepair::VectorMirror {
                    BleedRepair::VectorMirror
                } else {
                    BleedRepair::None
                };
                content.push_str(&placement_commands(&name, placement, vector_repair));
                if matches!(
                    plan.options.bleed.repair,
                    BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
                ) && placement.synthetic_bleed_edges.contains(&true)
                {
                    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
                    {
                        let raster_form = if let Some(id) = raster_forms.get(&source_index) {
                            *id
                        } else {
                            let id = create_raster_form(
                                &mut doc,
                                &sources[source.document_index],
                                source,
                                plan.options.bleed.raster_resolution.0,
                            )?;
                            raster_forms.insert(source_index, id);
                            id
                        };
                        let raster_name = format!("R{index}");
                        xobjects.set(raster_name.as_bytes(), Object::Reference(raster_form));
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
                                    plan.options.bleed.raster_resolution.0,
                                )
                            };
                        content.push_str(&repair_commands);
                    }
                }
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
        finish_document(&mut doc, pages_id, &refs);
        documents.push(RoleDocument {
            role: output.role,
            filename_suffix: output.filename_suffix,
            document: doc,
        });
    }
    Ok(ImpositionOutput { documents })
}

fn placement_commands(name: &str, p: &PlannedPlacement, repair: BleedRepair) -> String {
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
    if repair == BleedRepair::VectorMirror && p.synthetic_bleed_edges.contains(&true) {
        out.push_str(&vector_mirror_commands(
            name,
            p,
            p.source_reference_rect,
            placed,
        ));
    }
    out
}
fn source_placement_transform(p: &PlannedPlacement) -> AffineTransform {
    let source = p.source_reference_rect;
    AffineTransform::translate(-source.min.x.points(), -source.min.y.points())
        .then(rotation(p.rotation_degrees, source.size()))
        .then(p.transform)
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn create_raster_form(
    output: &mut Document,
    source_doc: &Document,
    source: &crate::PlannedSourcePage,
    ppi: u16,
) -> Result<ObjectId> {
    if !(72..=2400).contains(&ppi) {
        return Err(ImposeError::Config(
            "raster bleed resolution must be between 72 and 2400 ppi".into(),
        ));
    }
    let mut serialized = source_doc.clone();
    let mut bytes = Vec::new();
    serialized.save_to(&mut bytes)?;
    let scale = f32::from(ppi) / 72.0;
    let (image, _) = junk_libs_platen::render_page_bitmap_from_bytes(
        &bytes,
        source.geometry.page_number - 1,
        scale,
    )
    .map_err(|e| ImposeError::Config(format!("raster bleed rendering failed: {e}")))?;
    let (width, height) = image.dimensions();
    let required = usize::try_from(width)
        .unwrap_or(usize::MAX)
        .saturating_mul(usize::try_from(height).unwrap_or(usize::MAX))
        .saturating_mul(3);
    if required > 512 * 1024 * 1024 {
        return Err(ImposeError::Config(
            "raster bleed page exceeds the 512 MiB safety limit; lower the repair resolution"
                .into(),
        ));
    }
    let mut rgb = Vec::with_capacity(required);
    for pixel in image.pixels() {
        let alpha = f32::from(pixel[3]) / 255.0;
        for channel in &pixel.0[..3] {
            rgb.push((f32::from(*channel) * alpha + 255.0 * (1.0 - alpha)).round() as u8);
        }
    }
    let mut image_dict = dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>i64::from(width),"Height"=>i64::from(height),"ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8};
    let mut stream = Stream::new(image_dict.clone(), rgb);
    stream.compress()?;
    image_dict = stream.dict.clone();
    let image_id = output.add_object(Stream::new(image_dict, stream.content));
    let size = source.geometry.normalized_size;
    let mut resources = Dictionary::new();
    resources.set("XObject", dictionary! {"Raster"=>image_id});
    let dict = dictionary! {"Type"=>"XObject","Subtype"=>"Form","FormType"=>1,"BBox"=>vec![Object::Integer(0),Object::Integer(0),Object::Real(size.width.points()as f32),Object::Real(size.height.points()as f32)],"Resources"=>resources};
    let content = format!(
        "{} 0 0 {} 0 0 cm /Raster Do\n",
        size.width.points(),
        size.height.points()
    )
    .into_bytes();
    Ok(output.add_object(Stream::new(dict, content)))
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn raster_repeat_commands(
    name: &str,
    p: &PlannedPlacement,
    source: Rect,
    base: AffineTransform,
    ppi: u16,
) -> String {
    let pixel = 72.0 / f64::from(ppi);
    let t = p.trim_rect;
    let b = p.bleed_rect;
    let left = (t.min.x - b.min.x).points();
    let right = (b.max.x - t.max.x).points();
    let bottom = (t.min.y - b.min.y).points();
    let top = (b.max.y - t.max.y).points();
    let sx = base.a.abs().max(base.b.abs()).max(f64::EPSILON);
    let sy = base.c.abs().max(base.d.abs()).max(f64::EPSILON);
    // Extend each repeated edge one source raster pixel into the finished page.
    // Exact abutments between independently painted PDF XObjects can otherwise
    // expose a light stitching line in renderers, even though their coordinates
    // meet mathematically.
    let overlap_x = pixel * sx;
    let overlap_y = pixel * sy;
    let left_extent = left + overlap_x;
    let right_extent = right + overlap_x;
    let bottom_extent = bottom + overlap_y;
    let top_extent = top + overlap_y;
    let x_transforms = [
        AffineTransform::new(
            -left_extent / (pixel * sx),
            0.0,
            0.0,
            1.0,
            source.min.x.points() * (1.0 + left_extent / (pixel * sx)) + pixel,
            0.0,
        ),
        AffineTransform::new(
            -right_extent / (pixel * sx),
            0.0,
            0.0,
            1.0,
            source.max.x.points() * (1.0 + right_extent / (pixel * sx)) - pixel,
            0.0,
        ),
    ];
    let y_transforms = [
        AffineTransform::new(
            1.0,
            0.0,
            0.0,
            -bottom_extent / (pixel * sy),
            0.0,
            source.min.y.points() * (1.0 + bottom_extent / (pixel * sy)) + pixel,
        ),
        AffineTransform::new(
            1.0,
            0.0,
            0.0,
            -top_extent / (pixel * sy),
            0.0,
            source.max.y.points() * (1.0 + top_extent / (pixel * sy)) - pixel,
        ),
    ];
    let clips = [
        Rect::from_points(
            b.min.x.points(),
            t.min.y.points(),
            (t.min.x + Length::from_points(overlap_x)).points(),
            t.max.y.points(),
        ),
        Rect::from_points(
            (t.max.x - Length::from_points(overlap_x)).points(),
            t.min.y.points(),
            b.max.x.points(),
            t.max.y.points(),
        ),
        Rect::from_points(
            t.min.x.points(),
            b.min.y.points(),
            t.max.x.points(),
            (t.min.y + Length::from_points(overlap_y)).points(),
        ),
        Rect::from_points(
            t.min.x.points(),
            (t.max.y - Length::from_points(overlap_y)).points(),
            t.max.x.points(),
            b.max.y.points(),
        ),
        Rect::from_points(
            b.min.x.points(),
            b.min.y.points(),
            (t.min.x + Length::from_points(overlap_x)).points(),
            (t.min.y + Length::from_points(overlap_y)).points(),
        ),
        Rect::from_points(
            (t.max.x - Length::from_points(overlap_x)).points(),
            b.min.y.points(),
            b.max.x.points(),
            (t.min.y + Length::from_points(overlap_y)).points(),
        ),
        Rect::from_points(
            b.min.x.points(),
            (t.max.y - Length::from_points(overlap_y)).points(),
            (t.min.x + Length::from_points(overlap_x)).points(),
            b.max.y.points(),
        ),
        Rect::from_points(
            (t.max.x - Length::from_points(overlap_x)).points(),
            (t.max.y - Length::from_points(overlap_y)).points(),
            b.max.x.points(),
            b.max.y.points(),
        ),
    ];
    let transforms = [
        x_transforms[0],
        x_transforms[1],
        y_transforms[0],
        y_transforms[1],
        x_transforms[0].then(y_transforms[0]),
        x_transforms[1].then(y_transforms[0]),
        x_transforms[0].then(y_transforms[1]),
        x_transforms[1].then(y_transforms[1]),
    ];
    let mut out = String::new();
    for (index, (clip, transform)) in clips.into_iter().zip(transforms).enumerate() {
        if clip.is_valid() && repair_region_enabled(index, p.synthetic_bleed_edges) {
            let m = transform.then(base);
            let _ = writeln!(
                out,
                "q {} {} {} {} re W n {} cm /{} Do Q",
                clip.min.x.points(),
                clip.min.y.points(),
                clip.width().points(),
                clip.height().points(),
                matrix(m),
                name
            );
        }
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
    for (index, (clip, reflection)) in strips.into_iter().zip(reflections).enumerate() {
        if clip.is_valid() && repair_region_enabled(index, p.synthetic_bleed_edges) {
            let m = reflection.then(base);
            let _ = writeln!(
                out,
                "q {} {} {} {} re W n {} cm /{} Do Q",
                clip.min.x.points(),
                clip.min.y.points(),
                clip.width().points(),
                clip.height().points(),
                matrix(m),
                name
            );
        }
    }
    out
}
fn repair_region_enabled(index: usize, edges: [bool; 4]) -> bool {
    let [top, bottom, left, right] = edges;
    match index {
        0 => left,
        1 => right,
        2 => bottom,
        3 => top,
        4 => left || bottom,
        5 => right || bottom,
        6 => left || top,
        7 => right || top,
        _ => false,
    }
}

fn mark_commands(page: &crate::PlannedPrinterPage, marks: &ProductionMarks) -> String {
    if !marks.any() {
        return String::new();
    }
    let mut out = format!("q {} G {} w\n", marks.gray, marks.weight.points());
    for placement in &page.placements {
        let supplied_offset = match marks.offset {
            MarkOffset::Automatic => {
                let trim = placement.trim_rect;
                let bleed = placement.bleed_rect;
                Length::from_points(
                    [
                        (trim.min.x - bleed.min.x).points(),
                        (bleed.max.x - trim.max.x).points(),
                        (trim.min.y - bleed.min.y).points(),
                        (bleed.max.y - trim.max.y).points(),
                    ]
                    .into_iter()
                    .fold(0.0, f64::max),
                ) + Length::from_mm(1.0)
            }
            MarkOffset::Custom(value) => value,
        };
        if marks.trim {
            draw_corner_marks(&mut out, placement.trim_rect, supplied_offset, marks.length);
        }
        if marks.bleed {
            draw_corner_marks(
                &mut out,
                placement.bleed_rect,
                Length::from_mm(1.0),
                marks.length,
            );
        }
    }
    if marks.fold {
        draw_fold_marks(&mut out, &page.fold_lines, &page.placements, marks.length);
    }
    if marks.registration {
        draw_registration(&mut out, &page.placements, marks.length);
    }
    if marks.sewing {
        draw_sewing(&mut out, &page.fold_lines, marks.length);
    }
    if marks.collation {
        draw_collation(&mut out, page, marks.length);
    }
    out.push_str("Q\n");
    out
}
fn line(out: &mut String, a: Point, b: Point) {
    let _ = writeln!(
        out,
        "{} {} m {} {} l S",
        a.x.points(),
        a.y.points(),
        b.x.points(),
        b.y.points()
    );
}
fn draw_corner_marks(
    out: &mut String,
    r: Rect,
    offset: pdf_units::Length,
    length: pdf_units::Length,
) {
    let o = offset.points();
    let l = length.points();
    let (x0, y0, x1, y1) = (
        r.min.x.points(),
        r.min.y.points(),
        r.max.x.points(),
        r.max.y.points(),
    );
    for y in [y0, y1] {
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x0 - o - l),
                pdf_units::Length::from_points(y),
            ),
            Point::new(
                pdf_units::Length::from_points(x0 - o),
                pdf_units::Length::from_points(y),
            ),
        );
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x1 + o),
                pdf_units::Length::from_points(y),
            ),
            Point::new(
                pdf_units::Length::from_points(x1 + o + l),
                pdf_units::Length::from_points(y),
            ),
        );
    }
    for x in [x0, x1] {
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y0 - o - l),
            ),
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y0 - o),
            ),
        );
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y1 + o),
            ),
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y1 + o + l),
            ),
        );
    }
}
fn draw_fold_marks(
    out: &mut String,
    folds: &[(Point, Point)],
    placements: &[PlannedPlacement],
    length: pdf_units::Length,
) {
    let Some(first) = placements.first() else {
        return;
    };
    let envelope = placements
        .iter()
        .skip(1)
        .fold(first.bleed_rect, |bounds, p| {
            Rect::from_points(
                bounds.min.x.points().min(p.bleed_rect.min.x.points()),
                bounds.min.y.points().min(p.bleed_rect.min.y.points()),
                bounds.max.x.points().max(p.bleed_rect.max.x.points()),
                bounds.max.y.points().max(p.bleed_rect.max.y.points()),
            )
        });
    let offset = pdf_units::Length::from_mm(1.0);
    for (a, b) in folds {
        if (a.x - b.x).points().abs() < 0.01 {
            line(
                out,
                Point::new(a.x, envelope.min.y - offset - length),
                Point::new(a.x, envelope.min.y - offset),
            );
            line(
                out,
                Point::new(b.x, envelope.max.y + offset),
                Point::new(b.x, envelope.max.y + offset + length),
            );
        } else {
            line(
                out,
                Point::new(envelope.min.x - offset - length, a.y),
                Point::new(envelope.min.x - offset, a.y),
            );
            line(
                out,
                Point::new(envelope.max.x + offset, b.y),
                Point::new(envelope.max.x + offset + length, b.y),
            );
        }
    }
}
fn draw_registration(out: &mut String, placements: &[PlannedPlacement], length: pdf_units::Length) {
    if placements.is_empty() {
        return;
    }
    let min_x = placements
        .iter()
        .map(|p| p.bleed_rect.min.x.points())
        .fold(f64::INFINITY, f64::min);
    let max_x = placements
        .iter()
        .map(|p| p.bleed_rect.max.x.points())
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = placements
        .iter()
        .map(|p| p.bleed_rect.min.y.points())
        .fold(f64::INFINITY, f64::min);
    let max_y = placements
        .iter()
        .map(|p| p.bleed_rect.max.y.points())
        .fold(f64::NEG_INFINITY, f64::max);
    let l = length.points() / 2.0;
    for (x, y) in [
        (f64::midpoint(min_x, max_x), min_y - length.points()),
        (f64::midpoint(min_x, max_x), max_y + length.points()),
    ] {
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x - l),
                pdf_units::Length::from_points(y),
            ),
            Point::new(
                pdf_units::Length::from_points(x + l),
                pdf_units::Length::from_points(y),
            ),
        );
        line(
            out,
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y - l),
            ),
            Point::new(
                pdf_units::Length::from_points(x),
                pdf_units::Length::from_points(y + l),
            ),
        );
    }
}
fn draw_sewing(out: &mut String, folds: &[(Point, Point)], length: pdf_units::Length) {
    if let Some((a, b)) = folds
        .iter()
        .find(|(a, b)| (a.x - b.x).points().abs() < 0.01)
    {
        for fraction in [0.25, 0.5, 0.75] {
            let y = a.y.points() + (b.y - a.y).points() * fraction;
            line(
                out,
                Point::new(a.x - length * 0.5, pdf_units::Length::from_points(y)),
                Point::new(a.x + length * 0.5, pdf_units::Length::from_points(y)),
            );
        }
    }
}
fn draw_collation(out: &mut String, page: &crate::PlannedPrinterPage, length: pdf_units::Length) {
    let Some(p) = page.placements.first() else {
        return;
    };
    let y = p.trim_rect.min.y + length * (page.physical_sheet % 8) as f64;
    line(
        out,
        Point::new(p.trim_rect.min.x - length, y),
        Point::new(p.trim_rect.min.x, y),
    );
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
fn finish_document(doc: &mut Document, pages: ObjectId, kids: &[Object]) {
    doc.objects.insert(
        pages,
        Object::Dictionary(
            dictionary! {"Type"=>"Pages","Kids"=>kids.to_owned(),"Count"=>kids.len()as i64},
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
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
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
    fn rotated_non_zero_finish_origin_is_normalized_before_rotation() {
        let placement = PlannedPlacement {
            source_page: Some(0),
            trim_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            clip_rect: Rect::from_points(0.0, 0.0, 200.0, 100.0),
            source_reference_rect: Rect::from_points(10.0, 20.0, 110.0, 220.0),
            source_bleed_rect: Rect::from_points(10.0, 20.0, 110.0, 220.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 90,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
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

    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
    #[test]
    fn raster_repeat_fills_four_edges_and_four_corners() {
        let p = PlannedPlacement {
            source_page: Some(0),
            trim_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            bleed_rect: Rect::from_points(0.0, 0.0, 106.0, 206.0),
            clip_rect: Rect::from_points(3.0, 3.0, 103.0, 203.0),
            source_reference_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            source_bleed_rect: Rect::from_points(0.0, 0.0, 100.0, 200.0),
            transform: AffineTransform::IDENTITY,
            rotation_degrees: 0,
            edge_roles: [crate::EdgeRole::TrimCut; 4],
            synthetic_bleed_edges: [true; 4],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let commands = raster_repeat_commands(
            "P0",
            &p,
            Rect::from_points(0.0, 0.0, 100.0, 200.0),
            AffineTransform::IDENTITY,
            300,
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
        assert!((first_clip_width - 3.24).abs() < 0.001);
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
            press_sheet: pdf_units::Size::from_mm(500.0, 500.0),
            bleed: crate::BleedOptions {
                repair: BleedRepair::RasterMirror,
                raster_resolution: crate::RasterResolution(300),
                ..crate::BleedOptions::default()
            },
            ..crate::ProductionOptions::default()
        };
        let plan = crate::analyze_imposition(&[source.clone()], &options).unwrap();
        let rendered = render_imposition(&[source], &plan).unwrap();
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
        assert!(!images.is_empty());
        assert!(images.iter().all(
            |image| image.dict.get(b"ColorSpace").unwrap().as_name().unwrap() == b"DeviceRGB"
        ));
        assert!(images.iter().all(|image| image.dict.get(b"Filter").is_ok()));
    }

    #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
    #[test]
    fn a5_on_a3_raster_repeat_has_continuous_bleed_and_visible_marks() {
        let mut source = Document::with_version("1.7");
        let pages = source.new_object_id();
        let content = source.add_object(Stream::new(
            Dictionary::new(),
            b"0.1 0.7 0.7 rg 0 0 419.53 595.28 re f".to_vec(),
        ));
        let page = source.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
            "CropBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
            "TrimBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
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
            press_sheet: pdf_units::Size::from_mm(420.0, 297.0),
            bleed: crate::BleedOptions {
                repair: BleedRepair::RasterRepeatEdge,
                raster_resolution: crate::RasterResolution(300),
                ..crate::BleedOptions::default()
            },
            ..crate::ProductionOptions::default()
        };
        options.marks.trim = true;
        options.marks.bleed = true;
        options.marks.registration = true;
        let plan = crate::analyze_imposition(std::slice::from_ref(&source), &options).unwrap();
        let placement = plan.printer_pages[0]
            .placements
            .iter()
            .find(|placement| placement.source_page.is_some())
            .unwrap()
            .clone();
        let mut rendered = render_imposition(&[source], &plan).unwrap();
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
                .chunks_exact(3)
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
