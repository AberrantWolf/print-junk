//! EPUB 2/3 package importing with bounded, path-safe resource extraction.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use pj_document::{
    AssetResolver, Block, ContentItem, Diagnostic, FixedLayoutClass, LayoutIntent, Metadata,
    NavigationEntry, PageSide, PageStart, ProgressionDirection, Publication, Severity, SourceRef,
    Viewport,
};
use pj_html::{HtmlBundle, HtmlProfile, import_html, xhtml_image_references};
use regex::Regex;
use roxmltree::{Document, Node};
use sha1::{Digest, Sha1};
use zip::ZipArchive;

type PackageFiles = BTreeMap<String, Vec<u8>>;
type ExtractedPackage = (PackageFiles, Vec<Diagnostic>);

const DEFAULT_MAX_ENTRIES: usize = 20_000;
const DEFAULT_MAX_FILE_SIZE: u64 = 128 * 1024 * 1024;
const DEFAULT_MAX_TOTAL_SIZE: u64 = 1024 * 1024 * 1024;

static VIEWPORT_WIDTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[,;\s])width\s*=\s*([0-9]+(?:\.[0-9]+)?)").unwrap());
static VIEWPORT_HEIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[,;\s])height\s*=\s*([0-9]+(?:\.[0-9]+)?)").unwrap());
static VIEWBOX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)viewBox\s*=\s*[\"']\s*[-+0-9.eE]+[ ,]+[-+0-9.eE]+[ ,]+([-+0-9.eE]+)[ ,]+([-+0-9.eE]+)\s*[\"']"#,
    )
    .unwrap()
});

#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error("invalid EPUB ZIP: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("EPUB XML is invalid: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("EPUB package is invalid: {0}")]
    Invalid(String),
    #[error("EPUB resource is too large: {0}")]
    Limit(String),
    #[error("EPUB uses unsupported encryption/DRM: {0}")]
    Encryption(String),
    #[error("could not read EPUB resource: {0}")]
    Io(#[from] std::io::Error),
}

/// Configurable extraction limits used to resist ZIP bombs.
#[derive(Debug, Clone, Copy)]
pub struct ImportLimits {
    pub max_entries: usize,
    pub max_file_size: u64,
    pub max_total_size: u64,
}

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
            max_total_size: DEFAULT_MAX_TOTAL_SIZE,
        }
    }
}

/// EPUB-specific information retained beside the source-neutral reading order.
#[derive(Debug, Clone)]
pub struct EpubItem {
    pub idref: String,
    pub href: String,
    pub properties: Vec<String>,
    pub fixed_class: Option<FixedLayoutClass>,
    pub viewport: Option<Viewport>,
    pub html: Option<HtmlBundle>,
}

#[derive(Debug, Clone)]
pub struct EpubPublication {
    pub publication: Publication,
    pub package_path: String,
    pub version: String,
    pub cover_href: Option<String>,
    pub items: Vec<EpubItem>,
}

#[derive(Debug, Clone)]
struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: Vec<String>,
    fallback: Option<String>,
}

#[derive(Debug, Clone)]
struct SpineRef {
    idref: String,
    properties: Vec<String>,
}

/// Import an EPUB from bytes using conservative default extraction limits.
pub fn import_epub(bytes: &[u8], source: SourceRef) -> Result<EpubPublication, EpubError> {
    import_epub_with_limits(bytes, source, ImportLimits::default())
}

