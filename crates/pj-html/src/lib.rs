//! Reusable HTML/XHTML importing and publisher-layout boundary.

use ego_tree::NodeId;
use html5ever::{QualName, local_name, ns};
use pj_document::{
    AssetResolver, AssetStore, Block, ContentItem, Diagnostic, Inline, LayoutIntent, Metadata,
    NavigationEntry, Publication, SourceRef,
};
use quick_xml::{
    Reader, Writer,
    events::{BytesStart, Event},
};
use scraper::{ElementRef, Html, Selector, node::Node};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Import behavior for known source dialects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HtmlProfile {
    #[default]
    Generic,
    Latexml,
    Epub,
}

/// HTML plus the resources needed to render it without network access.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlBundle {
    pub html: String,
    pub base: String,
    pub profile: HtmlProfile,
    #[serde(default)]
    pub stylesheets: Vec<String>,
}

/// Options whose values are controlled by Print Junk rather than source `@page` rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HtmlLayoutOptions {
    pub width_mm: f32,
    pub height_mm: f32,
    pub margin_top_mm: f32,
    pub margin_right_mm: f32,
    pub margin_bottom_mm: f32,
    pub margin_left_mm: f32,
    pub experimental_fixed_layout: bool,
}

/// Publisher-layout result shared by any future HTML engine implementation.
#[derive(Debug, Clone)]
pub struct RenderedHtml {
    pub pdf: Vec<u8>,
    pub outline: Vec<NavigationEntry>,
    pub chapter_anchors: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum HtmlError {
    #[error("HTML layout failed: {0}")]
    Layout(String),
    #[error("invalid XHTML: {0}")]
    Xhtml(String),
}

/// A package-relative XHTML body prepared without passing XML syntax through
/// an HTML parser. EPUB content documents use HTML's XML syntax, where an
/// empty `<a/>` is closed immediately rather than wrapping following content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XhtmlFragment {
    pub body: String,
    pub namespace_attributes: Vec<(String, String)>,
}

/// Maximum raster box supplied by a paged layout consumer. Dimensions are CSS
/// pixels because EPUB author styles and intrinsic image dimensions use that
/// coordinate system. Images are only reduced, never enlarged or distorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XhtmlImageFit {
    pub max_width_px: u32,
    pub max_height_px: u32,
}

/// CSS used by publisher-layout consumers for EPUB constructs that are valid
/// in browsers but need a conservative fallback in the pinned layout engine.
///
/// Do not apply CSS dimensions to the image itself here. Fulgur 0.6 can drop a
/// replaced image when its intrinsic dimensions are overridden with `em`/
/// `auto` constraints. The XHTML preparation pass supplies a bounded 100 px
/// raster box, while these rules make the adjacent paragraph occupy that box.
pub const PUBLISHER_COMPATIBILITY_CSS: &str = r"
.pj-drop-cap-fallback {
  display: block !important;
  width: 100px !important;
  height: 100px !important;
  margin: 8px 0 -100px 0 !important;
  padding: 0 !important;
  text-align: left !important;
}
.pj-drop-cap-fallback + .pj-drop-cap-text {
  display: block !important;
  box-sizing: border-box !important;
  min-height: 100px !important;
  margin-top: 8px !important;
  margin-bottom: 0 !important;
  padding-left: 112px !important;
  text-indent: 0 !important;
}
.pj-drop-cap-continuation {
  display: block !important;
  box-sizing: border-box !important;
  min-height: 0 !important;
  margin-top: 0 !important;
  padding-left: 0 !important;
  text-indent: 0 !important;
}
";

/// Extract an EPUB XHTML body while preserving XML element boundaries and
/// resolving resource references against the content document's package path.
pub fn prepare_xhtml_fragment(
    source: &str,
    document_path: &str,
    resources: &AssetStore,
) -> Result<XhtmlFragment, HtmlError> {
    extract_xhtml_fragment(source, document_path, resources, true, None)
}

/// Prepare an EPUB XHTML body and fit raster images inside a known paged
/// content box. This compensates for layout engines that do not reliably apply
/// intrinsic aspect ratios when `max-width` crosses a page boundary.
pub fn prepare_xhtml_fragment_for_layout(
    source: &str,
    document_path: &str,
    resources: &AssetStore,
    image_fit: XhtmlImageFit,
) -> Result<XhtmlFragment, HtmlError> {
    extract_xhtml_fragment(source, document_path, resources, true, Some(image_fit))
}

/// Convert an XHTML body into HTML-parser-safe syntax without changing its
/// package-relative references. This is used by semantic retypesetting, whose
/// resolver still needs the original relative URLs.
pub fn normalize_xhtml_for_html(source: &str) -> Result<String, HtmlError> {
    let fragment = extract_xhtml_fragment(source, "", &AssetStore::default(), false, None)?;
    Ok(format!("<html><body>{}</body></html>", fragment.body))
}

