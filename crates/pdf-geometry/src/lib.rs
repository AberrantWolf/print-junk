//! Strict PDF page-box resolution and normalized page geometry.
//!
//! No fallback paper size is used: malformed or missing required geometry is
//! reported at the document boundary so production output cannot silently change.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_units::{AffineTransform, Insets, Rect, Size};
use thiserror::Error;
mod snapshot;
mod text_map;
pub use snapshot::{PdfSourceSnapshot, SourceFingerprint, SourceIdentity};

#[derive(Debug, Error)]
pub enum GeometryError {
    #[error("PDF source I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("PDF object error: {0}")]
    Pdf(#[from] lopdf::Error),
    #[error("page {page}: missing required MediaBox")]
    MissingMediaBox { page: usize },
    #[error("page {page}: malformed {name}; expected four finite numbers")]
    MalformedBox { page: usize, name: &'static str },
    #[error("page {page}: {name} has zero or negative dimensions")]
    EmptyBox { page: usize, name: &'static str },
    #[error("page {page}: {inner} is not contained by {outer}")]
    BoxNotContained {
        page: usize,
        inner: &'static str,
        outer: &'static str,
    },
    #[error("page {page}: unsupported Rotate value {value}; expected 0, 90, 180, or 270")]
    UnsupportedRotation { page: usize, value: i64 },
    #[error("page {page}: malformed Rotate; expected an integer")]
    MalformedRotation { page: usize },
    #[error("page {page}: UserUnit must be finite and greater than zero")]
    InvalidUserUnit { page: usize },
    #[error("cyclic indirect PDF object reference")]
    CyclicReference,
    #[error("font {font:?}: cannot safely inspect ToUnicode map: {reason}")]
    InvalidTextMap { font: ObjectId, reason: String },
}

pub type Result<T> = std::result::Result<T, GeometryError>;

/// A `ToUnicode` mapping this large is not a glyph or ligature mapping. It is
/// almost certainly a producer bug that assigned a paragraph (or more) to one
/// glyph. Such maps can make text extraction expand by orders of magnitude and
/// have caused print consumers to exhaust memory while flattening a page.
pub const MAX_REASONABLE_TOUNICODE_MAPPING_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathologicalTextMap {
    pub font_id: ObjectId,
    pub maximum_mapping_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxOrigin {
    Explicit,
    Defaulted,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedBox {
    pub rect: Rect,
    pub origin: BoxOrigin,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageGeometry {
    pub page_number: usize,
    pub page_id: ObjectId,
    pub media_box: Rect,
    pub crop_box: ResolvedBox,
    pub trim_box: ResolvedBox,
    pub bleed_box: ResolvedBox,
    pub available_bleed: Insets,
    pub rotation: u16,
    pub user_unit: f64,
    pub normalized_size: Size,
    pub source_to_normalized: AffineTransform,
}

impl PageGeometry {
    pub fn explicit_trim_box(&self) -> Option<Rect> {
        (self.trim_box.origin == BoxOrigin::Explicit).then_some(self.trim_box.rect)
    }
    pub fn normalized_rect(&self, rect: Rect) -> Rect {
        self.source_to_normalized.transform_rect(rect)
    }
}

pub fn analyze_document(doc: &Document) -> Result<Vec<PageGeometry>> {
    doc.get_pages()
        .into_iter()
        .enumerate()
        .map(|(i, (_, id))| resolve_page_geometry(doc, id, i + 1))
        .collect()
}

/// Find malformed text maps that can turn a modest PDF page into megabytes of
/// extracted text. The limit remains deliberately generous: normal glyphs,
/// ligatures, emoji sequences, and shaped clusters are all far smaller.
pub fn pathological_text_maps(doc: &Document) -> Result<Vec<PathologicalTextMap>> {
    let mut issues = Vec::new();
    for (&font_id, object) in &doc.objects {
        let Ok(font) = object.as_dict() else {
            continue;
        };
        let Ok(to_unicode) = font.get(b"ToUnicode") else {
            continue;
        };
        let Ok(stream) = deref(doc, to_unicode)?.as_stream() else {
            continue;
        };
        let data = text_map::decode(stream).map_err(|error| GeometryError::InvalidTextMap {
            font: font_id,
            reason: error.to_string(),
        })?;
        let maximum_mapping_bytes = text_map::maximum_mapping_bytes(&data);
        if maximum_mapping_bytes > MAX_REASONABLE_TOUNICODE_MAPPING_BYTES {
            issues.push(PathologicalTextMap {
                font_id,
                maximum_mapping_bytes,
            });
        }
    }
    Ok(issues)
}

pub fn resolve_page_geometry(
    doc: &Document,
    page_id: ObjectId,
    page_number: usize,
) -> Result<PageGeometry> {
    let page = doc.get_dictionary(page_id)?;
    let media = inherited(doc, page_id, b"MediaBox")
        .ok_or(GeometryError::MissingMediaBox { page: page_number })?;
    let media_box = parse_box(doc, media, page_number, "MediaBox")?;
    let crop_raw = inherited(doc, page_id, b"CropBox");
    let crop_box = ResolvedBox {
        rect: match crop_raw {
            Some(v) => parse_box(doc, v, page_number, "CropBox")?,
            None => media_box,
        },
        origin: if crop_raw.is_some() {
            BoxOrigin::Explicit
        } else {
            BoxOrigin::Defaulted
        },
    };
    require_contained(page_number, crop_box.rect, "CropBox", media_box, "MediaBox")?;

    let trim_raw = page.get(b"TrimBox").ok();
    let trim_box = ResolvedBox {
        rect: match trim_raw {
            Some(v) => parse_box(doc, v, page_number, "TrimBox")?,
            None => crop_box.rect,
        },
        origin: if trim_raw.is_some() {
            BoxOrigin::Explicit
        } else {
            BoxOrigin::Defaulted
        },
    };
    require_contained(
        page_number,
        trim_box.rect,
        "TrimBox",
        crop_box.rect,
        "CropBox",
    )?;

    let bleed_raw = page.get(b"BleedBox").ok();
    let bleed_box = ResolvedBox {
        rect: match bleed_raw {
            Some(v) => parse_box(doc, v, page_number, "BleedBox")?,
            None => crop_box.rect,
        },
        origin: if bleed_raw.is_some() {
            BoxOrigin::Explicit
        } else {
            BoxOrigin::Defaulted
        },
    };
    require_contained(
        page_number,
        bleed_box.rect,
        "BleedBox",
        media_box,
        "MediaBox",
    )?;
    require_contained(
        page_number,
        trim_box.rect,
        "TrimBox",
        bleed_box.rect,
        "BleedBox",
    )?;

    let rotation_value = inherited(doc, page_id, b"Rotate")
        .map(|object| {
            deref(doc, object)?
                .as_i64()
                .map_err(|_| GeometryError::MalformedRotation { page: page_number })
        })
        .transpose()?
        .unwrap_or(0_i64);
    let rotation = match rotation_value.rem_euclid(360) {
        0 => 0,
        90 => 90,
        180 => 180,
        270 => 270,
        value => {
            return Err(GeometryError::UnsupportedRotation {
                page: page_number,
                value,
            });
        }
    };
    let user_unit = match inherited(doc, page_id, b"UserUnit") {
        Some(o) => {
            number(deref(doc, o)?).ok_or(GeometryError::InvalidUserUnit { page: page_number })?
        }
        None => 1.0,
    };
    if !user_unit.is_finite() || user_unit <= 0.0 {
        return Err(GeometryError::InvalidUserUnit { page: page_number });
    }

    let source_to_normalized = normalization_transform(media_box, rotation, user_unit);
    let normalized_media = source_to_normalized.transform_rect(media_box);
    let clipped_bleed =
        bleed_box
            .rect
            .intersection(media_box)
            .ok_or(GeometryError::BoxNotContained {
                page: page_number,
                inner: "BleedBox",
                outer: "MediaBox",
            })?;
    let normalized_bleed = source_to_normalized.transform_rect(clipped_bleed);
    let normalized_trim = source_to_normalized.transform_rect(trim_box.rect);
    let available_bleed = Insets {
        top: normalized_bleed.max.y - normalized_trim.max.y,
        bottom: normalized_trim.min.y - normalized_bleed.min.y,
        left: normalized_trim.min.x - normalized_bleed.min.x,
        right: normalized_bleed.max.x - normalized_trim.max.x,
    };
    Ok(PageGeometry {
        page_number,
        page_id,
        media_box,
        crop_box,
        trim_box,
        bleed_box,
        available_bleed,
        rotation: rotation as u16,
        user_unit,
        normalized_size: normalized_media.size(),
        source_to_normalized,
    })
}

fn require_contained(
    page: usize,
    inner: Rect,
    inner_name: &'static str,
    outer: Rect,
    outer_name: &'static str,
) -> Result<()> {
    if outer.contains(inner) {
        Ok(())
    } else {
        Err(GeometryError::BoxNotContained {
            page,
            inner: inner_name,
            outer: outer_name,
        })
    }
}

fn parse_box(doc: &Document, object: &Object, page: usize, name: &'static str) -> Result<Rect> {
    let object = deref(doc, object)?;
    let values = object
        .as_array()
        .map_err(|_| GeometryError::MalformedBox { page, name })?;
    if values.len() != 4 {
        return Err(GeometryError::MalformedBox { page, name });
    }
    let nums: Vec<f64> = values
        .iter()
        .map(|v| deref(doc, v).ok().and_then(number))
        .collect::<Option<_>>()
        .ok_or(GeometryError::MalformedBox { page, name })?;
    if !nums.iter().all(|n| n.is_finite()) {
        return Err(GeometryError::MalformedBox { page, name });
    }
    let rect = Rect::from_points(nums[0], nums[1], nums[2], nums[3]);
    if !rect.is_valid() {
        return Err(GeometryError::EmptyBox { page, name });
    }
    Ok(rect)
}

fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(v) => Some(*v as f64),
        Object::Real(v) => Some(f64::from(*v)),
        _ => None,
    }
}

fn deref<'a>(doc: &'a Document, mut object: &'a Object) -> Result<&'a Object> {
    let mut seen = HashSet::new();
    while let Object::Reference(id) = object {
        if !seen.insert(*id) {
            return Err(GeometryError::CyclicReference);
        }
        object = doc.get_object(*id)?;
    }
    Ok(object)
}

fn inherited<'a>(doc: &'a Document, page_id: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut current = page_id;
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(current) {
            return None;
        }
        let dict = doc.get_dictionary(current).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value);
        }
        current = match dict.get(b"Parent").ok()? {
            Object::Reference(id) => *id,
            _ => return None,
        };
    }
}

