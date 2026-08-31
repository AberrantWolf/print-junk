//! Applies source-neutral decisions without deriving another section tree.

use std::collections::{BTreeMap, BTreeSet};

use ego_tree::NodeId;
use html5ever::{Attribute, QualName, local_name, ns};
use pj_document::{ResolvedSection, StructureId};
use scraper::{Html, node::Node};

use crate::HtmlError;

pub fn apply_resolved_sections(
    html: &str,
    source_id: &str,
    sections: &BTreeMap<String, ResolvedSection>,
) -> Result<String, HtmlError> {
    let mut document = Html::parse_fragment(html);
    let root = document.tree.root().id();
    let mut state = ApplyState {
        sections,
        included: true,
        heading_index: 0,
        seen: BTreeSet::new(),
    };
    apply_node(&mut document, root, &mut state)?;
    if let Some(missing) = sections.keys().find(|id| !state.seen.contains(*id)) {
        return Err(HtmlError::Layout(format!(
            "Resolved section {missing} is absent from its source HTML; regenerate the source index"
        )));
    }
    qualify_destinations(&mut document, source_id)?;
    Ok(document.root_element().inner_html())
}

/// Preserve authored IDs (and therefore publisher CSS selectors), but give
/// merged links source-qualified destinations so another file's identical ID
/// cannot hijack the link. Empty aliases stay inside the owning element when
/// possible, so a heading's page-start rule also moves its destination.
fn qualify_destinations(document: &mut Html, source_id: &str) -> Result<(), HtmlError> {
    let nodes: Vec<_> = document
        .tree
        .root()
        .descendants()
        .map(|node| node.id())
        .collect();
    let mut destinations = BTreeMap::new();
    for id in &nodes {
        let Some(element) = document
            .tree
            .get(*id)
            .and_then(|node| node.value().as_element())
        else {
            continue;
        };
        let Some(local) = element.attr("id") else {
            continue;
        };
        let qualified = StructureId::section(source_id, local).0;
        if destinations
            .insert(local.to_owned(), qualified.clone())
            .is_some()
        {
            return Err(HtmlError::Layout(format!(
                "Duplicate destination ID {local} in source {source_id}"
            )));
        }
        let void = matches!(
            element.name(),
            "img" | "br" | "hr" | "input" | "source" | "wbr" | "svg"
        );
        let alias = Node::Element(scraper::node::Element::new(
            QualName::new(None, ns!(html), local_name!("span")),
            vec![Attribute {
                name: QualName::new(None, ns!(), local_name!("id")),
                value: qualified.into(),
            }],
        ));
        let mut node = document.tree.get_mut(*id).expect("existing source node");
        if void {
            node.insert_before(alias);
        } else {
            node.prepend(alias);
        }
    }
    for id in nodes {
        let Some(mut node) = document.tree.get_mut(id) else {
            continue;
        };
        let Node::Element(element) = node.value() else {
            continue;
        };
        if let Some((_, href)) = element
            .attrs
            .iter_mut()
            .find(|(name, _)| name.local.as_ref() == "href")
            && let Some(qualified) = href
                .strip_prefix('#')
                .and_then(|local| destinations.get(local))
        {
            *href = format!("#{qualified}").into();
        }
    }
    Ok(())
}

struct ApplyState<'a> {
    sections: &'a BTreeMap<String, ResolvedSection>,
    included: bool,
    heading_index: usize,
    seen: BTreeSet<String>,
}

fn apply_node(
    document: &mut Html,
    id: NodeId,
    state: &mut ApplyState<'_>,
) -> Result<(), HtmlError> {
    let Some(node) = document.tree.get(id) else {
        return Ok(());
    };
    let heading = node
        .value()
        .as_element()
        .filter(|element| matches!(element.name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"));
    if let Some(heading) = heading {
        state.heading_index += 1;
        let local_id = heading
            .attr("id")
            .map_or_else(|| format!("section-{}", state.heading_index), str::to_owned);
        if let Some(section) = state.sections.get(&local_id) {
            if !state.seen.insert(local_id.clone()) {
                return Err(HtmlError::Layout(format!(
                    "Duplicate source heading ID {local_id}"
                )));
            }
            state.included = section.included;
            if !section.included {
                document.tree.get_mut(id).expect("existing node").detach();
                return Ok(());
            }
            let children: Vec<_> = node.children().map(|node| node.id()).collect();
            if let Some(title) = &section.title {
                for child in children {
                    document
                        .tree
                        .get_mut(child)
                        .expect("existing child")
                        .detach();
                }
                document
                    .tree
                    .get_mut(id)
                    .expect("existing heading")
                    .append(Node::Text(scraper::node::Text {
                        text: title.clone().into(),
                    }));
            }
            let mut node = document.tree.get_mut(id).expect("existing heading");
            if let Node::Element(element) = node.value() {
                if element.attr("id").is_none() {
                    element.attrs.push((
                        QualName::new(None, ns!(), local_name!("id")),
                        local_id.into(),
                    ));
                }
                if let Some(level) = section.level {
                    element.name.local = format!("h{level}").into();
                }
                if let Some(start) = section.page_start {
                    let value = start
                        .and_then(pj_document::PageStart::css_break_before)
                        .unwrap_or("auto");
                    let style = format!(
                        "{};break-before:{value} !important",
                        element.attr("style").unwrap_or_default()
                    );
                    element
                        .attrs
                        .retain(|(name, _)| name.local.as_ref() != "style");
                    element.attrs.push((
                        QualName::new(None, ns!(), local_name!("style")),
                        style.into(),
                    ));
                }
            }
            return Ok(());
        }
    }
    let children: Vec<_> = node.children().map(|child| child.id()).collect();
    if children.is_empty() {
        if !state.included {
            document.tree.get_mut(id).expect("existing node").detach();
        }
        return Ok(());
    }
    for child in children {
        apply_node(document, child, state)?;
    }
    if document
        .tree
        .get(id)
        .is_some_and(|node| !node.has_children())
        && !state.included
    {
        document.tree.get_mut(id).expect("existing node").detach();
    }
    Ok(())
}