fn extract_xhtml_fragment(
    source: &str,
    document_path: &str,
    resources: &AssetStore,
    resolve_references: bool,
    image_fit: Option<XhtmlImageFit>,
) -> Result<XhtmlFragment, HtmlError> {
    let mut reader = Reader::from_str(source);
    reader.config_mut().trim_text(false);
    let mut writer = Writer::new(Vec::new());
    let mut in_body = false;
    let mut body_depth = 0usize;
    let mut namespace_attributes = Vec::new();
    let figure_breaks = image_fit.map_or_else(
        || Ok(Vec::new()),
        |fit| {
            xhtml_figures_requiring_break(source, document_path, resources, resolve_references, fit)
        },
    )?;
    let mut figure_index = 0usize;
    let mut figure_depths = Vec::new();

    loop {
        let event = reader
            .read_event()
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        match event {
            Event::Start(start) => {
                let is_html = xml_local_name(start.name().as_ref()) == "html";
                let is_body = xml_local_name(start.name().as_ref()) == "body";
                if is_html {
                    collect_namespace_attributes(&start, &mut namespace_attributes)?;
                }
                if is_body && !in_body {
                    in_body = true;
                    body_depth = 0;
                } else if in_body {
                    let is_figure = xhtml_is_figure(&start)?;
                    let figure_requires_break =
                        is_figure && figure_breaks.get(figure_index).copied().unwrap_or(false);
                    if is_figure {
                        figure_index += 1;
                    }
                    let standalone_image_requires_break = if figure_depths.is_empty() {
                        if let Some(fit) = image_fit {
                            xhtml_raster_exceeds_fit(
                                &start,
                                document_path,
                                resources,
                                resolve_references,
                                fit,
                            )?
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if figure_requires_break || standalone_image_requires_break {
                        write_image_page_break(&mut writer)?;
                    }
                    writer
                        .write_event(Event::Start(rewrite_xhtml_start(
                            &start,
                            document_path,
                            resources,
                            resolve_references,
                            image_fit,
                        )?))
                        .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
                    body_depth += 1;
                    if is_figure {
                        figure_depths.push(body_depth);
                    }
                }
            }
            Event::Empty(empty) if in_body => {
                let is_figure = xhtml_is_figure(&empty)?;
                let figure_requires_break =
                    is_figure && figure_breaks.get(figure_index).copied().unwrap_or(false);
                if is_figure {
                    figure_index += 1;
                }
                let standalone_image_requires_break = if figure_depths.is_empty() {
                    if let Some(fit) = image_fit {
                        xhtml_raster_exceeds_fit(
                            &empty,
                            document_path,
                            resources,
                            resolve_references,
                            fit,
                        )?
                    } else {
                        false
                    }
                } else {
                    false
                };
                if figure_requires_break || standalone_image_requires_break {
                    write_image_page_break(&mut writer)?;
                }
                let rewritten = rewrite_xhtml_start(
                    &empty,
                    document_path,
                    resources,
                    resolve_references,
                    image_fit,
                )?;
                let name = rewritten.name().as_ref().to_string();
                if is_html_void_element(xml_local_name(&name)) {
                    writer
                        .write_event(Event::Empty(rewritten))
                        .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
                } else {
                    writer
                        .write_event(Event::Start(rewritten))
                        .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
                    writer
                        .write_event(Event::End(quick_xml::events::BytesEnd::new(name)))
                        .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
                }
            }
            Event::End(end) if in_body => {
                if body_depth == 0 && xml_local_name(end.name().as_ref()) == "body" {
                    break;
                }
                if figure_depths.last().copied() == Some(body_depth) {
                    figure_depths.pop();
                }
                writer
                    .write_event(Event::End(end.into_owned()))
                    .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
                body_depth = body_depth.saturating_sub(1);
            }
            Event::Eof => break,
            event if in_body => writer
                .write_event(event.into_owned())
                .map_err(|error| HtmlError::Xhtml(error.to_string()))?,
            _ => {}
        }
    }

    if !in_body {
        return Err(HtmlError::Xhtml(
            "content document has no body element".into(),
        ));
    }
    let body = String::from_utf8(writer.into_inner())
        .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
    let body = if let Some(image_fit) = image_fit {
        adapt_floated_drop_caps(&body, source, document_path, resources, image_fit)?
    } else {
        body
    };
    Ok(XhtmlFragment {
        body,
        namespace_attributes,
    })
}

fn xhtml_figures_requiring_break(
    source: &str,
    document_path: &str,
    resources: &AssetStore,
    resolve_references: bool,
    fit: XhtmlImageFit,
) -> Result<Vec<bool>, HtmlError> {
    let mut reader = Reader::from_str(source);
    let mut depth = 0usize;
    let mut figures = Vec::new();
    let mut stack = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        match event {
            Event::Start(start) => {
                if xhtml_is_figure(&start)? {
                    let index = figures.len();
                    figures.push(false);
                    stack.push((depth, index));
                }
                if xhtml_raster_exceeds_fit(
                    &start,
                    document_path,
                    resources,
                    resolve_references,
                    fit,
                )? {
                    for (_, index) in &stack {
                        figures[*index] = true;
                    }
                }
                depth += 1;
            }
            Event::Empty(empty) => {
                if xhtml_is_figure(&empty)? {
                    figures.push(false);
                } else if xhtml_raster_exceeds_fit(
                    &empty,
                    document_path,
                    resources,
                    resolve_references,
                    fit,
                )? {
                    for (_, index) in &stack {
                        figures[*index] = true;
                    }
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                while stack
                    .last()
                    .is_some_and(|(start_depth, _)| *start_depth == depth)
                {
                    stack.pop();
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(figures)
}

fn xhtml_is_figure(start: &BytesStart<'_>) -> Result<bool, HtmlError> {
    if xml_local_name(start.name().as_ref()) == "figure" {
        return Ok(true);
    }
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        if xml_local_name(attribute.key.as_ref()) != "role" {
            continue;
        }
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        return Ok(value
            .split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case("figure")));
    }
    Ok(false)
}

#[derive(Debug, Clone)]
struct DropCapPair {
    wrapper: NodeId,
    image: NodeId,
    paragraph: NodeId,
    contract_class: String,
}

/// Adapt an author-declared floated image drop cap to a backend-safe overlay.
///
/// Fulgur 0.6 does not implement CSS floats or `::first-letter`. EPUBs often
/// pair those two features deliberately: a floated ornamental image replaces
/// a hidden textual initial, while a media fallback restores the text. We
/// recognize that CSS contract rather than a publisher-specific class name,
/// then annotate the original adjacent elements without moving the image into
/// a table/flex subtree. Keeping the package's DOM order is important: the
/// publisher backend can rasterize ordinary images reliably, but currently
/// loses some replaced elements after unsupported layout restructuring.
/// Unrelated small illustrations are left untouched.
fn adapt_floated_drop_caps(
    body: &str,
    source: &str,
    document_path: &str,
    resources: &AssetStore,
    image_fit: XhtmlImageFit,
) -> Result<String, HtmlError> {
    let css = xhtml_css_text(source, document_path, resources)?;
    let contract_classes = floated_drop_cap_classes(&css);
    if contract_classes.is_empty() {
        return Ok(body.to_string());
    }

    let mut document = Html::parse_fragment(body);
    let pairs = find_drop_cap_pairs(&document, &contract_classes);
    if pairs.is_empty() {
        return Ok(body.to_string());
    }

    for pair in pairs {
        if !fit_drop_cap_image(&mut document, pair.image) {
            continue;
        }
        let Some(initial) = remove_first_alphabetic_text(&mut document, pair.paragraph) else {
            continue;
        };
        if !rewrite_class_tokens(&mut document, pair.wrapper, None, "pj-drop-cap-fallback")
            || !rewrite_class_tokens(
                &mut document,
                pair.image,
                Some(&pair.contract_class),
                "pj-drop-cap-image",
            )
            || !rewrite_class_tokens(
                &mut document,
                pair.paragraph,
                Some(&pair.contract_class),
                "pj-drop-cap-text",
            )
        {
            continue;
        }
        split_drop_cap_paragraph(&mut document, pair.paragraph, image_fit);
        set_existing_attribute(&mut document, pair.image, "alt", &initial.to_string());
    }
    Ok(document.root_element().inner_html())
}

fn xhtml_css_text(
    source: &str,
    document_path: &str,
    resources: &AssetStore,
) -> Result<String, HtmlError> {
    let document = Html::parse_document(source);
    let style_selector = Selector::parse("style").expect("static selector");
    let mut css = document
        .select(&style_selector)
        .map(|style| style.inner_html())
        .collect::<Vec<_>>()
        .join("\n");
    for reference in xhtml_stylesheet_references(source, document_path)? {
        let Some(asset) = resources.get(&reference) else {
            continue;
        };
        let Ok(stylesheet) = std::str::from_utf8(&asset.bytes) else {
            continue;
        };
        css.push('\n');
        css.push_str(stylesheet);
    }
    Ok(css)
}

fn floated_drop_cap_classes(css: &str) -> HashSet<String> {
    let css = strip_css_comments(css);
    let mut floated_images = HashSet::new();
    let mut hidden_initials = HashSet::new();
    visit_css_style_rules(&css, &mut |selectors, declarations| {
        let floats = css_property(declarations, "float")
            .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "left" | "right"));
        let hides_initial = css_property(declarations, "visibility")
            .is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
            || css_property(declarations, "color")
                .is_some_and(|value| value.eq_ignore_ascii_case("transparent"))
            || css_property(declarations, "display")
                .is_some_and(|value| value.eq_ignore_ascii_case("none"));
        for selector in selectors.split(',').map(str::trim) {
            if floats {
                floated_images.extend(classes_after_tag(selector, "img"));
            }
            if hides_initial
                && (selector.contains(":first-letter") || selector.contains("::first-letter"))
            {
                hidden_initials.extend(classes_after_tag(selector, "p"));
            }
        }
    });
    floated_images
        .intersection(&hidden_initials)
        .cloned()
        .collect()
}

fn strip_css_comments(css: &str) -> String {
    let mut output = String::with_capacity(css.len());
    let mut remaining = css;
    while let Some(start) = remaining.find("/*") {
        output.push_str(&remaining[..start]);
        let after_start = &remaining[start + 2..];
        let Some(end) = after_start.find("*/") else {
            return output;
        };
        remaining = &after_start[end + 2..];
    }
    output.push_str(remaining);
    output
}

fn visit_css_style_rules(css: &str, visitor: &mut impl FnMut(&str, &str)) {
    let mut cursor = 0usize;
    while let Some(relative_open) = css[cursor..].find('{') {
        let open = cursor + relative_open;
        let mut header = css[cursor..open].trim();
        if let Some((_, after_directive)) = header.rsplit_once(';') {
            header = after_directive.trim();
        }
        let mut depth = 1usize;
        let mut close = open + 1;
        for (offset, ch) in css[open + 1..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = open + 1 + offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        if depth != 0 {
            return;
        }
        let declarations = &css[open + 1..close];
        if header.starts_with('@') {
            visit_css_style_rules(declarations, visitor);
        } else if !header.is_empty() {
            visitor(header, declarations);
        }
        cursor = close + 1;
    }
}

fn classes_after_tag(selector: &str, tag: &str) -> Vec<String> {
    let lower = selector.to_ascii_lowercase();
    let needle = format!("{tag}.");
    let mut classes = Vec::new();
    for (offset, _) in lower.match_indices(&needle) {
        if offset > 0
            && lower[..offset]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        {
            continue;
        }
        let start = offset + needle.len();
        let end = selector[start..]
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')))
            .map_or(selector.len(), |end| start + end);
        if end > start {
            classes.push(selector[start..end].to_string());
        }
    }
    classes
}

fn find_drop_cap_pairs(document: &Html, contract_classes: &HashSet<String>) -> Vec<DropCapPair> {
    let mut pairs = Vec::new();
    for image in document.tree.nodes() {
        let Some(element) = image.value().as_element() else {
            continue;
        };
        if element.name() != "img" {
            continue;
        }
        let Some(contract_class) = element_class_tokens(element)
            .find(|class| contract_classes.contains(*class))
            .map(str::to_string)
        else {
            continue;
        };
        let Some(wrapper) = image.parent() else {
            continue;
        };
        if wrapper.value().as_element().is_none()
            || !wrapper_contains_only_image(wrapper, image.id())
        {
            continue;
        }
        let Some(paragraph) = next_element_sibling(wrapper) else {
            continue;
        };
        let Some(paragraph_element) = paragraph.value().as_element() else {
            continue;
        };
        if paragraph_element.name() != "p"
            || !element_class_tokens(paragraph_element).any(|class| class == contract_class)
        {
            continue;
        }
        pairs.push(DropCapPair {
            wrapper: wrapper.id(),
            image: image.id(),
            paragraph: paragraph.id(),
            contract_class,
        });
    }
    pairs
}

fn element_class_tokens(element: &scraper::node::Element) -> impl Iterator<Item = &str> {
    element
        .attrs
        .iter()
        .find(|(name, _)| name.local.as_ref() == "class")
        .into_iter()
        .flat_map(|(_, value)| value.split_ascii_whitespace())
}

fn wrapper_contains_only_image(wrapper: ego_tree::NodeRef<'_, Node>, image: NodeId) -> bool {
    wrapper.children().all(|child| {
        child.id() == image
            || child
                .value()
                .as_text()
                .is_some_and(|text| text.trim().is_empty())
            || child.value().is_comment()
    })
}

fn next_element_sibling(node: ego_tree::NodeRef<'_, Node>) -> Option<ego_tree::NodeRef<'_, Node>> {
    let mut sibling = node.next_sibling();
    while let Some(candidate) = sibling {
        if candidate.value().is_element() {
            return Some(candidate);
        }
        if candidate
            .value()
            .as_text()
            .is_some_and(|text| !text.trim().is_empty())
        {
            return None;
        }
        sibling = candidate.next_sibling();
    }
    None
}

fn remove_first_alphabetic_text(document: &mut Html, paragraph: NodeId) -> Option<char> {
    let text_node = document
        .tree
        .get(paragraph)?
        .descendants()
        .find(|node| {
            node.value()
                .as_text()
                .is_some_and(|text| text.chars().any(char::is_alphabetic))
        })?
        .id();
    let mut text_node = document.tree.get_mut(text_node)?;
    let Node::Text(text) = text_node.value() else {
        return None;
    };
    let (offset, initial) = text
        .text
        .char_indices()
        .find(|(_, ch)| ch.is_alphabetic())?;
    let value = text.text.to_string();
    let after_initial = offset + initial.len_utf8();
    let remainder_end = value[after_initial..]
        .char_indices()
        .take_while(|(_, character)| character.is_alphabetic())
        .last()
        .map_or(after_initial, |(relative, character)| {
            after_initial + relative + character.len_utf8()
        });
    let mut normalized = String::with_capacity(value.len());
    normalized.push_str(&value[..offset]);
    normalized.extend(
        value[after_initial..remainder_end]
            .chars()
            .flat_map(char::to_lowercase),
    );
    normalized.push_str(&value[remainder_end..]);
    text.text = normalized.into();
    Some(initial)
}

/// Split the opening paragraph after the lines that sit beside the ornamental
/// initial. Fulgur 0.6 has no float/shape-outside implementation, so a single
/// padded paragraph would keep the entire paragraph in a permanent gutter.
/// Two adjacent paragraphs reproduce the authored shape without flattening or
/// discarding inline markup: the short first segment occupies the drop-cap
/// box, and the continuation returns to the full measure below it.
fn split_drop_cap_paragraph(document: &mut Html, paragraph: NodeId, fit: XhtmlImageFit) {
    const DROP_CAP_GUTTER_PX: u32 = 112;
    const APPROXIMATE_CHARACTER_WIDTH_PX: u32 = 8;
    const LINES_BESIDE_DROP_CAP: usize = 5;

    let side_width = fit.max_width_px.saturating_sub(DROP_CAP_GUTTER_PX);
    let target_characters =
        (side_width / APPROXIMATE_CHARACTER_WIDTH_PX) as usize * LINES_BESIDE_DROP_CAP;
    if target_characters == 0 {
        return;
    }

    let Some(paragraph_node) = document.tree.get(paragraph) else {
        return;
    };
    let children = paragraph_node
        .children()
        .map(|child| child.id())
        .collect::<Vec<_>>();
    let Some((text_node, split_byte, following_index)) =
        drop_cap_split_point(document, &children, target_characters)
    else {
        return;
    };

    let Some(Node::Element(continuation_element)) = document
        .tree
        .get(paragraph)
        .map(|node| node.value().clone())
    else {
        return;
    };
    let Some(original_text) = document
        .tree
        .get(text_node)
        .and_then(|node| node.value().as_text())
        .map(|text| text.text.to_string())
    else {
        return;
    };
    if split_byte == 0 || split_byte >= original_text.len() {
        return;
    }

    let (head, tail) = original_text.split_at(split_byte);
    let tail = tail.trim_start_matches(char::is_whitespace).to_string();
    if head.trim().is_empty() || tail.trim().is_empty() {
        return;
    }
    if let Some(mut node) = document.tree.get_mut(text_node)
        && let Node::Text(text) = node.value()
    {
        text.text = head.trim_end_matches(char::is_whitespace).into();
    }

    let continuation = document
        .tree
        .get_mut(paragraph)
        .expect("validated paragraph node")
        .insert_after(Node::Element(continuation_element))
        .id();
    if !rewrite_class_tokens(
        document,
        continuation,
        Some("pj-drop-cap-text"),
        "pj-drop-cap-continuation",
    ) {
        return;
    }
    remove_attribute(document, continuation, "id");
    document
        .tree
        .get_mut(continuation)
        .expect("new continuation node")
        .append(Node::Text(scraper::node::Text { text: tail.into() }));
    for child in children.into_iter().skip(following_index) {
        document
            .tree
            .get_mut(continuation)
            .expect("new continuation node")
            .append_id(child);
    }
}

fn drop_cap_split_point(
    document: &Html,
    children: &[NodeId],
    target_characters: usize,
) -> Option<(NodeId, usize, usize)> {
    let mut consumed = 0usize;
    for (index, child) in children.iter().copied().enumerate() {
        let node = document.tree.get(child)?;
        let Node::Text(text) = node.value() else {
            consumed += node
                .descendants()
                .filter_map(|descendant| descendant.value().as_text())
                .map(|text| text.chars().count())
                .sum::<usize>();
            continue;
        };
        let remaining = target_characters.saturating_sub(consumed);
        if remaining >= text.chars().count() {
            consumed += text.chars().count();
            continue;
        }
        let split_byte = text
            .char_indices()
            .skip(remaining)
            .find(|(_, character)| character.is_whitespace())
            .map(|(offset, _)| offset)?;
        return Some((child, split_byte, index + 1));
    }
    None
}

fn remove_attribute(document: &mut Html, node: NodeId, name: &str) {
    let Some(mut node) = document.tree.get_mut(node) else {
        return;
    };
    let Node::Element(element) = node.value() else {
        return;
    };
    element
        .attrs
        .retain(|(attribute, _)| attribute.local.as_ref() != name);
}

fn rewrite_class_tokens(
    document: &mut Html,
    node: NodeId,
    remove: Option<&str>,
    add: &str,
) -> bool {
    let Some(mut node) = document.tree.get_mut(node) else {
        return false;
    };
    let Node::Element(element) = node.value() else {
        return false;
    };
    let Some((_, classes)) = element
        .attrs
        .iter_mut()
        .find(|(name, _)| name.local.as_ref() == "class")
    else {
        element
            .attrs
            .push((QualName::new(None, ns!(), local_name!("class")), add.into()));
        return true;
    };
    let mut tokens = classes
        .split_ascii_whitespace()
        .filter(|class| remove != Some(*class))
        .map(str::to_string)
        .collect::<Vec<_>>();
    if !tokens.iter().any(|class| class == add) {
        tokens.push(add.to_string());
    }
    *classes = tokens.join(" ").into();
    true
}

fn set_existing_attribute(document: &mut Html, node: NodeId, name: &str, value: &str) {
    let Some(mut node) = document.tree.get_mut(node) else {
        return;
    };
    let Node::Element(element) = node.value() else {
        return;
    };
    if let Some((_, existing)) = element
        .attrs
        .iter_mut()
        .find(|(attribute, _)| attribute.local.as_ref() == name)
    {
        *existing = value.into();
    }
}

/// Fit an ornamental initial into the compatibility layout's 100 px square.
/// The XML image preparation pass supplies intrinsic dimensions for packaged
/// rasters. If dimensions are unavailable, retain the source unchanged rather
/// than deleting a textual initial we cannot position with confidence.
fn fit_drop_cap_image(document: &mut Html, image: NodeId) -> bool {
    let Some(node) = document.tree.get(image) else {
        return false;
    };
    let Some(element) = node.value().as_element() else {
        return false;
    };
    let dimension = |name: &str| {
        element
            .attrs
            .iter()
            .find(|(attribute, _)| attribute.local.as_ref() == name)
            .and_then(|(_, value)| value.parse::<u32>().ok())
            .filter(|value| *value > 0)
    };
    let (Some(width), Some(height)) = (dimension("width"), dimension("height")) else {
        return false;
    };
    let scale = 100.0_f32 / width.max(height) as f32;
    let fitted_width = ((width as f32 * scale).round() as u32).max(1);
    let fitted_height = ((height as f32 * scale).round() as u32).max(1);
    set_existing_attribute(document, image, "width", &fitted_width.to_string());
    set_existing_attribute(document, image, "height", &fitted_height.to_string());
    true
}

fn xhtml_raster_exceeds_fit(
    start: &BytesStart<'_>,
    document_path: &str,
    resources: &AssetStore,
    resolve_references: bool,
    fit: XhtmlImageFit,
) -> Result<bool, HtmlError> {
    if xml_local_name(start.name().as_ref()) != "img" {
        return Ok(false);
    }
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        if xml_local_name(attribute.key.as_ref()) != "src" {
            continue;
        }
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let source = if resolve_references {
            resolve_document_reference(document_path, &value)
        } else {
            value.into_owned()
        };
        return Ok(resources.get(&source).is_some_and(|asset| {
            imagesize::blob_size(&asset.bytes).is_ok_and(|size| {
                size.width > fit.max_width_px as usize || size.height > fit.max_height_px as usize
            })
        }));
    }
    Ok(false)
}

fn write_image_page_break(writer: &mut Writer<Vec<u8>>) -> Result<(), HtmlError> {
    // Fulgur 0.6 ignores `break-before` on generic containers and replaced
    // elements but honors it on headings. This empty presentation marker is
    // therefore kept inside the backend adapter and never enters Publication.
    let mut marker = BytesStart::new("h6");
    marker.push_attribute(("class", "pj-image-page-break"));
    marker.push_attribute(("aria-hidden", "true"));
    marker.push_attribute(("role", "presentation"));
    marker.push_attribute((
        "style",
        "break-before:page;page-break-before:always;font-size:0;line-height:0;height:0;margin:0;padding:0",
    ));
    writer
        .write_event(Event::Start(marker))
        .and_then(|()| writer.write_event(Event::End(quick_xml::events::BytesEnd::new("h6"))))
        .map_err(|error| HtmlError::Xhtml(error.to_string()))
}

/// Return package-resolved raster/SVG references from XHTML `img` and SVG
/// `image` elements. Namespace prefixes are intentionally matched by local
/// attribute name so both SVG 1.1 `xlink:href` and SVG 2 `href` work.
pub fn xhtml_image_references(source: &str, document_path: &str) -> Result<Vec<String>, HtmlError> {
    let mut reader = Reader::from_str(source);
    let mut references = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let element = match &event {
            Event::Start(element) | Event::Empty(element)
                if matches!(xml_local_name(element.name().as_ref()), "img" | "image") =>
            {
                element
            }
            Event::Eof => break,
            _ => continue,
        };
        for attribute in element.attributes() {
            let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
            if !matches!(xml_local_name(attribute.key.as_ref()), "src" | "href") {
                continue;
            }
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
            references.push(resolve_document_reference(document_path, &value));
            break;
        }
    }
    Ok(references)
}

/// Return the package URLs of stylesheets explicitly linked by an XHTML
/// content document. Manifest membership alone does not apply CSS to every
/// spine document.
pub fn xhtml_stylesheet_references(
    source: &str,
    document_path: &str,
) -> Result<Vec<String>, HtmlError> {
    let mut reader = Reader::from_str(source);
    let mut stylesheets = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let element = match &event {
            Event::Start(element) | Event::Empty(element)
                if xml_local_name(element.name().as_ref()) == "link" =>
            {
                element
            }
            Event::Eof => break,
            _ => continue,
        };
        let mut rel = None;
        let mut href = None;
        for attribute in element.attributes() {
            let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
            match xml_local_name(attribute.key.as_ref()) {
                "rel" => rel = Some(value.into_owned()),
                "href" => href = Some(value.into_owned()),
                _ => {}
            }
        }
        if rel.is_some_and(|rel| {
            rel.split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case("stylesheet"))
        }) && let Some(href) = href
        {
            stylesheets.push(resolve_document_reference(document_path, &href));
        }
    }
    Ok(stylesheets)
}