fn normalization_transform(media: Rect, rotation: i64, unit: f64) -> AffineTransform {
    let w = media.width().points() * unit;
    let h = media.height().points() * unit;
    let base = AffineTransform::translate(-media.min.x.points(), -media.min.y.points())
        .then(AffineTransform::scale(unit, unit));
    let rotate = AffineTransform::quarter_turn_clockwise(
        (rotation / 90) as u8,
        Size::new(
            pdf_units::Length::from_points(w),
            pdf_units::Length::from_points(h),
        ),
    );
    base.then(rotate)
}

/// Create a normalized Form `XObject`, including inherited resources and a page Group.
pub fn create_page_form<S: BuildHasher>(
    output: &mut Document,
    source: &Document,
    geometry: &PageGeometry,
    cache: &mut HashMap<ObjectId, ObjectId, S>,
) -> Result<ObjectId> {
    let page = source.get_dictionary(geometry.page_id)?;
    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Form".to_vec()));
    dict.set("FormType", Object::Integer(1));
    // Form BBox is in form/source coordinates, before Matrix is applied.
    dict.set("BBox", rect_object(geometry.media_box));
    let m = geometry.source_to_normalized;
    dict.set(
        "Matrix",
        Object::Array(
            [m.a, m.b, m.c, m.d, m.e, m.f]
                .into_iter()
                .map(|v| Object::Real(v as f32))
                .collect(),
        ),
    );
    if let Some(resources) = inherited(source, geometry.page_id, b"Resources") {
        dict.set("Resources", copy_deep(output, source, resources, cache)?);
    }
    if let Ok(group) = page.get(b"Group") {
        dict.set("Group", copy_deep(output, source, group, cache)?);
    }
    let content = page_content(source, page)?;
    Ok(output.add_object(Stream::new(dict, content)))
}