pub fn import_epub_with_limits(
    bytes: &[u8],
    source: SourceRef,
    limits: ImportLimits,
) -> Result<EpubPublication, EpubError> {
    let (mut files, mut diagnostics) = extract(bytes, limits)?;
    let container = text_file(&files, "META-INF/container.xml")?;
    let container_doc = Document::parse(container)?;
    let package_path = container_doc
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "rootfile")
        .and_then(|node| node.attribute("full-path"))
        .ok_or_else(|| EpubError::Invalid("container.xml has no rootfile".into()))?;
    let package_path = normalize_path(package_path)?;
    let package_xml = text_file(&files, &package_path)?.to_string();
    let package = Document::parse(&package_xml)?;
    let root = package.root_element();
    let version = root.attribute("version").unwrap_or("2.0").to_string();
    let package_dir = parent(&package_path);

    let unique_identifier = unique_identifier(root);
    apply_encryption(&mut files, unique_identifier.as_deref())?;

    let manifest = parse_manifest(root, &package_dir)?;
    let manifest_by_id: HashMap<_, _> = manifest
        .iter()
        .map(|item| (item.id.clone(), item.clone()))
        .collect();
    let (spine, progression, toc_id) = parse_spine(root);
    let global_fixed =
        package_property(root, "rendition:layout").as_deref() == Some("pre-paginated");

    let metadata = parse_metadata(root, unique_identifier);
    let cover_href = cover_href(root, &manifest, &manifest_by_id);
    let mut publication = Publication {
        metadata,
        source: Some(source),
        progression,
        diagnostics: std::mem::take(&mut diagnostics),
        ..Publication::default()
    };
    for (name, resource) in &files {
        let media_type = manifest
            .iter()
            .find(|item| item.href == *name)
            .map(|item| item.media_type.clone());
        publication
            .assets
            .insert(name.clone(), media_type, resource.clone());
    }

    let mut epub_items = Vec::new();
    let mut cover_spine_href = None;
    for spine_ref in spine {
        let Some(item) = resolve_manifest_item(&spine_ref.idref, &manifest_by_id) else {
            publication.diagnostics.push(
                Diagnostic::warning(
                    "epub-missing-spine-item",
                    format!(
                        "skipped reading-order reference {} because the manifest has no matching item",
                        spine_ref.idref
                    ),
                )
                .for_resource(package_path.clone()),
            );
            continue;
        };
        let resource = files.get(&item.href);
        let declared_fixed = layout_for(global_fixed, &spine_ref.properties);
        let cover_wrapper = cover_href.as_deref().is_some_and(|cover| {
            resource.is_some_and(|resource| {
                xhtml_references_resource(&item.media_type, resource, &item.href, cover)
            })
        });
        let page_side = page_side(&spine_ref.properties, progression);
        let should_classify = declared_fixed || cover_wrapper;
        let (fixed_class, viewport) = if should_classify {
            classify_fixed(&item.media_type, resource.map(Vec::as_slice))
        } else {
            (FixedLayoutClass::Unsupported, None)
        };
        let fixed =
            declared_fixed || (cover_wrapper && fixed_class == FixedLayoutClass::StableFacsimile);
        if cover_wrapper && fixed {
            cover_spine_href = Some(item.href.clone());
        }
        if fixed
            && fixed_class == FixedLayoutClass::StableFacsimile
            && let Some(resource) = resource
            && let Some(description) = facsimile_description(&item.media_type, resource)
        {
            publication.diagnostics.push(Diagnostic {
                severity: Severity::Info,
                code: "fixed-page-description".into(),
                message: description,
                resource: Some(item.href.clone()),
                location: None,
            });
        }

        let mut html_bundle = None;
        let blocks = if item.media_type == "application/xhtml+xml" || item.media_type == "text/html"
        {
            if let Some(source) = resource.and_then(|data| std::str::from_utf8(data).ok()) {
                let resolver = PackageResolver {
                    files: &files,
                    base_dir: parent(&item.href),
                };
                let (imported, bundle) =
                    import_html(source, &item.href, HtmlProfile::Epub, &resolver);
                publication.diagnostics.extend(imported.diagnostics);
                html_bundle = Some(bundle);
                let mut blocks = imported
                    .reading_order
                    .into_iter()
                    .next()
                    .map_or_else(Vec::new, |content| content.blocks);
                rewrite_asset_refs(&mut blocks, &parent(&item.href));
                blocks
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        publication.reading_order.push(ContentItem {
            id: item.id.clone(),
            title: None,
            href: item.href.clone(),
            media_type: item.media_type.clone(),
            layout: if fixed {
                LayoutIntent::Fixed
            } else {
                LayoutIntent::Reflowable
            },
            page_start: None,
            fixed_class: fixed.then_some(fixed_class),
            viewport,
            page_side,
            generated: None,
            blocks,
        });
        epub_items.push(EpubItem {
            idref: spine_ref.idref,
            href: item.href.clone(),
            properties: spine_ref.properties,
            fixed_class: fixed.then_some(fixed_class),
            viewport,
            html: html_bundle,
        });
    }

    publication.navigation = parse_navigation(
        &files,
        &manifest,
        toc_id.as_deref(),
        version.starts_with('2'),
    );
    if publication.navigation.is_empty() {
        publication.navigation = publication
            .reading_order
            .iter()
            .flat_map(|item| {
                item.blocks.iter().filter_map(move |block| match block {
                    pj_document::Block::Heading { id, content, .. } => Some(NavigationEntry {
                        id: id.clone(),
                        title: semantic_text(content),
                        href: format!("{}#{id}", item.href),
                        children: Vec::new(),
                    }),
                    _ => None,
                })
            })
            .collect();
    }
    infer_spine_starts(
        &mut publication,
        cover_spine_href.as_deref().or(cover_href.as_deref()),
    );

    Ok(EpubPublication {
        publication,
        package_path,
        version,
        cover_href,
        items: epub_items,
    })
}

/// Convert EPUB reading-order boundaries into explicit publication intent.
/// A spine orders resources; it does not, by itself, prove that print output
/// should start a new page at every resource boundary.
fn infer_spine_starts(publication: &mut Publication, cover_href: Option<&str>) {
    let mut navigation_targets = HashSet::new();
    collect_navigation_targets(&publication.navigation, &mut navigation_targets);
    let mut pagination_boundaries = 0usize;
    let mut ambiguous_boundaries = 0usize;

    for index in 1..publication.reading_order.len() {
        let previous_is_cover =
            cover_href.is_some_and(|cover| publication.reading_order[index - 1].href == cover);
        let item = &mut publication.reading_order[index];
        item.page_start = match item.page_side {
            Some(PageSide::Recto) => Some(PageStart::Recto),
            Some(PageSide::Verso) => Some(PageStart::Verso),
            None if item.layout == LayoutIntent::Fixed || previous_is_cover => {
                Some(PageStart::Next)
            }
            None if navigation_targets.contains(&item.href)
                || matches!(item.blocks.first(), Some(Block::Heading { .. })) =>
            {
                Some(PageStart::Next)
            }
            None if pagination_only_item(item) => {
                pagination_boundaries += 1;
                Some(PageStart::Continue)
            }
            None => {
                ambiguous_boundaries += 1;
                Some(PageStart::Continue)
            }
        };
    }

    if pagination_boundaries > 0 {
        publication.diagnostics.push(Diagnostic {
            severity: Severity::Info,
            code: "epub-pagination-spine-reflowed".into(),
            message: format!(
                "reflowing {pagination_boundaries} reading-order boundaries identified as source-page artifacts"
            ),
            resource: None,
            location: None,
        });
    }
    if ambiguous_boundaries > 0 {
        publication.diagnostics.push(Diagnostic {
            severity: Severity::Info,
            code: "epub-ambiguous-spine-reflowed".into(),
            message: format!(
                "reflowing {ambiguous_boundaries} reading-order boundaries without reliable page-break evidence"
            ),
            resource: None,
            location: None,
        });
    }
}

fn collect_navigation_targets(entries: &[NavigationEntry], targets: &mut HashSet<String>) {
    for entry in entries {
        targets.insert(
            entry
                .href
                .split('#')
                .next()
                .unwrap_or(&entry.href)
                .to_string(),
        );
        collect_navigation_targets(&entry.children, targets);
    }
}

fn pagination_only_item(item: &ContentItem) -> bool {
    let stem = Path::new(&item.href)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let numbered_filename = stem
        .strip_prefix("page_")
        .or_else(|| stem.strip_prefix("page-"))
        .or_else(|| stem.strip_prefix("page"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        });
    numbered_filename
        && !item
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Heading { .. }))
}