fn collect_namespace_attributes(
    start: &BytesStart<'_>,
    output: &mut Vec<(String, String)>,
) -> Result<(), HtmlError> {
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let key = attribute.key.as_ref().to_string();
        if key == "xmlns" || key.starts_with("xmlns:") {
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| HtmlError::Xhtml(error.to_string()))?
                .into_owned();
            if !output.iter().any(|(existing, _)| existing == &key) {
                output.push((key, value));
            }
        }
    }
    Ok(())
}

fn rewrite_xhtml_start(
    start: &BytesStart<'_>,
    document_path: &str,
    resources: &AssetStore,
    resolve_references: bool,
    image_fit: Option<XhtmlImageFit>,
) -> Result<BytesStart<'static>, HtmlError> {
    let name = start.name().as_ref().to_string();
    let mut rewritten = BytesStart::new(name);
    let mut attributes = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let key = attribute.key.as_ref().to_string();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| HtmlError::Xhtml(error.to_string()))?;
        let value = match key.as_str() {
            "src" | "href" | "poster" | "xlink:href" if resolve_references => {
                resolve_document_reference(document_path, &value)
            }
            "srcset" if resolve_references => rewrite_srcset(document_path, &value),
            "style" if resolve_references => rewrite_css_urls(document_path, &value),
            _ => value.into_owned(),
        };
        attributes.push((key, value));
    }
    let qualified_name = start.name();
    let local_name = xml_local_name(qualified_name.as_ref());
    if matches!(local_name, "img" | "image") {
        let has_width = attributes.iter().any(|(key, _)| key == "width");
        let has_height = attributes.iter().any(|(key, _)| key == "height");
        let source = attributes.iter().find_map(|(key, value)| {
            matches!(xml_local_name(key), "src" | "href").then_some(value)
        });
        if (image_fit.is_some() || !has_width || !has_height)
            && let Some(asset) = source.and_then(|source| resources.get(source))
            && let Ok(size) = imagesize::blob_size(&asset.bytes)
        {
            let (width, height) = image_fit.map_or((size.width, size.height), |fit| {
                fit_raster_dimensions(size.width, size.height, fit)
            });
            if image_fit.is_some() {
                set_xhtml_dimension(&mut attributes, "width", width);
                set_xhtml_dimension(&mut attributes, "height", height);
            } else {
                if !has_width {
                    attributes.push(("width".into(), width.to_string()));
                }
                if !has_height {
                    attributes.push(("height".into(), height.to_string()));
                }
            }
            // Fulgur 0.6 currently collapses replaced elements whose computed
            // height remains `auto`, even though HTML requires their intrinsic
            // raster ratio to participate in layout. Supply the equivalent
            // intrinsic CSS box at the adapter boundary until the backend does.
            if local_name == "img" {
                let existing_style = attributes
                    .iter()
                    .find_map(|(key, value)| (key == "style").then_some(value.as_str()))
                    .unwrap_or_default();
                let mut intrinsic = Vec::new();
                if image_fit.is_some() || css_property(existing_style, "width").is_none() {
                    intrinsic.push(format!("width:{width}px"));
                }
                if image_fit.is_some()
                    || css_property(existing_style, "height")
                        .is_none_or(|value| value.eq_ignore_ascii_case("auto"))
                {
                    intrinsic.push(format!("height:{height}px"));
                }
                if css_property(existing_style, "max-width").is_none() {
                    intrinsic.push("max-width:100%".into());
                }
                if css_property(existing_style, "object-fit").is_none() {
                    intrinsic.push("object-fit:contain".into());
                }
                append_inline_style(&mut attributes, &intrinsic.join(";"));
            }
        }
    }
    for (key, value) in &attributes {
        rewritten.push_attribute((key.as_str(), value.as_str()));
    }
    Ok(rewritten)
}

