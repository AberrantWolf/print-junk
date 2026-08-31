//! One owner for structural edit policy. Source formatting stays in adapters.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Block, ContentItem, GeneratedContent, Inline, InsertionPoint, LayoutIntent, PageStart,
    Publication, PublicationEdit, PublicationEditPlan, ResolutionFinding, ResolvedPublicationEdits,
    SectionIndex, StructureId,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSection {
    pub id: StructureId,
    pub included: bool,
    pub title: Option<String>,
    pub level: Option<u8>,
    pub page_start: Option<Option<PageStart>>,
}

pub fn resolve_publication_edits(
    source: &Publication,
    edits: &PublicationEditPlan,
) -> ResolvedPublicationEdits {
    let index = SectionIndex::build(source);
    let mut findings = Vec::new();
    let mut unresolved = Vec::new();
    let mut seen = BTreeSet::new();
    for node in &index.nodes {
        if !seen.insert(node.id.clone()) {
            findings.push(ResolutionFinding {
                edit_index: 0,
                code: "duplicate-source-structure-id".into(),
                message: format!(
                    "Duplicate source structure ID {}; repair the source before production output",
                    node.id
                ),
            });
        }
    }
    let mut resolved = PublicationEditPlan {
        revision: edits.revision,
        operations: Vec::new(),
    };
    let mut generated_ids = BTreeMap::new();
    for (edit_index, operation) in edits.operations.iter().enumerate() {
        let mut operation = operation.clone();
        let mut targets = Vec::new();
        match &mut operation {
            PublicationEdit::SetIncluded { target, .. }
            | PublicationEdit::SetPageStart { target, .. }
            | PublicationEdit::SetTitle { target, .. }
            | PublicationEdit::SetLevel { target, .. } => targets.push(target),
            PublicationEdit::Insert { point, .. } => match point {
                InsertionPoint::Before { target } | InsertionPoint::After { target } => {
                    targets.push(target);
                }
                InsertionPoint::Beginning | InsertionPoint::End => {}
            },
            PublicationEdit::ReplaceRange { range, .. } => {
                targets.push(&mut range.start);
                targets.push(&mut range.end);
            }
        }
        let mut valid = true;
        for target in targets {
            if let Some(canonical) = generated_ids
                .get(&target.0)
                .cloned()
                .or_else(|| index.resolve(target))
            {
                *target = canonical;
            } else {
                valid = false;
                findings.push(ResolutionFinding {
                    edit_index,
                    code: "unresolved-structure-edit".into(),
                    message: format!(
                        "Structure ID {target} is missing or ambiguous; review this stored edit"
                    ),
                });
            }
        }
        if !valid {
            unresolved.push(edits.operations[edit_index].clone());
            continue;
        }
        if let PublicationEdit::Insert { id, .. } | PublicationEdit::ReplaceRange { id, .. } =
            &mut operation
        {
            let canonical = if id.0.starts_with("generated/") {
                id.clone()
            } else {
                StructureId::generated(&id.0)
            };
            if !seen.insert(canonical.clone()) {
                findings.push(ResolutionFinding {
                    edit_index,
                    code: "duplicate-generated-structure-id".into(),
                    message: format!(
                        "Generated structure ID {id} is repeated; review this stored edit"
                    ),
                });
                unresolved.push(edits.operations[edit_index].clone());
                continue;
            }
            generated_ids.insert(id.0.clone(), canonical.clone());
            generated_ids.insert(canonical.0.clone(), canonical.clone());
            *id = canonical;
        }
        resolved.operations.push(operation.clone());
        if let PublicationEdit::SetIncluded {
            target,
            included: true,
        } = &operation
        {
            for parent in index.ancestors(target) {
                resolved.operations.push(PublicationEdit::SetIncluded {
                    target: parent,
                    included: true,
                });
            }
        }
    }
    let mut sections = BTreeMap::new();
    let mut publication = source.clone();
    let mut generated = Vec::new();
    let source_ids: Vec<_> = source
        .reading_order
        .iter()
        .map(|item| StructureId::reading_item(&item.id))
        .collect();
    let mut removed_items = BTreeSet::new();
    for operation in &resolved.operations {
        match operation {
            PublicationEdit::Insert { id, point, content } => {
                let position = match point {
                    InsertionPoint::Beginning => Some(0),
                    InsertionPoint::End => Some(source_ids.len()),
                    InsertionPoint::Before { target } => {
                        source_ids.iter().position(|id| id == target)
                    }
                    InsertionPoint::After { target } => source_ids
                        .iter()
                        .position(|id| id == target)
                        .map(|position| position + 1),
                };
                if let Some(position) = position {
                    generated.push((position, generated_item(id, content, source)));
                } else {
                    findings.push(ResolutionFinding { edit_index: 0, code: "unsupported-section-insertion".into(), message: format!("Insertion of {id} inside a source item needs a source-range adapter; it cannot be silently moved to a file boundary") });
                    unresolved.push(operation.clone());
                }
            }
            PublicationEdit::ReplaceRange { id, range, content } => {
                let start = source_ids.iter().position(|id| id == &range.start);
                let end = source_ids.iter().position(|id| id == &range.end);
                if let (Some(start), Some(end)) = (start, end) {
                    removed_items
                        .extend(source_ids[start.min(end)..=start.max(end)].iter().cloned());
                    generated.push((start.min(end), generated_item(id, content, source)));
                } else {
                    findings.push(ResolutionFinding { edit_index: 0, code: "unsupported-section-replacement".into(), message: format!("Replacement {id} crosses section boundaries inside source items and requires review") });
                    unresolved.push(operation.clone());
                }
            }
            _ => {}
        }
    }
    let included = |id: &StructureId| {
        resolved.included(id)
            && index.ancestors(id).all(|parent| resolved.included(&parent))
            && !removed_items.contains(id)
    };
    for item in &mut publication.reading_order {
        let item_id = StructureId::reading_item(&item.id);
        let mut annotations = BTreeMap::new();
        collect_sections(
            &item.blocks,
            &item.id,
            &resolved,
            &included,
            &mut annotations,
        );
        let mut current = included(&item_id);
        apply_blocks(&mut item.blocks, &annotations, &mut current);
        if let Some(title) = resolved.title_override(&item_id) {
            item.title = Some(title.to_owned());
        }
        if let Some(start) = resolved.page_start(&item_id) {
            item.page_start = start;
        }
        sections.insert(item.id.clone(), annotations);
    }
    let mut effective_items = Vec::new();
    for (position, item) in publication.reading_order.drain(..).enumerate() {
        for (_, generated_item) in generated.iter().filter(|(slot, _)| *slot == position) {
            if resolved.included(&StructureId::new(&generated_item.id)) {
                effective_items.push(generated_item.clone());
            }
        }
        if included(&StructureId::reading_item(&item.id)) {
            effective_items.push(item);
        }
    }
    for (_, item) in generated
        .into_iter()
        .filter(|(slot, _)| *slot == source_ids.len())
    {
        if resolved.included(&StructureId::new(&item.id)) {
            effective_items.push(item);
        }
    }
    publication.reading_order = effective_items;
    let inclusion = index
        .nodes
        .iter()
        .map(|node| (node.id.clone(), included(&node.id)))
        .collect();
    ResolvedPublicationEdits {
        source_fingerprint: source.content_fingerprint(),
        publication,
        index,
        findings,
        unresolved,
        sections,
        edits: resolved,
        inclusion,
    }
}