fn extract(bytes: &[u8], limits: ImportLimits) -> Result<ExtractedPackage, EpubError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > limits.max_entries {
        return Err(EpubError::Limit(format!(
            "{} entries exceeds limit {}",
            archive.len(),
            limits.max_entries
        )));
    }
    let mut files = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    let mut diagnostics = Vec::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        if file.is_dir() {
            continue;
        }
        if file.size() > limits.max_file_size {
            return Err(EpubError::Limit(format!(
                "{} exceeds per-file limit",
                file.name()
            )));
        }
        total = total
            .checked_add(file.size())
            .ok_or_else(|| EpubError::Limit("uncompressed size overflow".into()))?;
        if total > limits.max_total_size {
            return Err(EpubError::Limit(
                "total uncompressed size exceeds limit".into(),
            ));
        }
        let name = normalize_path(file.name())?;
        if !seen.insert(name.clone()) {
            return Err(EpubError::Invalid(format!("duplicate ZIP entry: {name}")));
        }
        let mut data = Vec::with_capacity(usize::try_from(file.size()).unwrap_or(0));
        file.take(limits.max_file_size + 1).read_to_end(&mut data)?;
        if u64::try_from(data.len()).unwrap_or(u64::MAX) > limits.max_file_size {
            return Err(EpubError::Limit(format!(
                "{name} expanded beyond its limit"
            )));
        }
        files.insert(name, data);
    }
    match files.get("mimetype") {
        Some(value) if value == b"application/epub+zip" => {}
        _ => diagnostics.push(Diagnostic::warning(
            "epub-mimetype",
            "mimetype entry is missing or invalid",
        )),
    }
    Ok((files, diagnostics))
}

fn normalize_path(path: &str) -> Result<String, EpubError> {
    if path.contains('\0') || path.contains('\\') || Path::new(path).is_absolute() {
        return Err(EpubError::Invalid(format!("unsafe package path: {path}")));
    }
    let mut normalized = PathBuf::new();
    for component in Path::new(path.split(['?', '#']).next().unwrap_or(path)).components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(EpubError::Invalid(format!("path escapes package: {path}")));
                }
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(EpubError::Invalid(format!("unsafe package path: {path}")));
            }
        }
    }
    normalized
        .to_str()
        .map(|value| value.replace('\\', "/"))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| EpubError::Invalid(format!("empty package path: {path}")))
}

fn resolve_path(base_dir: &str, href: &str) -> Result<String, EpubError> {
    let joined = if base_dir.is_empty() {
        href.to_string()
    } else {
        format!("{base_dir}/{href}")
    };
    normalize_path(&joined)
}

fn parent(path: &str) -> String {
    Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default()
        .replace('\\', "/")
}

fn text_file<'a>(files: &'a BTreeMap<String, Vec<u8>>, path: &str) -> Result<&'a str, EpubError> {
    let bytes = files
        .get(path)
        .ok_or_else(|| EpubError::Invalid(format!("missing resource: {path}")))?;
    std::str::from_utf8(bytes)
        .map_err(|_| EpubError::Invalid(format!("resource is not UTF-8: {path}")))
}

fn parse_manifest(root: Node<'_, '_>, package_dir: &str) -> Result<Vec<ManifestItem>, EpubError> {
    root.descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
        .map(|node| {
            let id = attr(&node, "id")?;
            let href = resolve_path(package_dir, attr(&node, "href")?)?;
            let media_type = attr(&node, "media-type")?.to_string();
            Ok(ManifestItem {
                id: id.to_string(),
                href,
                media_type,
                properties: tokens(node.attribute("properties")),
                fallback: node.attribute("fallback").map(str::to_string),
            })
        })
        .collect()
}

fn parse_spine(root: Node<'_, '_>) -> (Vec<SpineRef>, ProgressionDirection, Option<String>) {
    let spine = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "spine");
    let progression = match spine.and_then(|node| node.attribute("page-progression-direction")) {
        Some("rtl") => ProgressionDirection::Rtl,
        Some("ltr") => ProgressionDirection::Ltr,
        _ => ProgressionDirection::Default,
    };
    let toc = spine
        .and_then(|node| node.attribute("toc"))
        .map(str::to_string);
    let refs = spine
        .into_iter()
        .flat_map(|node| node.children())
        .filter(|node| node.is_element() && node.tag_name().name() == "itemref")
        .filter_map(|node| {
            node.attribute("idref").map(|idref| SpineRef {
                idref: idref.to_string(),
                properties: tokens(node.attribute("properties")),
            })
        })
        .collect();
    (refs, progression, toc)
}