fn fit_raster_dimensions(width: usize, height: usize, fit: XhtmlImageFit) -> (usize, usize) {
    let width = width.max(1);
    let height = height.max(1);
    let width_scale = f64::from(fit.max_width_px.max(1)) / width as f64;
    let height_scale = f64::from(fit.max_height_px.max(1)) / height as f64;
    let scale = 1.0_f64.min(width_scale).min(height_scale);
    (
        (width as f64 * scale).floor().max(1.0) as usize,
        (height as f64 * scale).floor().max(1.0) as usize,
    )
}

fn set_xhtml_dimension(attributes: &mut Vec<(String, String)>, name: &str, value: usize) {
    if let Some((_, existing)) = attributes.iter_mut().find(|(key, _)| key == name) {
        *existing = value.to_string();
    } else {
        attributes.push((name.into(), value.to_string()));
    }
}

fn append_inline_style(attributes: &mut Vec<(String, String)>, declarations: &str) {
    if declarations.is_empty() {
        return;
    }
    if let Some((_, style)) = attributes.iter_mut().find(|(key, _)| key == "style") {
        if !style.trim().is_empty() && !style.trim_end().ends_with(';') {
            style.push(';');
        }
        style.push_str(declarations);
    } else {
        attributes.push(("style".into(), declarations.into()));
    }
}