fn collect_sections(
    blocks: &[Block],
    source_id: &str,
    edits: &PublicationEditPlan,
    included: &impl Fn(&StructureId) -> bool,
    output: &mut BTreeMap<String, ResolvedSection>,
) {
    for block in blocks {
        match block {
            Block::Heading { id, .. } => {
                let qualified = StructureId::section(source_id, id);
                let level = edits.operations.iter().rev().find_map(|edit| match edit {
                    PublicationEdit::SetLevel { target, level } if target == &qualified => {
                        Some((*level).clamp(1, 6))
                    }
                    _ => None,
                });
                output.insert(
                    id.clone(),
                    ResolvedSection {
                        id: qualified.clone(),
                        included: included(&qualified),
                        title: edits.title_override(&qualified).map(str::to_owned),
                        level,
                        page_start: edits.page_start(&qualified),
                    },
                );
            }
            Block::Quote { blocks } => collect_sections(blocks, source_id, edits, included, output),
            Block::List { items, .. } => {
                for blocks in items {
                    collect_sections(blocks, source_id, edits, included, output);
                }
            }
            _ => {}
        }
    }
}

fn apply_blocks(
    blocks: &mut Vec<Block>,
    sections: &BTreeMap<String, ResolvedSection>,
    current: &mut bool,
) {
    blocks.retain_mut(|block| match block {
        Block::Heading {
            id,
            level,
            content,
            page_start,
        } => {
            if let Some(section) = sections.get(id) {
                *current = section.included;
                if let Some(title) = &section.title {
                    *content = vec![Inline::Text(title.clone())];
                }
                if let Some(value) = section.level {
                    *level = value;
                }
                if let Some(value) = section.page_start {
                    *page_start = value;
                }
            }
            *current
        }
        Block::Quote { blocks } => {
            apply_blocks(blocks, sections, current);
            !blocks.is_empty()
        }
        Block::List { items, .. } => {
            for blocks in &mut *items {
                apply_blocks(blocks, sections, current);
            }
            items.retain(|blocks| !blocks.is_empty());
            !items.is_empty()
        }
        _ => *current,
    });
}