fn resolve_manifest_item<'a>(
    id: &str,
    manifest: &'a HashMap<String, ManifestItem>,
) -> Option<&'a ManifestItem> {
    let mut current = manifest.get(id)?;
    let mut visited = HashSet::new();
    while !is_content_media(&current.media_type) {
        if !visited.insert(current.id.clone()) {
            return None;
        }
        current = manifest.get(current.fallback.as_deref()?)?;
    }
    Some(current)
}

fn is_content_media(media_type: &str) -> bool {
    matches!(
        media_type,
        "application/xhtml+xml"
            | "text/html"
            | "image/svg+xml"
            | "image/jpeg"
            | "image/png"
            | "image/gif"
    )
}

fn parse_metadata(root: Node<'_, '_>, identifier: Option<String>) -> Metadata {
    let metadata = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "metadata");
    let find = |name: &str| {
        metadata
            .and_then(|meta| {
                meta.descendants()
                    .find(|node| node.is_element() && node.tag_name().name() == name)
            })
            .and_then(|node| node.text())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let creators = metadata
        .into_iter()
        .flat_map(|meta| meta.descendants())
        .filter(|node| node.is_element() && node.tag_name().name() == "creator")
        .filter_map(|node| node.text().map(str::trim).map(str::to_string))
        .filter(|value| !value.is_empty())
        .collect();
    Metadata {
        identifier,
        title: find("title"),
        language: find("language"),
        creators,
        publisher: find("publisher"),
        description: find("description"),
    }
}

fn unique_identifier(root: Node<'_, '_>) -> Option<String> {
    let requested = root.attribute("unique-identifier");
    root.descendants()
        .find(|node| {
            node.is_element()
                && node.tag_name().name() == "identifier"
                && requested.is_none_or(|id| node.attribute("id") == Some(id))
        })
        .and_then(|node| node.text())
        .map(|value| value.split_whitespace().collect::<String>())
}

fn package_property(root: Node<'_, '_>, property: &str) -> Option<String> {
    root.descendants()
        .find(|node| {
            node.is_element()
                && node.tag_name().name() == "meta"
                && node.attribute("property") == Some(property)
        })
        .and_then(|node| node.text())
        .map(str::trim)
        .map(str::to_string)
}

fn layout_for(global_fixed: bool, properties: &[String]) -> bool {
    if properties
        .iter()
        .any(|value| value == "rendition:layout-reflowable")
    {
        false
    } else {
        global_fixed
            || properties
                .iter()
                .any(|value| value == "rendition:layout-pre-paginated")
    }
}

fn page_side(properties: &[String], progression: ProgressionDirection) -> Option<PageSide> {
    if properties.iter().any(|value| value == "page-spread-left") {
        Some(progression.side_for_left())
    } else if properties.iter().any(|value| value == "page-spread-right") {
        Some(progression.side_for_right())
    } else {
        None
    }
}

fn cover_href(
    root: Node<'_, '_>,
    manifest: &[ManifestItem],
    by_id: &HashMap<String, ManifestItem>,
) -> Option<String> {
    manifest
        .iter()
        .find(|item| item.properties.iter().any(|value| value == "cover-image"))
        .map(|item| item.href.clone())
        .or_else(|| {
            let id = root
                .descendants()
                .find(|node| {
                    node.is_element()
                        && node.tag_name().name() == "meta"
                        && node.attribute("name") == Some("cover")
                })?
                .attribute("content")?;
            by_id.get(id).map(|item| item.href.clone())
        })
}

fn xhtml_references_resource(
    media_type: &str,
    resource: &[u8],
    document_href: &str,
    target_href: &str,
) -> bool {
    if !matches!(media_type, "application/xhtml+xml" | "text/html") {
        return false;
    }
    let Ok(source) = std::str::from_utf8(resource) else {
        return false;
    };
    xhtml_image_references(source, document_href)
        .is_ok_and(|references| references.iter().any(|reference| reference == target_href))
}

