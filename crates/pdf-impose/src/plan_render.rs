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

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
#[derive(Clone, Copy)]
struct RasterRepairForm {
    id: ObjectId,
    pixel_width: f64,
    pixel_height: f64,
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
const RASTER_STITCH_OVERLAP_POINTS: f64 = 2.0;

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
        let mut raster_forms: HashMap<usize, RasterRepairForm> = HashMap::new();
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
                // Vector repair is an underlay so the source clip is composited
                // against reflected artwork rather than white media.
                if plan.options.bleed.repair == BleedRepair::VectorMirror
                    && placement.synthetic_bleed_edges.contains(&true)
                {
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
                content.push_str(&placement_commands(&name, placement));
                // Raster modes sample a fully interior edge and overlay a narrow
                // strip at trim, covering pale antialiasing when artwork ends
                // exactly at the finished-page boundary.
                content.push_str(&raster_repair);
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
    placement: &PlannedPlacement,
    repair: BleedRepair,
    ppi: u16,
) -> Result<RasterRepairForm> {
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
    let size = source.geometry.normalized_size;
    let pixel_width = size.width.points() / f64::from(width);
    let pixel_height = size.height.points() / f64::from(height);
    let finish = source.finish_rect;
    let finish_left = point_to_pixel(finish.min.x.points(), size.width.points(), width);
    let finish_right = point_to_pixel(finish.max.x.points(), size.width.points(), width);
    let finish_top = point_to_row(finish.max.y.points(), size.height.points(), height);
    let finish_bottom = point_to_row(finish.min.y.points(), size.height.points(), height);
    let finish_pixel_width = finish_right.saturating_sub(finish_left).max(1);
    let finish_pixel_height = finish_bottom.saturating_sub(finish_top).max(1);

    let base = source_placement_transform(placement);
    let scale_x = base.a.hypot(base.b).max(f64::EPSILON);
    let scale_y = base.c.hypot(base.d).max(f64::EPSILON);
    let output_band_x = (placement.trim_rect.min.x - placement.bleed_rect.min.x)
        .points()
        .max((placement.bleed_rect.max.x - placement.trim_rect.max.x).points());
    let output_band_y = (placement.trim_rect.min.y - placement.bleed_rect.min.y)
        .points()
        .max((placement.bleed_rect.max.y - placement.trim_rect.max.y).points());
    let (band_x, band_y) = if repair == BleedRepair::RasterRepeatEdge {
        (1, 1)
    } else {
        (
            ((output_band_x / scale_x / pixel_width).ceil() as u32 + 1)
                .clamp(1, finish_pixel_width),
            ((output_band_y / scale_y / pixel_height).ceil() as u32 + 1)
                .clamp(1, finish_pixel_height),
        )
    };
    // Sample one pixel inside the finished page. Artwork that terminates at trim
    // can leave its boundary pixel blended with white by the source renderer.
    let maximum_x_start = finish_right.saturating_sub(band_x);
    let maximum_y_start = finish_bottom.saturating_sub(band_y);
    let left_sample_x = finish_left.saturating_add(1).min(maximum_x_start);
    let right_sample_x = maximum_x_start.saturating_sub(1).max(finish_left);
    let top_sample_y = finish_top.saturating_add(1).min(maximum_y_start);
    let bottom_sample_y = maximum_y_start.saturating_sub(1).max(finish_top);

    let mut resources = Dictionary::new();
    let mut xobjects = Dictionary::new();
    let mut content = String::new();
    let [top, bottom, left, right] = placement.synthetic_bleed_edges;
    if left {
        let id = add_raster_band(
            output,
            &image,
            left_sample_x,
            finish_top,
            band_x,
            finish_pixel_height,
        )?;
        xobjects.set("Left", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /Left Do Q",
            pixel_width * f64::from(band_x),
            finish.height().points(),
            finish.min.x.points(),
            finish.min.y.points()
        );
    }
    if right {
        let id = add_raster_band(
            output,
            &image,
            right_sample_x,
            finish_top,
            band_x,
            finish_pixel_height,
        )?;
        xobjects.set("Right", Object::Reference(id));
        let band_width = pixel_width * f64::from(band_x);
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /Right Do Q",
            band_width,
            finish.height().points(),
            finish.max.x.points() - band_width,
            finish.min.y.points()
        );
    }
    if top {
        let id = add_raster_band(
            output,
            &image,
            finish_left,
            top_sample_y,
            finish_pixel_width,
            band_y,
        )?;
        xobjects.set("Top", Object::Reference(id));
        let band_height = pixel_height * f64::from(band_y);
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /Top Do Q",
            finish.width().points(),
            band_height,
            finish.min.x.points(),
            finish.max.y.points() - band_height
        );
    }
    if bottom {
        let id = add_raster_band(
            output,
            &image,
            finish_left,
            bottom_sample_y,
            finish_pixel_width,
            band_y,
        )?;
        xobjects.set("Bottom", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /Bottom Do Q",
            finish.width().points(),
            pixel_height * f64::from(band_y),
            finish.min.x.points(),
            finish.min.y.points()
        );
    }
    // Dedicated corner samples are painted after the edge bands. Reusing only
    // horizontal and vertical bands for a doubly transformed corner leaves two
    // independently clipped images meeting at the trim axes, which can expose
    // renderer stitching lines. Repeat-edge corners become one nearest-corner
    // pixel; mirror corners retain a small two-dimensional source patch.
    if left && bottom {
        let id = add_raster_band(
            output,
            &image,
            left_sample_x,
            bottom_sample_y,
            band_x,
            band_y,
        )?;
        xobjects.set("BottomLeft", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /BottomLeft Do Q",
            pixel_width * f64::from(band_x),
            pixel_height * f64::from(band_y),
            finish.min.x.points(),
            finish.min.y.points()
        );
    }
    if right && bottom {
        let id = add_raster_band(
            output,
            &image,
            right_sample_x,
            bottom_sample_y,
            band_x,
            band_y,
        )?;
        let width = pixel_width * f64::from(band_x);
        xobjects.set("BottomRight", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /BottomRight Do Q",
            width,
            pixel_height * f64::from(band_y),
            finish.max.x.points() - width,
            finish.min.y.points()
        );
    }
    if left && top {
        let id = add_raster_band(output, &image, left_sample_x, top_sample_y, band_x, band_y)?;
        let height = pixel_height * f64::from(band_y);
        xobjects.set("TopLeft", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /TopLeft Do Q",
            pixel_width * f64::from(band_x),
            height,
            finish.min.x.points(),
            finish.max.y.points() - height
        );
    }
    if right && top {
        let id = add_raster_band(output, &image, right_sample_x, top_sample_y, band_x, band_y)?;
        let width = pixel_width * f64::from(band_x);
        let height = pixel_height * f64::from(band_y);
        xobjects.set("TopRight", Object::Reference(id));
        let _ = writeln!(
            content,
            "q {} 0 0 {} {} {} cm /TopRight Do Q",
            width,
            height,
            finish.max.x.points() - width,
            finish.max.y.points() - height
        );
    }
    resources.set("XObject", xobjects);
    let dict = dictionary! {"Type"=>"XObject","Subtype"=>"Form","FormType"=>1,"BBox"=>vec![Object::Integer(0),Object::Integer(0),Object::Real(size.width.points()as f32),Object::Real(size.height.points()as f32)],"Resources"=>resources};
    Ok(RasterRepairForm {
        id: output.add_object(Stream::new(dict, content.into_bytes())),
        pixel_width,
        pixel_height,
    })
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn point_to_pixel(point: f64, extent: f64, pixels: u32) -> u32 {
    ((point / extent) * f64::from(pixels))
        .round()
        .clamp(0.0, f64::from(pixels)) as u32
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn point_to_row(point: f64, extent: f64, pixels: u32) -> u32 {
    (((extent - point) / extent) * f64::from(pixels))
        .round()
        .clamp(0.0, f64::from(pixels)) as u32
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn add_raster_band(
    output: &mut Document,
    image: &image::RgbaImage,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<ObjectId> {
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for row in y..y + height {
        for column in x..x + width {
            let pixel = image.get_pixel(column, row);
            let alpha = f32::from(pixel[3]) / 255.0;
            for channel in &pixel.0[..3] {
                rgb.push((f32::from(*channel) * alpha + 255.0 * (1.0 - alpha)).round() as u8);
            }
        }
    }
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => i64::from(width),
        "Height" => i64::from(height),
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8,
        "Interpolate" => false,
    };
    let mut stream = Stream::new(dict, rgb);
    stream.compress()?;
    Ok(output.add_object(stream))
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn raster_repeat_commands(
    name: &str,
    p: &PlannedPlacement,
    source: Rect,
    base: AffineTransform,
    pixel_x: f64,
    pixel_y: f64,
) -> String {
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
    // A source raster pixel at production resolution is much smaller than a
    // preview/display pixel (300 ppi is only 0.24 pt). Keep a device-independent
    // PDF-space overlap so low-resolution renderers cannot collapse the repair
    // overlay and expose the source artwork's antialiased boundary.
    let overlap_x = (pixel_x * sx).max(RASTER_STITCH_OVERLAP_POINTS);
    let overlap_y = (pixel_y * sy).max(RASTER_STITCH_OVERLAP_POINTS);
    let left_extent = left + overlap_x;
    let right_extent = right + overlap_x;
    let bottom_extent = bottom + overlap_y;
    let top_extent = top + overlap_y;
    let x_transforms = [
        AffineTransform::new(
            -left_extent / (pixel_x * sx),
            0.0,
            0.0,
            1.0,
            source.min.x.points() * (1.0 + left_extent / (pixel_x * sx)) + overlap_x / sx,
            0.0,
        ),
        AffineTransform::new(
            -right_extent / (pixel_x * sx),
            0.0,
            0.0,
            1.0,
            source.max.x.points() * (1.0 + right_extent / (pixel_x * sx)) - overlap_x / sx,
            0.0,
        ),
    ];
    let y_transforms = [
        AffineTransform::new(
            1.0,
            0.0,
            0.0,
            -bottom_extent / (pixel_y * sy),
            0.0,
            source.min.y.points() * (1.0 + bottom_extent / (pixel_y * sy)) + overlap_y / sy,
        ),
        AffineTransform::new(
            1.0,
            0.0,
            0.0,
            -top_extent / (pixel_y * sy),
            0.0,
            source.max.y.points() * (1.0 + top_extent / (pixel_y * sy)) - overlap_y / sy,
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
            draw_edge_marks(
                &mut out,
                placement.trim_rect,
                cut_edges(placement.edge_roles),
                supplied_offset,
                marks.length,
            );
        }
        if marks.bleed {
            let trim = placement.trim_rect;
            let bleed = placement.bleed_rect;
            let cut = cut_edges(placement.edge_roles);
            draw_edge_marks(
                &mut out,
                bleed,
                [
                    cut[0] && bleed.max.y > trim.max.y,
                    cut[1] && bleed.min.y < trim.min.y,
                    cut[2] && bleed.min.x < trim.min.x,
                    cut[3] && bleed.max.x > trim.max.x,
                ],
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
fn cut_edges(roles: [crate::EdgeRole; 4]) -> [bool; 4] {
    roles.map(|role| matches!(role, crate::EdgeRole::TrimCut | crate::EdgeRole::Crossover))
}

fn draw_edge_marks(
    out: &mut String,
    r: Rect,
    edges: [bool; 4],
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
    for (enabled, y) in [(edges[1], y0), (edges[0], y1)] {
        if !enabled {
            continue;
        }
        if edges[2] {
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
        }
        if edges[3] {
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
    }
    for (enabled, x) in [(edges[2], x0), (edges[3], x1)] {
        if !enabled {
            continue;
        }
        if edges[1] {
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
        }
        if edges[0] {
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

    #[test]
    fn trim_and_bleed_marks_skip_a_folio_spine() {
        let placement = PlannedPlacement {
            source_page: Some(0),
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
            synthetic_bleed_edges: [true, true, true, false],
            scale_percent: (100.0, 100.0),
            creep: Length::ZERO,
        };
        let page = crate::PlannedPrinterPage {
            physical_sheet: 0,
            face: crate::SheetFace::Front,
            placements: vec![placement],
            fold_lines: Vec::new(),
            trim_lines: Vec::new(),
            bleed_lines: Vec::new(),
        };
        let marks = ProductionMarks {
            trim: true,
            bleed: true,
            ..ProductionMarks::default()
        };

        let commands = mark_commands(&page, &marks);

        assert_eq!(commands.matches(" l S").count(), 8);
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
        assert!((first_clip_width - 5.0).abs() < 0.001);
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