fn rect_object(r: Rect) -> Object {
    Object::Array(
        [
            r.min.x.points(),
            r.min.y.points(),
            r.max.x.points(),
            r.max.y.points(),
        ]
        .into_iter()
        .map(|v| Object::Real(v as f32))
        .collect(),
    )
}

fn page_content(doc: &Document, page: &Dictionary) -> Result<Vec<u8>> {
    let Ok(contents) = page.get(b"Contents") else {
        return Ok(Vec::new());
    };
    let contents = deref(doc, contents)?;
    match contents {
        Object::Stream(s) => Ok(s
            .decompressed_content()
            .unwrap_or_else(|_| s.content.clone())),
        Object::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Object::Stream(s) = deref(doc, item)? {
                    out.extend(
                        s.decompressed_content()
                            .unwrap_or_else(|_| s.content.clone()),
                    );
                    out.push(b'\n');
                }
            }
            Ok(out)
        }
        _ => Ok(Vec::new()),
    }
}

pub fn copy_deep<S: BuildHasher>(
    output: &mut Document,
    source: &Document,
    object: &Object,
    cache: &mut HashMap<ObjectId, ObjectId, S>,
) -> Result<Object> {
    Ok(match object {
        Object::Reference(id) => {
            if let Some(new) = cache.get(id) {
                return Ok(Object::Reference(*new));
            }
            let placeholder = output.new_object_id();
            cache.insert(*id, placeholder);
            let copied = copy_deep(output, source, source.get_object(*id)?, cache)?;
            output.objects.insert(placeholder, copied);
            Object::Reference(placeholder)
        }
        Object::Array(a) => Object::Array(
            a.iter()
                .map(|o| copy_deep(output, source, o, cache))
                .collect::<Result<_>>()?,
        ),
        Object::Dictionary(d) => {
            let mut n = Dictionary::new();
            for (k, v) in d {
                n.set(k.clone(), copy_deep(output, source, v, cache)?);
            }
            Object::Dictionary(n)
        }
        Object::Stream(s) => {
            let mut d = Dictionary::new();
            for (k, v) in &s.dict {
                d.set(k.clone(), copy_deep(output, source, v, cache)?);
            }
            Object::Stream(Stream {
                dict: d,
                content: s.content.clone(),
                allows_compression: s.allows_compression,
                start_position: None,
            })
        }
        other => other.clone(),
    })
}