fn classify_fixed(
    media_type: &str,
    resource: Option<&[u8]>,
) -> (FixedLayoutClass, Option<Viewport>) {
    let Some(resource) = resource else {
        return (FixedLayoutClass::Unsupported, None);
    };
    if media_type.starts_with("image/") && media_type != "image/svg+xml" {
        return imagesize::blob_size(resource).map_or(
            (FixedLayoutClass::Unsupported, None),
            |size| {
                (
                    FixedLayoutClass::StableFacsimile,
                    Some(Viewport {
                        width: size.width as f32,
                        height: size.height as f32,
                    }),
                )
            },
        );
    }
    let Ok(text) = std::str::from_utf8(resource) else {
        return (FixedLayoutClass::Unsupported, None);
    };
    if media_type == "image/svg+xml" {
        let viewport = svg_viewport(text);
        let unsafe_svg = contains_any(
            text,
            &[
                "<script",
                "<foreignObject",
                "href=\"http://",
                "href=\"https://",
                "href='http://",
                "href='https://",
                "url(http://",
                "url(https://",
                "@font-face",
                "<image",
                "<use",
            ],
        );
        return (
            if viewport.is_none() {
                FixedLayoutClass::Unsupported
            } else if unsafe_svg {
                FixedLayoutClass::ExperimentalComplex
            } else {
                FixedLayoutClass::StableFacsimile
            },
            viewport,
        );
    }
    if media_type == "application/xhtml+xml" || media_type == "text/html" {
        let viewport = xhtml_viewport(text);
        if viewport.is_none() {
            return (FixedLayoutClass::Unsupported, None);
        }
        let lower = text.to_ascii_lowercase();
        if contains_any(
            &lower,
            &[
                "src=\"http://",
                "src=\"https://",
                "src='http://",
                "src='https://",
                "href=\"http://",
                "href=\"https://",
                "href='http://",
                "href='https://",
            ],
        ) {
            return (FixedLayoutClass::Unsupported, viewport);
        }
        let disallowed = contains_any(
            &lower,
            &[
                "<script",
                "<video",
                "<audio",
                "<form",
                "<iframe",
                "<canvas",
                "position:absolute",
                "position: absolute",
                "transform:",
            ],
        );
        let images = lower.matches("<img").count();
        let svgs = lower.matches("<svg").count();
        let document = scraper::Html::parse_document(text);
        let body = scraper::Selector::parse("body").expect("static selector");
        let visible_text = document.select(&body).next().is_some_and(|body| {
            body.descendants().any(|node| {
                let Some(value) = node.value().as_text() else {
                    return false;
                };
                !value.trim().is_empty()
                    && !node.ancestors().any(|ancestor| {
                        scraper::ElementRef::wrap(ancestor)
                            .is_some_and(|element| element.value().name() == "svg")
                    })
            })
        });
        let stable = !disallowed && !visible_text && images + svgs == 1;
        return (
            if stable {
                FixedLayoutClass::StableFacsimile
            } else {
                FixedLayoutClass::ExperimentalComplex
            },
            viewport,
        );
    }
    if media_type.starts_with("image/") {
        (FixedLayoutClass::StableFacsimile, None)
    } else {
        (FixedLayoutClass::Unsupported, None)
    }
}

fn facsimile_description(media_type: &str, resource: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(resource).ok()?;
    if media_type == "image/svg+xml" {
        let document = Document::parse(text).ok()?;
        let parts: Vec<_> = document
            .descendants()
            .filter(|node| node.is_element() && matches!(node.tag_name().name(), "title" | "desc"))
            .filter_map(|node| node.text())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
        return (!parts.is_empty()).then(|| parts.join(" — "));
    }
    if matches!(media_type, "application/xhtml+xml" | "text/html") {
        let document = scraper::Html::parse_document(text);
        let selector = scraper::Selector::parse("img[alt], svg title, svg desc").ok()?;
        let parts: Vec<_> = document
            .select(&selector)
            .filter_map(|node| {
                node.value().attr("alt").map(str::to_string).or_else(|| {
                    let value = node.text().collect::<String>();
                    (!value.trim().is_empty()).then(|| value.trim().to_string())
                })
            })
            .collect();
        return (!parts.is_empty()).then(|| parts.join(" — "));
    }
    None
}

fn xhtml_viewport(text: &str) -> Option<Viewport> {
    let document = scraper::Html::parse_document(text);
    let selector = scraper::Selector::parse("meta[name=viewport]").ok()?;
    document
        .select(&selector)
        .next()
        .and_then(|node| node.value().attr("content"))
        .and_then(|content| {
            let width = VIEWPORT_WIDTH
                .captures(content)?
                .get(1)?
                .as_str()
                .parse()
                .ok()?;
            let height = VIEWPORT_HEIGHT
                .captures(content)?
                .get(1)?
                .as_str()
                .parse()
                .ok()?;
            positive_viewport(width, height)
        })
        // EPUB permits an embedded SVG viewport to establish the dimensions
        // of a single-image wrapper even when no HTML meta viewport is given.
        .or_else(|| svg_viewport(text))
}

fn svg_viewport(text: &str) -> Option<Viewport> {
    let captures = VIEWBOX.captures(text)?;
    let width = captures.get(1)?.as_str().parse().ok()?;
    let height = captures.get(2)?.as_str().parse().ok()?;
    positive_viewport(width, height)
}

fn positive_viewport(width: f32, height: f32) -> Option<Viewport> {
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then_some(Viewport { width, height })
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn parse_navigation(
    files: &BTreeMap<String, Vec<u8>>,
    manifest: &[ManifestItem],
    toc_id: Option<&str>,
    epub2: bool,
) -> Vec<NavigationEntry> {
    let item = if epub2 {
        toc_id.and_then(|id| manifest.iter().find(|item| item.id == id))
    } else {
        manifest
            .iter()
            .find(|item| item.properties.iter().any(|value| value == "nav"))
    };
    let Some(item) = item else { return Vec::new() };
    let Some(text) = files
        .get(&item.href)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
    else {
        return Vec::new();
    };
    if epub2 {
        parse_ncx(text, &item.href)
    } else {
        parse_nav_xhtml(text, &item.href)
    }
}

fn parse_nav_xhtml(text: &str, nav_href: &str) -> Vec<NavigationEntry> {
    let document = scraper::Html::parse_document(text);
    let selector = scraper::Selector::parse("nav a[href]").expect("static selector");
    document
        .select(&selector)
        .enumerate()
        .map(|(index, anchor)| NavigationEntry {
            id: format!("nav-{index}"),
            title: anchor.text().collect::<String>().trim().to_string(),
            href: resolve_path(
                &parent(nav_href),
                anchor.value().attr("href").unwrap_or_default(),
            )
            .unwrap_or_else(|_| anchor.value().attr("href").unwrap_or_default().to_string()),
            children: Vec::new(),
        })
        .collect()
}

fn parse_ncx(text: &str, ncx_href: &str) -> Vec<NavigationEntry> {
    let Ok(document) = Document::parse(text) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| {
            node.is_element()
                && node.tag_name().name() == "navPoint"
                && node
                    .ancestors()
                    .filter(|parent| parent.tag_name().name() == "navPoint")
                    .count()
                    == 0
        })
        .map(|node| ncx_entry(node, &parent(ncx_href)))
        .collect()
}