fn css_property<'a>(style: &'a str, property: &str) -> Option<&'a str> {
    style.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(property)
            .then(|| value.trim())
    })
}

fn xml_local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn is_html_void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Resolve a URL reference using an EPUB content document's package path as
/// its base. Absolute, fragment-only, and non-package schemes are retained.
pub fn resolve_document_reference(document_path: &str, reference: &str) -> String {
    let trimmed = reference.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with('/')
        || trimmed.starts_with("//")
        || has_url_scheme(trimmed)
    {
        return trimmed.to_string();
    }

    let suffix_index = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let (path, suffix) = trimmed.split_at(suffix_index);
    let mut joined = Path::new(document_path)
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(path);
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(value) => normalized.push(value),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    joined.clear();
    format!(
        "{}{suffix}",
        normalized.to_string_lossy().replace('\\', "/")
    )
}

fn has_url_scheme(reference: &str) -> bool {
    reference.find(':').is_some_and(|index| {
        reference[..index].chars().enumerate().all(|(offset, ch)| {
            if offset == 0 {
                ch.is_ascii_alphabetic()
            } else {
                ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
            }
        })
    })
}

fn rewrite_srcset(document_path: &str, srcset: &str) -> String {
    srcset
        .split(',')
        .map(|candidate| {
            let candidate = candidate.trim();
            let split = candidate
                .find(char::is_whitespace)
                .unwrap_or(candidate.len());
            let (url, descriptor) = candidate.split_at(split);
            format!(
                "{}{}",
                resolve_document_reference(document_path, url),
                descriptor
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Rewrite package-relative `url(...)` values in inline CSS. Stylesheet-level
/// URLs are handled when the bundle is assembled by the layout adapter.
pub fn rewrite_css_urls(document_path: &str, css: &str) -> String {
    let mut output = String::with_capacity(css.len());
    let mut remaining = css;
    while let Some(index) = remaining.to_ascii_lowercase().find("url(") {
        output.push_str(&remaining[..index + 4]);
        remaining = &remaining[index + 4..];
        let Some(end) = remaining.find(')') else {
            output.push_str(remaining);
            return output;
        };
        let raw = &remaining[..end];
        let trimmed = raw.trim();
        let (quote, value) = if trimmed.len() >= 2
            && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
                || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
        {
            (&trimmed[..1], &trimmed[1..trimmed.len() - 1])
        } else {
            ("", trimmed)
        };
        let rewritten = resolve_document_reference(document_path, value);
        output.push_str(quote);
        output.push_str(&rewritten);
        output.push_str(quote);
        output.push(')');
        remaining = &remaining[end + 1..];
    }
    output.push_str(remaining);
    output
}

/// Swappable boundary around the still-evolving Rust HTML layout ecosystem.
pub trait HtmlLayoutEngine {
    fn render(
        &self,
        bundle: &HtmlBundle,
        resources: &AssetStore,
        options: &HtmlLayoutOptions,
    ) -> Result<RenderedHtml, HtmlError>;
}

/// Fulgur-backed publisher renderer.
#[cfg(feature = "publisher")]
#[derive(Debug, Default, Clone, Copy)]
pub struct FulgurLayoutEngine;

#[cfg(feature = "publisher")]
impl HtmlLayoutEngine for FulgurLayoutEngine {
    fn render(
        &self,
        bundle: &HtmlBundle,
        resources: &AssetStore,
        options: &HtmlLayoutOptions,
    ) -> Result<RenderedHtml, HtmlError> {
        let mut assets = fulgur::asset::AssetBundle::new();
        let base_dir = std::path::Path::new(&bundle.base)
            .parent()
            .and_then(std::path::Path::to_str)
            .unwrap_or_default();
        for resource in resources.iter() {
            let media_type = resource.media_type.as_deref().unwrap_or_default();
            if media_type == "text/css"
                && (bundle.stylesheets.is_empty()
                    || bundle.stylesheets.iter().any(|name| name == &resource.name))
            {
                if let Ok(css) = std::str::from_utf8(&resource.bytes) {
                    assets.add_css(rewrite_css_urls(&resource.name, css));
                }
            } else if media_type.starts_with("image/") {
                assets.add_image(resource.name.clone(), resource.bytes.clone());
                if let Some(relative) = resource
                    .name
                    .strip_prefix(base_dir)
                    .and_then(|value| value.strip_prefix('/'))
                {
                    assets.add_image(relative, resource.bytes.clone());
                }
            } else if media_type.starts_with("font/")
                || matches!(
                    media_type,
                    "application/font-sfnt" | "application/vnd.ms-opentype"
                )
            {
                assets
                    .add_font_bytes(resource.bytes.clone())
                    .map_err(|error| HtmlError::Layout(error.to_string()))?;
            }
        }
        // Fulgur constructs the HTML viewport before it evaluates inline
        // `@page` rules. Supplying Print Junk's geometry only as late CSS would
        // therefore wrap text for Fulgur's default A4 content width and then
        // paint those lines onto the requested trim, clipping the outer edge.
        // Builder values participate in initial layout and are explicit
        // overrides, so publisher `@page` geometry cannot replace them.
        let engine = fulgur::engine::Engine::builder()
            .assets(assets)
            .page_size(fulgur::PageSize::custom(
                options.width_mm,
                options.height_mm,
            ))
            .margin(fulgur::Margin {
                top: mm_to_pt(options.margin_top_mm),
                right: mm_to_pt(options.margin_right_mm),
                bottom: mm_to_pt(options.margin_bottom_mm),
                left: mm_to_pt(options.margin_left_mm),
            })
            .bookmarks(true)
            .build();
        let pdf = engine
            .render_html(&bundle.html)
            .map_err(|error| HtmlError::Layout(error.to_string()))?;
        let document = Html::parse_document(&bundle.html);
        let headings = Selector::parse("h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]")
            .expect("static selector");
        let outline: Vec<_> = document
            .select(&headings)
            .enumerate()
            .map(|(index, heading)| {
                let id = heading.value().attr("id").unwrap_or_default().to_string();
                NavigationEntry {
                    id: if id.is_empty() {
                        format!("heading-{index}")
                    } else {
                        id.clone()
                    },
                    title: heading.text().collect::<String>().trim().to_string(),
                    href: format!("#{id}"),
                    children: Vec::new(),
                }
            })
            .collect();
        Ok(RenderedHtml {
            pdf,
            chapter_anchors: outline.iter().map(|entry| entry.id.clone()).collect(),
            outline,
            diagnostics: Vec::new(),
        })
    }
}

#[cfg(feature = "publisher")]
fn mm_to_pt(value: f32) -> f32 {
    value * 72.0 / 25.4
}

/// Import HTML into the shared semantic model while retaining the original source.
pub fn import_html(
    html: &str,
    base: &str,
    profile: HtmlProfile,
    resolver: &dyn AssetResolver,
) -> (Publication, HtmlBundle) {
    let dom = Html::parse_document(html);
    let normalized = if profile == HtmlProfile::Epub {
        normalize_xhtml_for_html(html).ok()
    } else {
        None
    };
    let semantic_dom = normalized
        .as_deref()
        .map_or_else(|| Html::parse_document(html), Html::parse_document);
    let mut publication = Publication {
        source: Some(SourceRef::Memory {
            label: base.to_string(),
        }),
        ..Publication::default()
    };

    publication.metadata = metadata(&dom);
    preflight_html(&dom, &mut publication);
    let body = Selector::parse("body").expect("static selector");
    let mut heading_index = 0usize;
    let mut blocks = Vec::new();
    if let Some(root) = semantic_dom.select(&body).next() {
        for child in root.children() {
            if let Some(element) = ElementRef::wrap(child) {
                import_block(
                    element,
                    resolver,
                    &mut publication,
                    &mut blocks,
                    &mut heading_index,
                );
            }
        }
    }

    publication.reading_order.push(ContentItem {
        id: "document".into(),
        title: publication.metadata.title.clone(),
        href: base.to_string(),
        media_type: "application/xhtml+xml".into(),
        layout: LayoutIntent::Reflowable,
        page_start: None,
        fixed_class: None,
        viewport: None,
        page_side: None,
        blocks,
    });
    publication.assets.insert(
        base,
        Some("application/xhtml+xml".into()),
        html.as_bytes().to_vec(),
    );

    let navigation = publication.reading_order[0]
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading {
                id,
                content,
                level: _,
                page_start: _,
            } => Some(NavigationEntry {
                id: id.clone(),
                title: inline_text(content),
                href: format!("{base}#{id}"),
                children: Vec::new(),
            }),
            _ => None,
        })
        .collect();
    publication.navigation = navigation;

    (
        publication,
        HtmlBundle {
            html: html.to_string(),
            base: base.to_string(),
            profile,
            stylesheets: if profile == HtmlProfile::Epub {
                xhtml_stylesheet_references(html, base).unwrap_or_default()
            } else {
                Vec::new()
            },
        },
    )
}

fn preflight_html(dom: &Html, publication: &mut Publication) {
    for (selector, code, message) in [
        (
            "script",
            "html-script-disabled",
            "scripts are disabled during offline rendering",
        ),
        (
            "video, audio",
            "html-media-unsupported",
            "embedded audio/video is not rendered in print output",
        ),
        (
            "form",
            "html-form-static",
            "form controls have no interactive behavior in print output",
        ),
        (
            "iframe",
            "html-iframe-unsupported",
            "embedded frames are not loaded during offline rendering",
        ),
    ] {
        let selector = Selector::parse(selector).expect("static selector");
        if dom.select(&selector).next().is_some() {
            publication
                .diagnostics
                .push(Diagnostic::warning(code, message));
        }
    }
    let resource = Selector::parse("[src], link[href]").expect("static selector");
    for node in dom.select(&resource) {
        let reference = node
            .value()
            .attr("src")
            .or_else(|| node.value().attr("href"))
            .unwrap_or_default();
        if reference.starts_with("http://") || reference.starts_with("https://") {
            publication.diagnostics.push(
                Diagnostic::warning(
                    "html-external-resource-blocked",
                    "external network resources are not loaded during rendering",
                )
                .for_resource(reference),
            );
        }
    }
}

fn metadata(dom: &Html) -> Metadata {
    let title_selector = Selector::parse("title").expect("static selector");
    let meta_selector = Selector::parse("meta").expect("static selector");
    let mut result = Metadata {
        title: dom
            .select(&title_selector)
            .next()
            .map(|node| node.text().collect::<String>().trim().to_string())
            .filter(|title| !title.is_empty()),
        ..Metadata::default()
    };
    for meta in dom.select(&meta_selector) {
        let value = meta.value();
        let name = value.attr("name").unwrap_or_default().to_ascii_lowercase();
        let content = value.attr("content").unwrap_or_default().trim();
        match name.as_str() {
            "author" if !content.is_empty() => result.creators.push(content.to_string()),
            "description" if !content.is_empty() => result.description = Some(content.to_string()),
            _ => {}
        }
    }
    result
}

fn import_block(
    element: ElementRef<'_>,
    resolver: &dyn AssetResolver,
    publication: &mut Publication,
    blocks: &mut Vec<Block>,
    heading_index: &mut usize,
) {
    let name = element.value().name();
    match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            *heading_index += 1;
            let level = name[1..].parse().unwrap_or(1);
            let id = element
                .value()
                .attr("id")
                .map_or_else(|| format!("section-{heading_index}"), str::to_string);
            blocks.push(Block::Heading {
                id,
                level,
                content: import_inlines(element, resolver, publication),
                page_start: None,
            });
        }
        "p" => blocks.push(Block::Paragraph {
            content: import_inlines(element, resolver, publication),
        }),
        "pre" => blocks.push(Block::Code {
            language: None,
            text: element.text().collect::<String>(),
        }),
        "blockquote" => {
            let content = import_inlines(element, resolver, publication);
            blocks.push(Block::Quote {
                blocks: vec![Block::Paragraph { content }],
            });
        }
        "hr" => blocks.push(Block::ThematicBreak),
        "ul" | "ol" => {
            let item_selector = Selector::parse(":scope > li").expect("static selector");
            let items = element
                .select(&item_selector)
                .map(|item| {
                    vec![Block::Paragraph {
                        content: import_inlines(item, resolver, publication),
                    }]
                })
                .collect();
            blocks.push(Block::List {
                ordered: name == "ol",
                items,
            });
        }
        "table" => {
            let row_selector = Selector::parse("tr").expect("static selector");
            let cell_selector = Selector::parse("th, td").expect("static selector");
            let mut rows: Vec<(bool, Vec<Vec<Inline>>)> = element
                .select(&row_selector)
                .map(|row| {
                    let cells: Vec<_> = row
                        .select(&cell_selector)
                        .map(|cell| import_inlines(cell, resolver, publication))
                        .collect();
                    let header = row
                        .select(&cell_selector)
                        .next()
                        .is_some_and(|cell| cell.value().name() == "th");
                    (header, cells)
                })
                .filter(|(_, cells)| !cells.is_empty())
                .collect();
            let header = if rows.first().is_some_and(|(is_header, _)| *is_header) {
                rows.remove(0).1
            } else {
                Vec::new()
            };
            blocks.push(Block::Table {
                header,
                rows: rows.into_iter().map(|(_, cells)| cells).collect(),
            });
        }
        "script" | "style" | "nav" => {}
        _ => {
            for child in element.children() {
                if let Some(child) = ElementRef::wrap(child) {
                    import_block(child, resolver, publication, blocks, heading_index);
                }
            }
        }
    }
}