fn generated_item(
    id: &StructureId,
    content: &GeneratedContent,
    source: &Publication,
) -> ContentItem {
    let (title, page_start, blocks) = match content {
        GeneratedContent::Contents(options) => (
            Some(options.title.clone()),
            Some(PageStart::Next),
            vec![Block::Code {
                language: Some("pj-contents-depth".into()),
                text: options.depth.to_string(),
            }],
        ),
        GeneratedContent::TitlePage(options) => {
            let title = options
                .title
                .clone()
                .or_else(|| source.metadata.title.clone())
                .unwrap_or_else(|| "Untitled".into());
            let creators = if options.creators.is_empty() {
                &source.metadata.creators
            } else {
                &options.creators
            };
            let mut blocks = vec![Block::Heading {
                id: format!("{}-title", id.0),
                level: 1,
                content: vec![Inline::Text(title.clone())],
                page_start: None,
            }];
            if let Some(subtitle) = &options.subtitle {
                blocks.push(Block::Paragraph {
                    content: vec![Inline::Text(subtitle.clone())],
                });
            }
            if !creators.is_empty() {
                blocks.push(Block::Paragraph {
                    content: vec![Inline::Text(creators.join(", "))],
                });
            }
            (Some(title), Some(PageStart::Next), blocks)
        }
        GeneratedContent::IntentionalBlank => (
            Some("Intentional blank".into()),
            Some(PageStart::Next),
            Vec::new(),
        ),
        GeneratedContent::PageBreak(start) => (Some("Page break".into()), Some(*start), Vec::new()),
    };
    ContentItem {
        id: id.0.clone(),
        title,
        href: String::new(),
        media_type: "application/x-print-junk-generated".into(),
        layout: LayoutIntent::Reflowable,
        page_start,
        fixed_class: None,
        viewport: None,
        page_side: None,
        generated: Some(content.clone()),
        blocks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heading(id: &str, level: u8) -> Block {
        Block::Heading {
            id: id.into(),
            level,
            content: vec![Inline::Text(id.into())],
            page_start: None,
        }
    }

    fn paragraph(text: &str) -> Block {
        Block::Paragraph {
            content: vec![Inline::Text(text.into())],
        }
    }

    fn source() -> Publication {
        Publication {
            reading_order: vec![ContentItem {
                id: "source".into(),
                title: None,
                href: "source.xhtml".into(),
                media_type: "application/xhtml+xml".into(),
                layout: LayoutIntent::Reflowable,
                page_start: None,
                fixed_class: None,
                viewport: None,
                page_side: None,
                generated: None,
                blocks: vec![
                    heading("a", 1),
                    paragraph("a-body"),
                    heading("child", 2),
                    paragraph("child-body"),
                    heading("b", 1),
                    paragraph("b-body"),
                ],
            }],
            ..Publication::default()
        }
    }

    #[test]
    fn complete_source_range_survives_renaming_and_restyling() {
        let source = source();
        let mut edits = PublicationEditPlan::default();
        edits.push(PublicationEdit::SetTitle {
            target: StructureId::section("source", "a"),
            title: "Renamed".into(),
        });
        edits.push(PublicationEdit::SetLevel {
            target: StructureId::section("source", "a"),
            level: 6,
        });
        edits.push(PublicationEdit::SetIncluded {
            target: StructureId::section("source", "a"),
            included: false,
        });
        let resolved = resolve_publication_edits(&source, &edits);
        assert!(resolved.findings.is_empty());
        assert_eq!(
            resolved.index.ranges[&StructureId::section("source", "a")].blocks,
            0..4
        );
        assert_eq!(
            resolved.publication.reading_order[0].blocks,
            vec![heading("b", 1), paragraph("b-body")]
        );
        assert_eq!(source.reading_order[0].blocks.len(), 6);
    }

    #[test]
    fn duplicate_cross_file_heading_ids_require_qualified_edits() {
        let mut source = source();
        let mut second = source.reading_order[0].clone();
        second.id = "second".into();
        second.href = "second.xhtml".into();
        source.reading_order.push(second);
        let mut edits = PublicationEditPlan::default();
        edits.push(PublicationEdit::SetIncluded {
            target: StructureId::new("a"),
            included: false,
        });
        let unresolved = resolve_publication_edits(&source, &edits);
        assert_eq!(unresolved.unresolved, edits.operations);
        assert_eq!(unresolved.findings[0].code, "unresolved-structure-edit");
        edits.operations.clear();
        edits.push(PublicationEdit::SetIncluded {
            target: StructureId::section("second", "a"),
            included: false,
        });
        let resolved = resolve_publication_edits(&source, &edits);
        assert!(resolved.findings.is_empty());
        assert_eq!(resolved.publication.reading_order[0].blocks.len(), 6);
        assert_eq!(resolved.publication.reading_order[1].blocks.len(), 2);
    }

    #[test]
    fn duplicate_source_ids_cannot_create_cyclic_ancestry() {
        let mut source = source();
        source.reading_order[0].blocks.insert(1, heading("a", 2));
        let resolved = resolve_publication_edits(&source, &PublicationEditPlan::default());
        assert!(
            resolved
                .findings
                .iter()
                .any(|finding| finding.code == "duplicate-source-structure-id")
        );
        assert!(
            resolved
                .index
                .ancestors(&StructureId::section("source", "a"))
                .count()
                <= 2
        );
    }

    #[test]
    fn generated_inclusion_and_equal_position_order_are_resolved_once() {
        let mut edits = PublicationEditPlan::default();
        for id in ["first", "second", "hidden"] {
            edits.push(PublicationEdit::Insert {
                id: StructureId::new(id),
                point: InsertionPoint::Beginning,
                content: GeneratedContent::IntentionalBlank,
            });
        }
        edits.push(PublicationEdit::SetIncluded {
            target: StructureId::new("hidden"),
            included: false,
        });
        let resolved = resolve_publication_edits(&source(), &edits);
        assert!(resolved.findings.is_empty());
        assert_eq!(
            resolved
                .publication
                .reading_order
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["generated/first", "generated/second", "source"]
        );
    }
}