fn ncx_entry(node: Node<'_, '_>, base_dir: &str) -> NavigationEntry {
    let title = node
        .descendants()
        .find(|child| child.is_element() && child.tag_name().name() == "text")
        .and_then(|child| child.text())
        .unwrap_or_default()
        .to_string();
    let source = node
        .descendants()
        .find(|child| child.is_element() && child.tag_name().name() == "content")
        .and_then(|child| child.attribute("src"))
        .unwrap_or_default()
        .to_string();
    let href = resolve_path(base_dir, &source).unwrap_or(source);
    let children = node
        .children()
        .filter(|child| child.is_element() && child.tag_name().name() == "navPoint")
        .map(|child| ncx_entry(child, base_dir))
        .collect();
    NavigationEntry {
        id: node.attribute("id").unwrap_or_default().to_string(),
        title,
        href,
        children,
    }
}

fn apply_encryption(
    files: &mut BTreeMap<String, Vec<u8>>,
    identifier: Option<&str>,
) -> Result<(), EpubError> {
    let Some(xml) = files
        .get("META-INF/encryption.xml")
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::to_string)
    else {
        return Ok(());
    };
    let document = Document::parse(&xml)?;
    for encrypted in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "EncryptedData")
    {
        let algorithm = encrypted
            .descendants()
            .find(|node| node.is_element() && node.tag_name().name() == "EncryptionMethod")
            .and_then(|node| node.attribute("Algorithm"))
            .unwrap_or_default();
        let uri = encrypted
            .descendants()
            .find(|node| node.is_element() && node.tag_name().name() == "CipherReference")
            .and_then(|node| node.attribute("URI"))
            .ok_or_else(|| EpubError::Invalid("encrypted resource has no URI".into()))?;
        let path = normalize_path(uri)?;
        let resource = files
            .get_mut(&path)
            .ok_or_else(|| EpubError::Invalid(format!("encrypted resource is missing: {path}")))?;
        match algorithm {
            "http://www.idpf.org/2008/embedding" => {
                let identifier = identifier.ok_or_else(|| {
                    EpubError::Invalid("IDPF font obfuscation has no unique identifier".into())
                })?;
                let key = Sha1::digest(identifier.as_bytes());
                xor_prefix(resource, key.as_slice(), 1040);
            }
            "http://ns.adobe.com/pdf/enc#RC" => {
                let identifier = identifier.ok_or_else(|| {
                    EpubError::Invalid("Adobe font obfuscation has no unique identifier".into())
                })?;
                let key = adobe_key(identifier).ok_or_else(|| {
                    EpubError::Invalid("Adobe font obfuscation identifier is not a UUID".into())
                })?;
                xor_prefix(resource, &key, 1024);
            }
            other => return Err(EpubError::Encryption(other.to_string())),
        }
    }
    Ok(())
}

fn xor_prefix(bytes: &mut [u8], key: &[u8], limit: usize) {
    for (index, byte) in bytes.iter_mut().take(limit).enumerate() {
        *byte ^= key[index % key.len()];
    }
}

fn adobe_key(identifier: &str) -> Option<Vec<u8>> {
    let value = identifier
        .trim()
        .strip_prefix("urn:uuid:")
        .unwrap_or(identifier)
        .replace('-', "");
    if value.len() != 32 {
        return None;
    }
    (0..16)
        .map(|index| u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok())
        .collect()
}

fn attr<'a>(node: &Node<'a, 'a>, name: &str) -> Result<&'a str, EpubError> {
    node.attribute(name)
        .ok_or_else(|| EpubError::Invalid(format!("{} is missing {name}", node.tag_name().name())))
}

fn tokens(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(str::to_string)
        .collect()
}

fn semantic_text(content: &[pj_document::Inline]) -> String {
    content
        .iter()
        .map(|inline| match inline {
            pj_document::Inline::Text(value)
            | pj_document::Inline::Code(value)
            | pj_document::Inline::Math(value) => value.clone(),
            pj_document::Inline::Emphasis(value) | pj_document::Inline::Strong(value) => {
                semantic_text(value)
            }
            pj_document::Inline::Link { content, .. } => semantic_text(content),
            pj_document::Inline::Image { alt, .. } => alt.clone(),
        })
        .collect()
}

fn rewrite_asset_refs(blocks: &mut [pj_document::Block], base_dir: &str) {
    for block in blocks {
        match block {
            pj_document::Block::Heading { content, .. }
            | pj_document::Block::Paragraph { content } => {
                rewrite_inline_asset_refs(content, base_dir);
            }
            pj_document::Block::Quote { blocks } => rewrite_asset_refs(blocks, base_dir),
            pj_document::Block::List { items, .. } => {
                for item in items {
                    rewrite_asset_refs(item, base_dir);
                }
            }
            pj_document::Block::Table { header, rows } => {
                for cell in header.iter_mut().chain(rows.iter_mut().flatten()) {
                    rewrite_inline_asset_refs(cell, base_dir);
                }
            }
            pj_document::Block::Code { .. } | pj_document::Block::ThematicBreak => {}
        }
    }
}