fn import_inlines(
    element: ElementRef<'_>,
    resolver: &dyn AssetResolver,
    publication: &mut Publication,
) -> Vec<Inline> {
    let mut result = Vec::new();
    for child in element.children() {
        match child.value() {
            Node::Text(text) => {
                let text = text.text.to_string();
                if !text.is_empty() {
                    result.push(Inline::Text(text));
                }
            }
            Node::Element(_) => {
                let Some(child) = ElementRef::wrap(child) else {
                    continue;
                };
                let nested = import_inlines(child, resolver, publication);
                match child.value().name() {
                    "em" | "i" => result.push(Inline::Emphasis(nested)),
                    "strong" | "b" => result.push(Inline::Strong(nested)),
                    "code" => result.push(Inline::Code(child.text().collect())),
                    "a" => result.push(Inline::Link {
                        href: child.value().attr("href").unwrap_or_default().to_string(),
                        content: nested,
                    }),
                    "img" => {
                        let src = child.value().attr("src").unwrap_or_default().to_string();
                        if let Some(bytes) = resolver.fetch(&src) {
                            publication.assets.insert(src.clone(), None, bytes);
                        } else {
                            publication.diagnostics.push(
                                Diagnostic::warning(
                                    "html-missing-image",
                                    "image could not be resolved",
                                )
                                .for_resource(src.clone()),
                            );
                        }
                        result.push(Inline::Image {
                            src,
                            alt: child.value().attr("alt").unwrap_or_default().to_string(),
                        });
                    }
                    "math" => result.push(Inline::Math(math_source(child))),
                    "br" => result.push(Inline::Text("\n".into())),
                    _ => result.extend(nested),
                }
            }
            _ => {}
        }
    }
    result
}

fn math_source(element: ElementRef<'_>) -> String {
    let annotation =
        Selector::parse("annotation[encoding='application/x-tex']").expect("static selector");
    element
        .select(&annotation)
        .next()
        .map_or_else(
            || element.text().collect::<String>(),
            |node| node.text().collect::<String>(),
        )
        .trim()
        .to_string()
}

