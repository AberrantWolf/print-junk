//! Synthetic bleed-repair form generation (vector mirroring and raster edge/mirror strips).

use std::fmt::Write as _;

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
use pdf_units::Length;
use pdf_units::{AffineTransform, Rect};

use crate::PlannedPlacement;
#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
use crate::{BleedRepair, RenderControl};
#[cfg(any(test, all(feature = "raster-bleed", not(target_arch = "wasm32"))))]
use crate::{ImposeError, Result};

#[cfg(any(test, all(feature = "raster-bleed", not(target_arch = "wasm32"))))]
pub(crate) fn checked_raster_size(size: pdf_units::Size, ppi: u16) -> Result<(u32, u32)> {
    let scale = f64::from(ppi) / 72.0;
    let width = (size.width.points() * scale).ceil();
    let height = (size.height.points() * scale).ceil();
    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || width > f64::from(u32::MAX)
        || height > f64::from(u32::MAX)
        || width * height * 8.0 > 512.0 * 1024.0 * 1024.0
    {
        return Err(ImposeError::Config(
            "raster bleed page exceeds the 512 MiB safety limit; lower the repair resolution"
                .into(),
        ));
    }
    Ok((width as u32, height as u32))
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
#[derive(Clone, Copy)]
pub(crate) struct RasterRepairForm {
    pub(crate) id: ObjectId,
    pub(crate) pixel_width: f64,
    pub(crate) pixel_height: f64,
}

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
pub(crate) fn create_raster_form(
    output: &mut Document,
    source_doc: &crate::PdfSourceSnapshot,
    source: &crate::PlannedSourcePage,
    placement: &PlannedPlacement,
    repair: BleedRepair,
    ppi: u16,
    render_control: &RenderControl,
) -> Result<RasterRepairForm> {
    render_control.check()?;
    if !(72..=2400).contains(&ppi) {
        return Err(ImposeError::Config(
            "raster bleed resolution must be between 72 and 2400 ppi".into(),
        ));
    }
    // Check before serialization and, critically, before the raster allocation.
    // RGBA plus conversion/scratch surfaces are conservatively budgeted at 8 B/px.
    checked_raster_size(source.geometry.normalized_size, ppi)?;
    let scale = f32::from(ppi) / 72.0;
    let (image, _) = junk_libs_platen::render_page_bitmap_from_bytes(
        source_doc.bytes(),
        source.geometry.page_number - 1,
        scale,
    )
    .map_err(|e| ImposeError::Config(format!("raster bleed rendering failed: {e}")))?;
    render_control.check()?;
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

    let base = placement.transform;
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
pub(crate) fn raster_repeat_commands(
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
    // Keep a device-independent overlay and expose the source artwork's antialiased boundary.
    let overlap_x = 0.0;
    let overlap_y = 0.0;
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

pub(crate) fn matrix(m: AffineTransform) -> String {
    format!("{} {} {} {} {} {}", m.a, m.b, m.c, m.d, m.e, m.f)
}

/// Reflect the same Form through independently clipped edge strips and corners.
pub(crate) fn vector_mirror_commands(
    name: &str,
    p: &PlannedPlacement,
    source: Rect,
    base: AffineTransform,
) -> String {
    // Clips and enabled edges are in sheet coordinates. Reflect the placed
    // source bounds in that same space, otherwise rotated pages send artwork
    // toward a different edge and the intended bleed strip clips it away.
    let source = base.transform_rect(source);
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
            let m = base.then(reflection);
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