fn rewrite_inline_asset_refs(inlines: &mut [pj_document::Inline], base_dir: &str) {
    for inline in inlines {
        match inline {
            pj_document::Inline::Image { src, .. } => {
                if let Ok(resolved) = resolve_path(base_dir, src) {
                    *src = resolved;
                }
            }
            pj_document::Inline::Emphasis(content)
            | pj_document::Inline::Strong(content)
            | pj_document::Inline::Link { content, .. } => {
                rewrite_inline_asset_refs(content, base_dir);
            }
            pj_document::Inline::Text(_)
            | pj_document::Inline::Code(_)
            | pj_document::Inline::Math(_) => {}
        }
    }
}

struct PackageResolver<'a> {
    files: &'a BTreeMap<String, Vec<u8>>,
    base_dir: String,
}

impl AssetResolver for PackageResolver<'_> {
    fn fetch(&self, src: &str) -> Option<Vec<u8>> {
        let path = src.split(['?', '#']).next().unwrap_or(src);
        let resolved = resolve_path(&self.base_dir, path).ok()?;
        self.files.get(&resolved).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write as _};
    use zip::write::SimpleFileOptions;

    const CONTAINER: &[u8] = br#"<?xml version="1.0"?>
      <container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
        <rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles>
      </container>"#;

    fn epub(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut output);
        writer
            .start_file(
                "mimetype",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"application/epub+zip").unwrap();
        for (name, bytes) in entries {
            writer
                .start_file(
                    *name,
                    SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        output.into_inner()
    }

    #[test]
    fn rejects_paths_that_escape_the_package() {
        assert!(normalize_path("../../etc/passwd").is_err());
        assert!(normalize_path("/absolute").is_err());
        assert_eq!(normalize_path("OPS/a/../b.xhtml").unwrap(), "OPS/b.xhtml");
    }

    #[test]
    fn classifies_simple_comic_page() {
        let xhtml = br#"<html><head><meta name="viewport" content="width=1200,height=1600"/></head><body><img src="page.jpg" alt="page"/></body></html>"#;
        let (class, viewport) = classify_fixed("application/xhtml+xml", Some(xhtml));
        assert_eq!(class, FixedLayoutClass::StableFacsimile);
        assert!((viewport.unwrap().aspect_ratio() - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn layered_page_is_experimental() {
        let xhtml = br#"<html><head><meta name="viewport" content="width=1200,height=1600"/></head><body><img src="page.jpg"/><p style="position:absolute">text</p></body></html>"#;
        assert_eq!(
            classify_fixed("application/xhtml+xml", Some(xhtml)).0,
            FixedLayoutClass::ExperimentalComplex
        );
    }

    #[test]
    fn fixed_page_with_live_text_or_external_artwork_is_not_stable() {
        let live_text = br#"<html><head><meta name="viewport" content="width=1200,height=1600"/></head><body><img src="page.jpg"/><p>overlay</p></body></html>"#;
        assert_eq!(
            classify_fixed("application/xhtml+xml", Some(live_text)).0,
            FixedLayoutClass::ExperimentalComplex
        );
        let external = br#"<html><head><meta name="viewport" content="width=1200,height=1600"/></head><body><img src="https://example.test/page.jpg"/></body></html>"#;
        assert_eq!(
            classify_fixed("application/xhtml+xml", Some(external)).0,
            FixedLayoutClass::Unsupported
        );
    }

    #[test]
    fn missing_viewport_is_unsupported() {
        assert_eq!(
            classify_fixed(
                "application/xhtml+xml",
                Some(b"<html><body><img src='p.jpg'></body></html>")
            )
            .0,
            FixedLayoutClass::Unsupported
        );
    }

    #[test]
    fn deobfuscation_is_symmetric() {
        let mut bytes = vec![42; 1100];
        let original = bytes.clone();
        xor_prefix(&mut bytes, b"key", 1040);
        xor_prefix(&mut bytes, b"key", 1040);
        assert_eq!(bytes, original);
    }

    #[test]
    fn imports_epub3_mixed_spine_navigation_and_rtl_spread() {
        let opf = br#"<?xml version="1.0"?>
          <package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
            <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
              <dc:identifier id="uid">urn:uuid:12345678-1234-1234-1234-123456789abc</dc:identifier>
              <dc:title>Mixed Book</dc:title><dc:creator>Author</dc:creator>
            </metadata>
            <manifest>
              <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
              <item id="chapter" href="text/chapter.xhtml" media-type="application/xhtml+xml"/>
              <item id="comic" href="pages/comic.svg" media-type="image/svg+xml"/>
              <item id="figure" href="images/figure.png" media-type="image/png"/>
            </manifest>
            <spine page-progression-direction="rtl">
              <itemref idref="chapter"/>
              <itemref idref="comic" properties="rendition:layout-pre-paginated page-spread-left"/>
            </spine>
          </package>"#;
        let chapter = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1 id="one">One</h1><p>Text <img src="../images/figure.png" alt="figure"/></p></body></html>"#;
        let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><nav><ol><li><a href="text/chapter.xhtml#one">One</a></li></ol></nav></body></html>"#;
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 1600"><title>Page</title><rect width="1200" height="1600"/></svg>"#;
        let bytes = epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("EPUB/package.opf", opf),
            ("EPUB/nav.xhtml", nav),
            ("EPUB/text/chapter.xhtml", chapter),
            ("EPUB/pages/comic.svg", svg),
            ("EPUB/images/figure.png", b"png"),
        ]);
        let imported = import_epub(
            &bytes,
            SourceRef::Embedded {
                name: "fixture".into(),
            },
        )
        .unwrap();
        assert_eq!(
            imported.publication.metadata.title.as_deref(),
            Some("Mixed Book")
        );
        assert!(imported.publication.is_mixed_layout());
        assert_eq!(imported.publication.navigation[0].title, "One");
        assert_eq!(
            imported.publication.reading_order[1].page_side,
            Some(PageSide::Recto)
        );
        assert_eq!(
            imported.publication.reading_order[1].page_start,
            Some(PageStart::Recto)
        );
        assert_eq!(
            imported.publication.reading_order[1].fixed_class,
            Some(FixedLayoutClass::StableFacsimile)
        );
        let image = match &imported.publication.reading_order[0].blocks[1] {
            pj_document::Block::Paragraph { content } => content
                .iter()
                .find_map(|inline| match inline {
                    pj_document::Inline::Image { src, .. } => Some(src),
                    _ => None,
                })
                .unwrap(),
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(image, "EPUB/images/figure.png");
    }

    #[test]
    fn recognizes_reflowable_svg_cover_wrapper_as_stable_facsimile() {
        let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
          <metadata><meta name="cover" content="cover-image"/></metadata>
          <manifest>
            <item id="cover-image" href="images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
            <item id="cover-page" href="cover.xhtml" media-type="application/xhtml+xml" properties="svg"/>
            <item id="chapter" href="chapter.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine><itemref idref="cover-page"/><itemref idref="chapter"/></spine>
        </package>"#;
        let cover = br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 500 763"><image width="500" height="763" xlink:href="images/cover.jpg"/></svg></body></html>"#;
        let bytes = epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("EPUB/package.opf", opf),
            ("EPUB/cover.xhtml", cover),
            (
                "EPUB/chapter.xhtml",
                b"<html><body><h1>Chapter</h1></body></html>",
            ),
            ("EPUB/images/cover.jpg", b"jpeg"),
        ]);
        let imported = import_epub(
            &bytes,
            SourceRef::Embedded {
                name: "cover-wrapper".into(),
            },
        )
        .unwrap();
        let cover = &imported.publication.reading_order[0];
        assert_eq!(cover.layout, LayoutIntent::Fixed);
        assert_eq!(cover.fixed_class, Some(FixedLayoutClass::StableFacsimile));
        assert_eq!(
            cover.viewport,
            Some(Viewport {
                width: 500.0,
                height: 763.0
            })
        );
        assert_eq!(
            imported.publication.reading_order[1].page_start,
            Some(PageStart::Next)
        );
    }

    #[test]
    fn reflows_page_shard_spine_without_inventing_page_breaks() {
        let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="one" href="page_1.html" media-type="application/xhtml+xml"/><item id="two" href="page_2.html" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="one"/><itemref idref="two"/></spine></package>"#;
        let bytes = epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("EPUB/package.opf", opf),
            (
                "EPUB/page_1.html",
                b"<html><body><p>First scan page.</p></body></html>",
            ),
            (
                "EPUB/page_2.html",
                b"<html><body><p>Second scan page.</p></body></html>",
            ),
        ]);
        let imported = import_epub(
            &bytes,
            SourceRef::Embedded {
                name: "page-shards".into(),
            },
        )
        .unwrap();
        assert_eq!(
            imported.publication.reading_order[1].page_start,
            Some(PageStart::Continue)
        );
        assert!(
            imported
                .publication
                .diagnostics
                .iter()
                .any(|diagnostic| { diagnostic.code == "epub-pagination-spine-reflowed" })
        );
    }

    #[test]
    fn rejects_unknown_encryption_as_drm() {
        let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata/><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#;
        let encryption = br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="urn:example:drm"/><enc:CipherData><enc:CipherReference URI="EPUB/c.xhtml"/></enc:CipherData></enc:EncryptedData></encryption>"#;
        let bytes = epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("META-INF/encryption.xml", encryption),
            ("EPUB/package.opf", opf),
            ("EPUB/c.xhtml", b"<html/>"),
        ]);
        assert!(matches!(
            import_epub(&bytes, SourceRef::Embedded { name: "drm".into() }),
            Err(EpubError::Encryption(_))
        ));
    }

    #[test]
    fn imports_epub2_ncx_fallback() {
        let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>EPUB Two</dc:title></metadata><manifest><item id="c" href="text/c.xhtml" media-type="application/xhtml+xml"/><item id="toc" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest><spine toc="toc"><itemref idref="c"/></spine></package>"#;
        let ncx = br#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap><navPoint id="n1"><navLabel><text>Chapter</text></navLabel><content src="text/c.xhtml#chapter"/></navPoint></navMap></ncx>"#;
        let bytes = epub(&[
            ("META-INF/container.xml", CONTAINER),
            ("EPUB/package.opf", opf),
            ("EPUB/toc.ncx", ncx),
            (
                "EPUB/text/c.xhtml",
                b"<html><body><h1 id='chapter'>Chapter</h1></body></html>",
            ),
        ]);
        let imported = import_epub(
            &bytes,
            SourceRef::Embedded {
                name: "epub2".into(),
            },
        )
        .unwrap();
        assert_eq!(imported.version, "2.0");
        assert_eq!(imported.publication.navigation[0].title, "Chapter");
        assert_eq!(
            imported.publication.navigation[0].href,
            "EPUB/text/c.xhtml#chapter"
        );
    }
}