fn inline_text(content: &[Inline]) -> String {
    content
        .iter()
        .map(|inline| match inline {
            Inline::Text(text) | Inline::Code(text) | Inline::Math(text) => text.clone(),
            Inline::Emphasis(nested) | Inline::Strong(nested) => inline_text(nested),
            Inline::Link { content, .. } => inline_text(content),
            Inline::Image { alt, .. } => alt.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pj_document::NoAssets;

    #[test]
    fn imports_metadata_headings_and_links() {
        let html = "<html><head><title>Book</title><meta name='author' content='Ada'></head><body><h1 id='one'>One</h1><p>Hello <a href='#one'>again</a>.</p></body></html>";
        let (publication, _) = import_html(html, "chapter.xhtml", HtmlProfile::Epub, &NoAssets);
        assert_eq!(publication.metadata.title.as_deref(), Some("Book"));
        assert_eq!(publication.metadata.creators, ["Ada"]);
        assert_eq!(publication.navigation[0].id, "one");
        assert_eq!(publication.reading_order[0].blocks.len(), 2);
    }

    #[test]
    fn epub_empty_anchor_does_not_capture_following_semantic_text() {
        let html = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p><a id="frontis"/>Caption after anchor</p></body></html>"#;
        let (publication, _) = import_html(html, "OEBPS/front.xhtml", HtmlProfile::Epub, &NoAssets);
        let Block::Paragraph { content } = &publication.reading_order[0].blocks[0] else {
            panic!("expected paragraph");
        };
        assert!(content.iter().any(|inline| {
            matches!(inline, Inline::Text(text) if text == "Caption after anchor")
        }));
        assert!(!content.iter().any(|inline| {
            matches!(inline, Inline::Link { content, .. } if inline_text(content).contains("Caption"))
        }));
    }

    #[test]
    fn imports_semantic_math_and_tables() {
        let html = r#"<html><body><p>An equation <math><annotation encoding="application/x-tex">x^2</annotation></math>.</p><table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table></body></html>"#;
        let (publication, _) = import_html(html, "chapter.xhtml", HtmlProfile::Latexml, &NoAssets);
        let blocks = &publication.reading_order[0].blocks;
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content }
                if content.iter().any(|inline| matches!(inline, Inline::Math(value) if value == "x^2"))
        ));
        assert!(matches!(
            &blocks[1],
            Block::Table { header, rows } if header.len() == 2 && rows.len() == 1
        ));
    }

    #[test]
    fn preserves_xhtml_empty_anchor_boundaries_and_resolves_namespaced_images() {
        let source = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:xlink="http://www.w3.org/1999/xlink"><head><link rel="stylesheet" href="styles/book.css"/></head><body><a id="frontis"/><svg xmlns="http://www.w3.org/2000/svg"><image xlink:href="images/frontis.jpg"/></svg><p>Caption</p></body></html>"#;
        let fragment =
            prepare_xhtml_fragment(source, "OEBPS/front.xhtml", &AssetStore::default()).unwrap();
        assert!(fragment.body.contains("<a id=\"frontis\"></a>"));
        assert!(
            fragment
                .body
                .contains("xlink:href=\"OEBPS/images/frontis.jpg\"")
        );
        assert!(fragment.body.contains("</svg><p>Caption</p>"));
        assert_eq!(
            xhtml_stylesheet_references(source, "OEBPS/front.xhtml").unwrap(),
            ["OEBPS/styles/book.css"]
        );
    }

    #[test]
    fn supplies_intrinsic_dimensions_for_xhtml_raster_images() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ];
        let mut assets = AssetStore::default();
        assets.insert("OEBPS/image.png", Some("image/png".into()), png);
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="image.png" alt="Image"/></body></html>"#;
        let fragment = prepare_xhtml_fragment(source, "OEBPS/chapter.xhtml", &assets).unwrap();
        assert!(fragment.body.contains("src=\"OEBPS/image.png\""));
        assert!(fragment.body.contains("width=\"2\""));
        assert!(fragment.body.contains("height=\"3\""));
        assert!(fragment.body.contains("width:2px;height:3px"));
        assert_eq!(
            rewrite_css_urls(
                "OEBPS/styles/book.css",
                "figure{background:url('../images/paper.png')}"
            ),
            "figure{background:url('OEBPS/images/paper.png')}"
        );
    }

    #[test]
    fn paged_image_fit_preserves_ratio_and_existing_inline_style() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x01, 0x90, 0x00, 0x00, 0x03, 0x20, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ];
        let mut assets = AssetStore::default();
        assets.insert("OEBPS/large.png", Some("image/png".into()), png);
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><div role="figure" style="text-align:center"><img src="large.png" width="400" height="800"/></div></body></html>"#;
        let fragment = prepare_xhtml_fragment_for_layout(
            source,
            "OEBPS/chapter.xhtml",
            &assets,
            XhtmlImageFit {
                max_width_px: 120,
                max_height_px: 200,
            },
        )
        .unwrap();
        assert!(fragment.body.contains("class=\"pj-image-page-break\""));
        let marker = fragment.body.find("pj-image-page-break").unwrap();
        let figure = fragment.body.find("<div role=\"figure\"").unwrap();
        assert!(marker < figure);
        assert_eq!(fragment.body.matches("pj-image-page-break").count(), 1);
        assert!(fragment.body.contains("style=\"text-align:center\""));
        assert!(fragment.body.contains("width=\"100\" height=\"200\""));
        assert!(fragment.body.contains("width:100px;height:200px"));
    }

    #[test]
    fn paged_image_fit_does_not_force_small_images_to_a_new_page() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x64, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ];
        let mut assets = AssetStore::default();
        assets.insert("OEBPS/drop.png", Some("image/png".into()), png);
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><figure><img src="drop.png"/></figure></body></html>"#;
        let fragment = prepare_xhtml_fragment_for_layout(
            source,
            "OEBPS/chapter.xhtml",
            &assets,
            XhtmlImageFit {
                max_width_px: 120,
                max_height_px: 200,
            },
        )
        .unwrap();
        assert!(!fragment.body.contains("pj-image-page-break"));
        assert!(fragment.body.contains("width=\"100\" height=\"100\""));
    }

    #[test]
    fn publisher_layout_adapts_author_declared_image_drop_caps() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x8b, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ];
        let mut assets = AssetStore::default();
        assets.insert("OEBPS/initial.png", Some("image/png".into()), png);
        assets.insert(
            "OEBPS/book.css",
            Some("text/css".into()),
            br"img.ornamental-initial { float: left; margin-right: .5em }
                p.ornamental-initial::first-letter { visibility: hidden; color: transparent }"
                .to_vec(),
        );
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="book.css"/></head><body><div class="initial-box"><img class="ornamental-initial" src="initial.png" alt=""/></div><p class="first ornamental-initial">“MY dear fellow,” said Holmes.</p><p>Following paragraph.</p></body></html>"#;
        let fragment = prepare_xhtml_fragment_for_layout(
            source,
            "OEBPS/chapter.xhtml",
            &assets,
            XhtmlImageFit {
                max_width_px: 400,
                max_height_px: 500,
            },
        )
        .unwrap();
        let document = Html::parse_fragment(&fragment.body);
        let wrapper = Selector::parse("div.pj-drop-cap-fallback").unwrap();
        let image = Selector::parse(".pj-drop-cap-fallback > img.pj-drop-cap-image").unwrap();
        let paragraph = Selector::parse(".pj-drop-cap-fallback + p.pj-drop-cap-text").unwrap();
        assert_eq!(document.select(&wrapper).count(), 1);
        assert_eq!(
            document.select(&image).next().unwrap().attr("alt"),
            Some("M")
        );
        let image = document.select(&image).next().unwrap();
        assert_eq!(image.attr("width"), Some("72"));
        assert_eq!(image.attr("height"), Some("100"));
        let paragraph = document.select(&paragraph).next().unwrap();
        assert_eq!(
            paragraph.text().collect::<String>(),
            "“y dear fellow,” said Holmes."
        );
        assert_eq!(paragraph.attr("class"), Some("first pj-drop-cap-text"));
        assert!(fragment.body.contains("Following paragraph."));
    }

    #[test]
    fn publisher_drop_cap_returns_long_paragraphs_to_full_measure() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x64, 0x08, 0x02, 0x00, 0x00,
            0x00,
        ];
        let mut assets = AssetStore::default();
        assets.insert("OEBPS/initial.png", Some("image/png".into()), png);
        assets.insert(
            "OEBPS/book.css",
            Some("text/css".into()),
            b"img.initial { float:left } p.initial::first-letter { visibility:hidden }".to_vec(),
        );
        let words = (0..120)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let source = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="book.css"/></head><body><div><img class="initial" src="initial.png" alt=""/></div><p id="opening" class="initial">TO <em>Sherlock</em> Holmes {words}</p></body></html>"#
        );
        let fragment = prepare_xhtml_fragment_for_layout(
            &source,
            "OEBPS/chapter.xhtml",
            &assets,
            XhtmlImageFit {
                max_width_px: 400,
                max_height_px: 500,
            },
        )
        .unwrap();
        let document = Html::parse_fragment(&fragment.body);
        let opening = document
            .select(&Selector::parse("p.pj-drop-cap-text").unwrap())
            .next()
            .unwrap_or_else(|| panic!("missing opening in {}", fragment.body));
        let continuation = document
            .select(&Selector::parse("p.pj-drop-cap-continuation").unwrap())
            .next()
            .unwrap_or_else(|| panic!("missing continuation in {}", fragment.body));
        assert!(
            opening
                .text()
                .collect::<String>()
                .starts_with("o Sherlock Holmes")
        );
        assert!(opening.text().collect::<String>().len() < words.len());
        assert!(continuation.text().collect::<String>().starts_with("word"));
        assert_eq!(opening.attr("id"), Some("opening"));
        assert_eq!(continuation.attr("id"), None);
    }

    #[test]
    fn publisher_drop_cap_does_not_lowercase_the_next_word() {
        let mut document = Html::parse_fragment("<p>I HAD scarcely arrived.</p>");
        let paragraph = document
            .select(&Selector::parse("p").unwrap())
            .next()
            .unwrap()
            .id();
        assert_eq!(
            remove_first_alphabetic_text(&mut document, paragraph),
            Some('I')
        );
        let paragraph = document
            .select(&Selector::parse("p").unwrap())
            .next()
            .unwrap();
        assert_eq!(
            paragraph.text().collect::<String>(),
            " HAD scarcely arrived."
        );
    }

    #[test]
    fn ordinary_leading_images_are_not_treated_as_drop_caps() {
        let mut assets = AssetStore::default();
        assets.insert(
            "OEBPS/book.css",
            Some("text/css".into()),
            b"img.ornament { display: block }".to_vec(),
        );
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="book.css"/></head><body><div class="ornament-box"><img class="ornament" src="ornament.png" alt="Decoration"/></div><p class="first">Opening text.</p></body></html>"#;
        let fragment = prepare_xhtml_fragment_for_layout(
            source,
            "OEBPS/chapter.xhtml",
            &assets,
            XhtmlImageFit {
                max_width_px: 400,
                max_height_px: 500,
            },
        )
        .unwrap();
        assert!(!fragment.body.contains("pj-drop-cap"));
        assert!(fragment.body.contains("Opening text."));
    }

    #[cfg(feature = "publisher")]
    #[test]
    fn publisher_drop_cap_fallback_keeps_the_ornament_in_the_pdf() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92,
            0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let mut resources = AssetStore::default();
        resources.insert("OEBPS/initial.png", Some("image/png".into()), png);
        resources.insert(
            "OEBPS/book.css",
            Some("text/css".into()),
            b"img.initial { float:left } p.initial::first-letter { visibility:hidden }".to_vec(),
        );
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="book.css"/></head><body><div><img class="initial" src="initial.png" alt=""/></div><p class="initial">Opening words remain visible.</p></body></html>"#;
        let fragment = prepare_xhtml_fragment_for_layout(
            source,
            "OEBPS/chapter.xhtml",
            &resources,
            XhtmlImageFit {
                max_width_px: 400,
                max_height_px: 500,
            },
        )
        .unwrap();
        let bundle = HtmlBundle {
            html: format!(
                "<html><head><style>{PUBLISHER_COMPATIBILITY_CSS}</style></head><body>{}</body></html>",
                fragment.body
            ),
            base: String::new(),
            profile: HtmlProfile::Epub,
            stylesheets: Vec::new(),
        };
        let rendered = FulgurLayoutEngine
            .render(
                &bundle,
                &resources,
                &HtmlLayoutOptions {
                    width_mm: 100.0,
                    height_mm: 140.0,
                    margin_top_mm: 10.0,
                    margin_right_mm: 10.0,
                    margin_bottom_mm: 10.0,
                    margin_left_mm: 10.0,
                    experimental_fixed_layout: false,
                },
            )
            .unwrap();
        let pdf = lopdf::Document::load_mem(&rendered.pdf).unwrap();
        let image_count = pdf
            .objects
            .values()
            .filter(|object| {
                let lopdf::Object::Stream(stream) = object else {
                    return false;
                };
                stream
                    .dict
                    .get(b"Subtype")
                    .ok()
                    .and_then(|value| value.as_name().ok())
                    == Some(b"Image".as_slice())
            })
            .count();
        assert_eq!(image_count, 1);
    }

    #[cfg(feature = "publisher")]
    #[test]
    fn fulgur_fixture_renders_offline_pdf() {
        let bundle = HtmlBundle {
            html: "<html><head><style>h1{break-before:right}</style></head><body><h1>Chapter</h1><p>Publisher styled text.</p></body></html>".into(),
            base: "book.xhtml".into(),
            profile: HtmlProfile::Generic,
            stylesheets: Vec::new(),
        };
        let rendered = FulgurLayoutEngine
            .render(
                &bundle,
                &AssetStore::default(),
                &HtmlLayoutOptions {
                    width_mm: 148.0,
                    height_mm: 210.0,
                    margin_top_mm: 15.0,
                    margin_right_mm: 15.0,
                    margin_bottom_mm: 15.0,
                    margin_left_mm: 15.0,
                    experimental_fixed_layout: false,
                },
            )
            .unwrap();
        assert!(rendered.pdf.starts_with(b"%PDF"));
    }

    #[cfg(feature = "publisher")]
    #[test]
    fn print_junk_geometry_overrides_publisher_page_geometry() {
        let bundle = HtmlBundle {
            html: "<html><head><style>@page{size:300mm 300mm;margin:0}</style></head><body><p>Text</p></body></html>".into(),
            base: "book.xhtml".into(),
            profile: HtmlProfile::Epub,
            stylesheets: Vec::new(),
        };
        let rendered = FulgurLayoutEngine
            .render(
                &bundle,
                &AssetStore::default(),
                &HtmlLayoutOptions {
                    width_mm: 100.0,
                    height_mm: 140.0,
                    margin_top_mm: 10.0,
                    margin_right_mm: 12.0,
                    margin_bottom_mm: 14.0,
                    margin_left_mm: 16.0,
                    experimental_fixed_layout: false,
                },
            )
            .unwrap();
        let document = lopdf::Document::load_mem(&rendered.pdf).unwrap();
        let geometry = pdf_geometry::analyze_document(&document).unwrap();
        assert!((geometry[0].media_box.width().mm() - 100.0).abs() < 0.01);
        assert!((geometry[0].media_box.height().mm() - 140.0).abs() < 0.01);
    }

    #[cfg(feature = "publisher")]
    #[test]
    fn selected_content_width_is_used_before_text_pagination() {
        let text = std::iter::repeat_n("publisher text wraps to the selected trim", 500)
            .collect::<Vec<_>>()
            .join(" ");
        let bundle = HtmlBundle {
            html: format!(
                "<html><head><style>p{{font-size:12pt;margin:0}}</style></head><body><section><p>{text}</p></section></body></html>"
            ),
            base: "book.xhtml".into(),
            profile: HtmlProfile::Epub,
            stylesheets: Vec::new(),
        };
        let render = |width_mm| {
            FulgurLayoutEngine
                .render(
                    &bundle,
                    &AssetStore::default(),
                    &HtmlLayoutOptions {
                        width_mm,
                        height_mm: 140.0,
                        margin_top_mm: 10.0,
                        margin_right_mm: 10.0,
                        margin_bottom_mm: 10.0,
                        margin_left_mm: 10.0,
                        experimental_fixed_layout: false,
                    },
                )
                .unwrap()
                .pdf
        };
        let narrow_pages = lopdf::Document::load_mem(&render(90.0))
            .unwrap()
            .get_pages()
            .len();
        let wide_pages = lopdf::Document::load_mem(&render(180.0))
            .unwrap()
            .get_pages()
            .len();
        assert!(narrow_pages > wide_pages);
    }

    #[cfg(feature = "publisher")]
    #[test]
    fn fulgur_resolves_package_qualified_image_names() {
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92,
            0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let mut resources = AssetStore::default();
        resources.insert("OEBPS/image.png", Some("image/png".into()), png);
        let bundle = HtmlBundle {
            html: "<html><body><img src=\"OEBPS/image.png\" style=\"width:100px;height:100px\"></body></html>".into(),
            base: String::new(),
            profile: HtmlProfile::Epub,
            stylesheets: Vec::new(),
        };
        let rendered = FulgurLayoutEngine
            .render(
                &bundle,
                &resources,
                &HtmlLayoutOptions {
                    width_mm: 100.0,
                    height_mm: 140.0,
                    margin_top_mm: 10.0,
                    margin_right_mm: 10.0,
                    margin_bottom_mm: 10.0,
                    margin_left_mm: 10.0,
                    experimental_fixed_layout: false,
                },
            )
            .unwrap();
        let without_image = FulgurLayoutEngine
            .render(
                &bundle,
                &AssetStore::default(),
                &HtmlLayoutOptions {
                    width_mm: 100.0,
                    height_mm: 140.0,
                    margin_top_mm: 10.0,
                    margin_right_mm: 10.0,
                    margin_bottom_mm: 10.0,
                    margin_left_mm: 10.0,
                    experimental_fixed_layout: false,
                },
            )
            .unwrap();
        assert!(rendered.pdf.len() > without_image.pdf.len());
    }
}