/// Ensure generated PDFs expose explicit production page boxes.
pub fn set_explicit_page_boxes(doc: &mut Document, trim: Rect, bleed: Insets) -> Result<()> {
    let bleed_box = Rect::from_points(
        trim.min.x.points() - bleed.left.points(),
        trim.min.y.points() - bleed.bottom.points(),
        trim.max.x.points() + bleed.right.points(),
        trim.max.y.points() + bleed.top.points(),
    );
    for id in doc.get_pages().into_values() {
        let page = doc.get_dictionary_mut(id)?;
        page.set("MediaBox", rect_object(bleed_box));
        page.set("CropBox", rect_object(bleed_box));
        page.set("TrimBox", rect_object(trim));
        page.set("BleedBox", rect_object(bleed_box));
    }
    Ok(())
}

/// Make every existing page box explicit, using its resolved `MediaBox` as a
/// zero-bleed finished size. Intended for trusted PDF generators such as Typst.
pub fn make_media_box_explicit_finish(doc: &mut Document) -> Result<()> {
    let pages: Vec<_> = doc.get_pages().into_values().collect();
    let geometries: Vec<_> = pages
        .iter()
        .enumerate()
        .map(|(index, id)| resolve_page_geometry(doc, *id, index + 1))
        .collect::<Result<_>>()?;
    for (id, geometry) in pages.into_iter().zip(geometries) {
        let page = doc.get_dictionary_mut(id)?;
        let page_box = rect_object(geometry.media_box);
        page.set("MediaBox", page_box.clone());
        page.set("CropBox", page_box.clone());
        page.set("TrimBox", page_box.clone());
        page.set("BleedBox", page_box);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_abs_diff_eq;
    use lopdf::{content::Content, dictionary};
    use pdf_units::{Length, Point};

    fn page_doc(page: Dictionary, parent: Dictionary) -> (Document, ObjectId) {
        let mut d = Document::with_version("1.7");
        let parent_id = d.add_object(parent);
        let mut page = page;
        page.set("Parent", parent_id);
        let page_id = d.add_object(page);
        (d, page_id)
    }
    fn box_array(values: [i64; 4]) -> Vec<Object> {
        values.into_iter().map(Object::Integer).collect()
    }

    #[test]
    fn resolves_inheritance_origin_rotation_and_user_unit() {
        let parent = dictionary! {"MediaBox"=>box_array([-10,-20,190,80]),"CropBox"=>box_array([0,-10,180,70]),"Rotate"=>90,"UserUnit"=>2};
        let page = dictionary! {"Type"=>"Page","TrimBox"=>box_array([10,0,170,60]),"BleedBox"=>box_array([5,-5,175,65])};
        let (doc, id) = page_doc(page, parent);
        let g = resolve_page_geometry(&doc, id, 1).unwrap();
        assert_eq!(g.rotation, 90);
        assert_eq!(g.trim_box.origin, BoxOrigin::Explicit);
        assert_abs_diff_eq!(g.normalized_size.width.points(), 200.0);
        assert_abs_diff_eq!(g.normalized_size.height.points(), 400.0);
        assert_abs_diff_eq!(g.available_bleed.left.points(), 10.0);
        assert_abs_diff_eq!(g.available_bleed.top.points(), 10.0);
    }

    #[test]
    fn preserves_defaulted_box_status() {
        let (doc, id) = page_doc(
            dictionary! {"Type"=>"Page"},
            dictionary! {"MediaBox"=>box_array([0,0,100,200])},
        );
        let g = resolve_page_geometry(&doc, id, 1).unwrap();
        assert_eq!(g.trim_box.origin, BoxOrigin::Defaulted);
        assert_eq!(g.bleed_box.origin, BoxOrigin::Defaulted);
    }

    #[test]
    fn rejects_malformed_and_non_contained_boxes() {
        let (doc, id) = page_doc(
            dictionary! {"Type"=>"Page","TrimBox"=>box_array([0,0,110,100])},
            dictionary! {"MediaBox"=>box_array([0,0,100,100])},
        );
        assert!(matches!(
            resolve_page_geometry(&doc, id, 1),
            Err(GeometryError::BoxNotContained { .. })
        ));
    }

    #[test]
    fn transform_inverse_round_trip() {
        let t = AffineTransform::new(0.0, 2.0, -2.0, 0.0, 30.0, 40.0);
        let p = Point::new(Length::from_points(-7.0), Length::from_points(11.0));
        let back = t.inverse().unwrap().transform_point(t.transform_point(p));
        assert_abs_diff_eq!(back.x.points(), p.x.points(), epsilon = 1e-10);
        assert_abs_diff_eq!(back.y.points(), p.y.points(), epsilon = 1e-10);
    }

    #[test]
    fn resolves_indirect_boxes_and_all_supported_rotations() {
        for (rotation, width, height) in [
            (0, 200.0, 100.0),
            (90, 100.0, 200.0),
            (180, 200.0, 100.0),
            (270, 100.0, 200.0),
        ] {
            let mut doc = Document::with_version("1.7");
            let media = doc.add_object(Object::Array(box_array([-10, -20, 190, 80])));
            let parent = doc.add_object(dictionary! {"MediaBox"=>media,"Rotate"=>rotation});
            let page = doc.add_object(dictionary! {"Type"=>"Page","Parent"=>parent});
            let geometry = resolve_page_geometry(&doc, page, 1).unwrap();
            assert_abs_diff_eq!(geometry.normalized_size.width.points(), width);
            assert_abs_diff_eq!(geometry.normalized_size.height.points(), height);
        }
    }

    #[test]
    fn rejects_malformed_rotation_and_ignores_non_inheritable_trim() {
        let (doc, id) = page_doc(
            dictionary! {"Type"=>"Page"},
            dictionary! {
                "MediaBox"=>box_array([0,0,100,100]),
                "TrimBox"=>box_array([10,10,90,90]),
                "Rotate"=>"sideways"
            },
        );
        assert!(matches!(
            resolve_page_geometry(&doc, id, 1),
            Err(GeometryError::MalformedRotation { .. })
        ));

        let (doc, id) = page_doc(
            dictionary! {"Type"=>"Page"},
            dictionary! {
                "MediaBox"=>box_array([0,0,100,100]),
                "TrimBox"=>box_array([10,10,90,90])
            },
        );
        assert_eq!(
            resolve_page_geometry(&doc, id, 1).unwrap().trim_box.origin,
            BoxOrigin::Defaulted
        );
    }

    #[test]
    fn form_copies_inherited_resources_and_page_transparency_group() {
        let resources = dictionary! {"ProcSet"=>vec![Object::Name(b"PDF".to_vec())]};
        let group = dictionary! {"S"=>"Transparency","CS"=>"DeviceRGB"};
        let (source, id) = page_doc(
            dictionary! {"Type"=>"Page","Group"=>group},
            dictionary! {"MediaBox"=>box_array([0,0,100,100]),"Resources"=>resources},
        );
        let geometry = resolve_page_geometry(&source, id, 1).unwrap();
        let mut output = Document::with_version("1.7");
        let form = create_page_form(&mut output, &source, &geometry, &mut HashMap::new()).unwrap();
        let stream = output.get_object(form).unwrap().as_stream().unwrap();
        assert!(stream.dict.get(b"Resources").is_ok());
        assert!(stream.dict.get(b"Group").is_ok());
    }

    #[test]
    fn page_form_preserves_text_and_graphics_state() {
        let content = Content {
            operations: vec![
                lopdf::content::Operation::new("q", vec![]),
                lopdf::content::Operation::new("BT", vec![]),
                lopdf::content::Operation::new("g", vec![0.5.into()]),
                lopdf::content::Operation::new(
                    "Tj",
                    vec![Object::string_literal("do not mirror live text")],
                ),
                lopdf::content::Operation::new("ET", vec![]),
                lopdf::content::Operation::new("Do", vec![Object::Name(b"Artwork".to_vec())]),
                lopdf::content::Operation::new("Q", vec![]),
            ],
        }
        .encode()
        .unwrap();
        let (mut source, id) = page_doc(
            dictionary! {"Type"=>"Page"},
            dictionary! {"MediaBox"=>box_array([0,0,100,100])},
        );
        let content_id = source.add_object(Stream::new(Dictionary::new(), content));
        source
            .get_dictionary_mut(id)
            .unwrap()
            .set("Contents", content_id);
        let geometry = resolve_page_geometry(&source, id, 1).unwrap();
        let mut output = Document::with_version("1.7");
        let form = create_page_form(&mut output, &source, &geometry, &mut HashMap::new()).unwrap();
        let stream = output.get_object(form).unwrap().as_stream().unwrap();
        let operators: Vec<_> = Content::decode(&stream.content)
            .unwrap()
            .operations
            .into_iter()
            .map(|operation| operation.operator)
            .collect();
        assert_eq!(operators, ["q", "BT", "g", "Tj", "ET", "Do", "Q"]);
    }

    #[test]
    fn detects_paragraph_sized_tounicode_glyph_mappings() {
        let mut document = Document::with_version("1.7");
        let oversized = "0041".repeat(MAX_REASONABLE_TOUNICODE_MAPPING_BYTES / 2 + 1);
        let cmap = format!("1 beginbfchar\n<0001> <{oversized}>\nendbfchar\n");
        let cmap_id = document.add_object(Stream::new(Dictionary::new(), cmap.into_bytes()));
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "ToUnicode" => cmap_id,
        });
        assert_eq!(
            pathological_text_maps(&document).unwrap(),
            [PathologicalTextMap {
                font_id,
                maximum_mapping_bytes: MAX_REASONABLE_TOUNICODE_MAPPING_BYTES + 2,
            }]
        );
    }

    #[test]
    fn accepts_normal_glyph_and_ligature_text_mappings() {
        let mut document = Document::with_version("1.7");
        let cmap = b"2 beginbfchar\n<0001> <0041>\n<0002> <00660069>\nendbfchar\n";
        let cmap_id = document.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));
        document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "ToUnicode" => cmap_id,
        });
        assert_eq!(pathological_text_maps(&document).unwrap().len(), 0);
    }
}
