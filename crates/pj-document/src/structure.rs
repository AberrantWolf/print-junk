use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Block, Inline, PageStart, Publication};

/// Stable identifier for a publication item, section, or generated node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StructureId(pub String);

impl StructureId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn reading_item(source_id: &str) -> Self {
        Self(format!("item/{}", escape_id(source_id)))
    }

    pub fn section(source_id: &str, local_id: &str) -> Self {
        Self(format!(
            "section/{}/{}",
            escape_id(source_id),
            escape_id(local_id)
        ))
    }

    pub fn generated(local_id: &str) -> Self {
        Self(format!("generated/{}", escape_id(local_id)))
    }
}

fn escape_id(value: &str) -> String {
    value.replace('%', "%25").replace('/', "%2F")
}

impl fmt::Display for StructureId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<&str> for StructureId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for StructureId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StructureKind {
    ReadingOrderItem,
    Section,
    Generated,
}

/// One row in the source-neutral publication gathering map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureNode {
    pub id: StructureId,
    pub parent: Option<StructureId>,
    pub kind: StructureKind,
    pub level: u8,
    pub title: String,
    pub source: Option<String>,
    pub page_start: Option<PageStart>,
}

/// Source-backed index used by every publication renderer. Section IDs are
/// qualified by their owning reading-order item, so identical heading IDs in
/// separate EPUB files cannot alias one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionIndex {
    pub nodes: Vec<StructureNode>,
    pub ranges: BTreeMap<StructureId, SectionSourceRange>,
    aliases: BTreeMap<String, Option<StructureId>>,
    parents: BTreeMap<StructureId, StructureId>,
}

/// Half-open range in the owning source item's depth-first logical blocks.
/// Containers preserve their formatting; heading levels are read from the
/// original source, never from edited display levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionSourceRange {
    pub item_index: usize,
    pub blocks: std::ops::Range<usize>,
}

impl SectionIndex {
    pub fn build(publication: &Publication) -> Self {
        let nodes = publication_structure(publication);
        let mut aliases = BTreeMap::<String, Option<StructureId>>::new();
        let mut parents = BTreeMap::new();
        let mut ranges = BTreeMap::new();
        for (item_index, item) in publication.reading_order.iter().enumerate() {
            let blocks = source_blocks(&item.blocks);
            ranges.insert(
                StructureId::reading_item(&item.id),
                SectionSourceRange {
                    item_index,
                    blocks: 0..blocks.len(),
                },
            );
            for (start, block) in blocks.iter().enumerate() {
                let Block::Heading { id, level, .. } = block else {
                    continue;
                };
                let end = blocks
                    .iter()
                    .enumerate()
                    .skip(start + 1)
                    .find_map(|(position, block)| match block {
                        Block::Heading { level: next, .. } if next <= level => Some(position),
                        _ => None,
                    })
                    .unwrap_or(blocks.len());
                ranges.insert(
                    StructureId::section(&item.id, id),
                    SectionSourceRange {
                        item_index,
                        blocks: start..end,
                    },
                );
            }
        }
        for node in &nodes {
            if let Some(parent) = &node.parent {
                parents.insert(node.id.clone(), parent.clone());
            }
            let raw = node
                .source
                .as_deref()
                .filter(|_| node.kind == StructureKind::ReadingOrderItem)
                .and_then(|_| node.id.0.strip_prefix("item/"))
                .or_else(|| node.id.0.rsplit('/').next())
                .unwrap_or(&node.id.0)
                .replace("%2F", "/")
                .replace("%25", "%");
            aliases
                .entry(raw)
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some(node.id.clone()));
            aliases
                .entry(node.id.0.clone())
                .or_insert_with(|| Some(node.id.clone()));
        }
        Self {
            nodes,
            ranges,
            aliases,
            parents,
        }
    }

    /// Resolve a stored legacy bare ID only when it has exactly one owner.
    pub fn resolve(&self, id: &StructureId) -> Option<StructureId> {
        self.aliases.get(&id.0).and_then(Clone::clone)
    }

    pub fn ancestors(&self, id: &StructureId) -> impl Iterator<Item = StructureId> + '_ {
        let mut next = self.parents.get(id).cloned();
        let mut visited = BTreeSet::from([id.clone()]);
        std::iter::from_fn(move || {
            let current = next.take()?;
            if !visited.insert(current.clone()) {
                return None;
            }
            next = self.parents.get(&current).cloned();
            Some(current)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolutionFinding {
    pub edit_index: usize,
    pub code: String,
    pub message: String,
}

/// Immutable result of resolving structural edits once. Format-specific
/// adapters consume this publication; they do not reinterpret hierarchy.
#[derive(Debug, Clone)]
pub struct ResolvedPublicationEdits {
    pub source_fingerprint: String,
    pub publication: Publication,
    pub index: SectionIndex,
    pub findings: Vec<ResolutionFinding>,
    /// Stored operations that could not be mapped safely are preserved for
    /// project migration/review instead of being silently discarded.
    pub unresolved: Vec<PublicationEdit>,
    /// Original source item ID -> local heading ID -> resolved annotation.
    /// HTML adapters apply these annotations without deriving a second tree.
    pub sections: BTreeMap<String, BTreeMap<String, crate::ResolvedSection>>,
    pub edits: PublicationEditPlan,
    pub inclusion: BTreeMap<StructureId, bool>,
}

/// Inclusive range in publication order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureRange {
    pub start: StructureId,
    pub end: StructureId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "position", rename_all = "kebab-case")]
pub enum InsertionPoint {
    Beginning,
    Before { target: StructureId },
    After { target: StructureId },
    End,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContentsOptions {
    pub title: String,
    pub depth: u8,
}

impl Default for ContentsOptions {
    fn default() -> Self {
        Self {
            title: "Contents".into(),
            depth: 3,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TitlePageOptions {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub creators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum GeneratedContent {
    Contents(ContentsOptions),
    TitlePage(TitlePageOptions),
    IntentionalBlank,
    PageBreak(PageStart),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PublicationEdit {
    SetIncluded {
        target: StructureId,
        included: bool,
    },
    SetPageStart {
        target: StructureId,
        value: Option<PageStart>,
    },
    SetTitle {
        target: StructureId,
        title: String,
    },
    SetLevel {
        target: StructureId,
        level: u8,
    },
    Insert {
        id: StructureId,
        point: InsertionPoint,
        content: GeneratedContent,
    },
    ReplaceRange {
        id: StructureId,
        range: StructureRange,
        content: GeneratedContent,
    },
}

/// Ordered, portable, non-destructive publication edits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PublicationEditPlan {
    pub revision: u64,
    pub operations: Vec<PublicationEdit>,
}

impl PublicationEditPlan {
    pub fn push(&mut self, edit: PublicationEdit) {
        self.operations.push(edit);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn included(&self, id: &StructureId) -> bool {
        self.operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                PublicationEdit::SetIncluded { target, included } if target == id => {
                    Some(*included)
                }
                _ => None,
            })
            .unwrap_or(true)
    }

    pub fn page_start(&self, id: &StructureId) -> Option<Option<PageStart>> {
        self.operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                PublicationEdit::SetPageStart { target, value } if target == id => Some(*value),
                _ => None,
            })
    }

    pub fn title<'a>(&'a self, id: &StructureId, fallback: &'a str) -> &'a str {
        self.operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                PublicationEdit::SetTitle { target, title } if target == id => Some(title.as_str()),
                _ => None,
            })
            .unwrap_or(fallback)
    }

    pub fn title_override(&self, id: &StructureId) -> Option<&str> {
        self.operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                PublicationEdit::SetTitle { target, title } if target == id => Some(title.as_str()),
                _ => None,
            })
    }

    pub fn level(&self, id: &StructureId, fallback: u8) -> u8 {
        self.operations
            .iter()
            .rev()
            .find_map(|operation| match operation {
                PublicationEdit::SetLevel { target, level } if target == id => Some(*level),
                _ => None,
            })
            .unwrap_or(fallback)
            .clamp(1, 6)
    }

    /// Compact redundant property edits while retaining generated-node order.
    pub fn compact(&mut self) {
        let mut seen = BTreeSet::<(&'static str, StructureId)>::new();
        let mut kept = Vec::with_capacity(self.operations.len());
        for edit in self.operations.iter().rev() {
            let key = match edit {
                PublicationEdit::SetIncluded { target, .. } => Some(("included", target.clone())),
                PublicationEdit::SetPageStart { target, .. } => {
                    Some(("page-start", target.clone()))
                }
                PublicationEdit::SetTitle { target, .. } => Some(("title", target.clone())),
                PublicationEdit::SetLevel { target, .. } => Some(("level", target.clone())),
                PublicationEdit::Insert { .. } | PublicationEdit::ReplaceRange { .. } => None,
            };
            if key.is_none_or(|key| seen.insert(key)) {
                kept.push(edit.clone());
            }
        }
        kept.reverse();
        self.operations = kept;
    }

    /// Reconcile inclusion edits with the publication hierarchy.
    ///
    /// EPUB reading-order files are containers, and can span several chapters
    /// or even begin/end in the middle of one. A later request to include a
    /// nested section therefore re-enables its ancestors; otherwise the UI can
    /// show a checked chapter inside a removed source file while the renderer
    /// silently starts at the next arbitrary file boundary.
    pub fn reconciled_for(&self, publication: &Publication) -> Self {
        let resolved = crate::resolve_publication_edits(publication, self);
        if resolved.findings.is_empty() {
            resolved.edits
        } else {
            self.clone()
        }
    }

    /// Effective checkbox state from the same resolver used by every renderer.
    pub fn inclusion_states(&self, publication: &Publication) -> BTreeMap<StructureId, bool> {
        crate::resolve_publication_edits(publication, self).inclusion
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    Weak,
    Review,
    Strong,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StructureEvidence {
    Navigation,
    SemanticHeading,
    ReadingOrderBoundary,
    ChapterPattern,
    OrdinalSequence,
    ContentsCrossMatch,
    RepeatedStyle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuggestionKind {
    ChapterMarker,
    SourceContents,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureSuggestion {
    pub id: String,
    pub kind: SuggestionKind,
    pub confidence: Confidence,
    pub title: String,
    pub evidence: Vec<StructureEvidence>,
    pub proposed_edits: Vec<PublicationEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorPlacement {
    pub id: StructureId,
    /// One-based physical PDF page.
    pub physical_page: usize,
    pub page_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageLabel {
    /// One-based physical PDF page.
    pub physical_page: usize,
    pub label: String,
}

pub(crate) fn publication_structure(publication: &Publication) -> Vec<StructureNode> {
    let mut nodes = Vec::new();
    for item in &publication.reading_order {
        let item_id = if item.generated.is_some() {
            StructureId::new(item.id.clone())
        } else {
            StructureId::reading_item(&item.id)
        };
        nodes.push(StructureNode {
            id: item_id.clone(),
            parent: None,
            kind: if item.generated.is_some() {
                StructureKind::Generated
            } else {
                StructureKind::ReadingOrderItem
            },
            level: 0,
            title: item_title(item),
            source: Some(item.href.clone()),
            page_start: item.page_start,
        });
        let mut parents = BTreeMap::<u8, StructureId>::new();
        collect_heading_nodes(&item.blocks, &item.id, &item_id, &mut parents, &mut nodes);
    }
    nodes
}

pub(crate) fn reading_order_index_for_structure(
    publication: &Publication,
    id: &StructureId,
) -> Option<usize> {
    let index = SectionIndex::build(publication);
    let resolved = index.resolve(id)?;
    let mut owners = vec![resolved.clone()];
    owners.extend(index.ancestors(&resolved));
    publication.reading_order.iter().position(|item| {
        owners.contains(&StructureId::reading_item(&item.id))
            || (item.generated.is_some() && owners.contains(&StructureId::new(&item.id)))
    })
}

pub(crate) fn structure_excerpt(
    publication: &Publication,
    id: &StructureId,
    max_chars: usize,
) -> Option<String> {
    let index = SectionIndex::build(publication);
    let id = index.resolve(id)?;
    let range = index.ranges.get(&id)?;
    let blocks = source_blocks(&publication.reading_order[range.item_index].blocks);
    let text = blocks[range.blocks.clone()]
        .iter()
        .map(|block| blocks_text(std::slice::from_ref(*block)))
        .collect::<Vec<_>>()
        .join(" ");
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let mut excerpt: String = normalized.chars().take(max_chars).collect();
    if normalized.chars().count() > max_chars {
        excerpt.push('…');
    }
    Some(excerpt)
}

fn source_blocks(blocks: &[Block]) -> Vec<&Block> {
    let mut output = Vec::new();
    for block in blocks {
        match block {
            Block::Quote { blocks } => output.extend(source_blocks(blocks)),
            Block::List { items, .. } => {
                for blocks in items {
                    output.extend(source_blocks(blocks));
                }
            }
            block => output.push(block),
        }
    }
    output
}

fn collect_heading_nodes(
    blocks: &[Block],
    source_id: &str,
    item_id: &StructureId,
    parents: &mut BTreeMap<u8, StructureId>,
    nodes: &mut Vec<StructureNode>,
) {
    for block in blocks {
        match block {
            Block::Heading {
                id,
                level,
                content,
                page_start,
            } => {
                let node_id = StructureId::section(source_id, id);
                let parent = parents
                    .range(..*level)
                    .next_back()
                    .map_or_else(|| item_id.clone(), |(_, id)| id.clone());
                nodes.push(StructureNode {
                    id: node_id.clone(),
                    parent: Some(parent),
                    kind: StructureKind::Section,
                    level: *level,
                    title: inline_text(content),
                    source: None,
                    page_start: *page_start,
                });
                parents.retain(|candidate, _| candidate < level);
                parents.insert(*level, node_id);
            }
            Block::Quote { blocks } => {
                collect_heading_nodes(blocks, source_id, item_id, parents, nodes);
            }
            Block::List { items, .. } => {
                for blocks in items {
                    collect_heading_nodes(blocks, source_id, item_id, parents, nodes);
                }
            }
            Block::Paragraph { .. }
            | Block::Code { .. }
            | Block::Table { .. }
            | Block::ThematicBreak => {}
        }
    }
}

/// Conservative, source-neutral first-pass suggestions. Importers may append
/// profile-specific evidence, but the GUI never guesses structure itself.
pub fn analyze_structure(publication: &Publication) -> Vec<StructureSuggestion> {
    let navigation_ids: BTreeSet<_> = flatten_navigation(&publication.navigation)
        .into_iter()
        .collect();
    let mut candidates = Vec::new();
    let mut chapter_ordinals = Vec::new();
    let mut item_chapters = Vec::new();
    for (index, item) in publication.reading_order.iter().enumerate() {
        if item
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Heading { .. }))
        {
            continue;
        }
        let text = blocks_text(&item.blocks);
        let lower = text.to_ascii_lowercase();
        // A flattened contents page often starts with "CHAPTER" too. Multiple
        // numbered chapter references are list evidence, not a chapter opener.
        if lower.contains("contents") || numbered_chapter_mentions(&text) >= 2 {
            continue;
        }
        if let Some(title) = chapter_title(&text) {
            let target = StructureId::new(item.id.clone());
            item_chapters.push((index, target.clone()));
            candidates.push(StructureSuggestion {
                id: format!("chapter:{target}"),
                kind: SuggestionKind::ChapterMarker,
                confidence: Confidence::Strong,
                title: title.clone(),
                evidence: vec![
                    StructureEvidence::ReadingOrderBoundary,
                    StructureEvidence::ChapterPattern,
                ],
                proposed_edits: vec![
                    PublicationEdit::SetTitle {
                        target: target.clone(),
                        title,
                    },
                    PublicationEdit::SetLevel {
                        target: target.clone(),
                        level: 1,
                    },
                    PublicationEdit::SetPageStart {
                        target,
                        value: Some(PageStart::Next),
                    },
                ],
            });
        }
    }
    for node in publication.structure() {
        if node.kind != StructureKind::Section {
            continue;
        }
        let ordinal = chapter_ordinal(&node.title);
        let mut evidence = vec![StructureEvidence::SemanticHeading];
        if navigation_ids.contains(&node.id.0) {
            evidence.push(StructureEvidence::Navigation);
        }
        if ordinal.is_some() {
            evidence.push(StructureEvidence::ChapterPattern);
            chapter_ordinals.push((node.id.clone(), ordinal));
        }
        if evidence.len() < 2 {
            continue;
        }
        candidates.push(StructureSuggestion {
            id: format!("chapter:{}", node.id),
            kind: SuggestionKind::ChapterMarker,
            confidence: if evidence.len() >= 2 {
                Confidence::Strong
            } else {
                Confidence::Review
            },
            title: node.title.clone(),
            evidence,
            proposed_edits: vec![PublicationEdit::SetPageStart {
                target: node.id,
                value: Some(PageStart::Next),
            }],
        });
    }
    if increasing_ordinals(&chapter_ordinals) {
        for suggestion in &mut candidates {
            if !suggestion
                .evidence
                .contains(&StructureEvidence::OrdinalSequence)
            {
                suggestion.evidence.push(StructureEvidence::OrdinalSequence);
            }
        }
    }
    if let Some(contents) = source_contents_suggestion(publication, &item_chapters) {
        candidates.insert(0, contents);
    }
    candidates
}

fn source_contents_suggestion(
    publication: &Publication,
    chapters: &[(usize, StructureId)],
) -> Option<StructureSuggestion> {
    if chapters.len() < 3 {
        return None;
    }
    let first_chapter = chapters.first()?.0;
    let scored: Vec<_> = publication
        .reading_order
        .iter()
        .take(first_chapter)
        .enumerate()
        .filter_map(|(index, item)| {
            let text = blocks_text(&item.blocks);
            let lower = text.to_ascii_lowercase();
            (lower.contains("contents") || numbered_chapter_mentions(&text) >= 2).then_some(index)
        })
        .collect();
    let start = *scored.first()?;
    let end = *scored.last()?;
    if end.saturating_sub(start) > scored.len() + 2 {
        return None;
    }
    let start_id = StructureId::new(publication.reading_order.get(start)?.id.clone());
    let end_id = StructureId::new(publication.reading_order.get(end)?.id.clone());
    Some(StructureSuggestion {
        id: format!("source-contents:{start_id}:{end_id}"),
        kind: SuggestionKind::SourceContents,
        confidence: Confidence::Strong,
        title: format!(
            "Replace {} source contents item(s) with generated contents",
            end - start + 1
        ),
        evidence: vec![
            StructureEvidence::ChapterPattern,
            StructureEvidence::ContentsCrossMatch,
            StructureEvidence::ReadingOrderBoundary,
        ],
        proposed_edits: vec![PublicationEdit::ReplaceRange {
            id: StructureId::new("generated-contents"),
            range: StructureRange {
                start: start_id,
                end: end_id,
            },
            content: GeneratedContent::Contents(ContentsOptions::default()),
        }],
    })
}

fn item_title(item: &crate::ContentItem) -> String {
    if let Some(title) = &item.title
        && !title.trim().is_empty()
    {
        return title.clone();
    }
    item.blocks
        .iter()
        .find_map(|block| match block {
            Block::Heading { content, .. } => Some(inline_text(content)),
            _ => None,
        })
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| item.href.clone())
}

fn inline_text(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text(text) | Inline::Code(text) | Inline::Math(text) => text.clone(),
            Inline::Emphasis(content) | Inline::Strong(content) | Inline::Link { content, .. } => {
                inline_text(content)
            }
            Inline::Image { alt, .. } => alt.clone(),
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn blocks_text(blocks: &[Block]) -> String {
    let mut text = String::new();
    for block in blocks {
        match block {
            Block::Heading { content, .. } | Block::Paragraph { content } => {
                text.push_str(&inline_text(content));
                text.push(' ');
            }
            Block::Code { text: code, .. } => {
                text.push_str(code);
                text.push(' ');
            }
            Block::Quote { blocks } => text.push_str(&blocks_text(blocks)),
            Block::List { items, .. } => {
                for blocks in items {
                    text.push_str(&blocks_text(blocks));
                }
            }
            Block::Table { .. } | Block::ThematicBreak => {}
        }
    }
    text
}

fn chapter_title(text: &str) -> Option<String> {
    let prefix: String = text.chars().take(320).collect();
    let words: Vec<_> = prefix.split_whitespace().collect();
    let chapter = words.iter().position(|word| {
        word.trim_matches(|character: char| !character.is_alphabetic())
            .eq_ignore_ascii_case("chapter")
    })?;
    if chapter > 12 {
        return None;
    }
    let mut title_words = Vec::new();
    for word in words.iter().skip(chapter + 1) {
        let clean = word.trim_matches(|character: char| !character.is_alphanumeric());
        if title_words.is_empty()
            && (clean.is_empty() || clean.chars().all(|character| character.is_ascii_digit()))
        {
            continue;
        }
        title_words.push(*word);
        if title_words.len() >= 12 || word.ends_with(['.', ':']) {
            break;
        }
    }
    (!title_words.is_empty()).then(|| title_words.join(" "))
}

fn numbered_chapter_mentions(text: &str) -> usize {
    let words: Vec<_> = text.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| {
            pair[0]
                .trim_matches(|character: char| !character.is_alphabetic())
                .eq_ignore_ascii_case("chapter")
                && pair[1]
                    .trim_matches(|character: char| !character.is_ascii_digit())
                    .parse::<u32>()
                    .is_ok()
        })
        .count()
}

fn flatten_navigation(entries: &[crate::NavigationEntry]) -> Vec<String> {
    let mut ids = Vec::new();
    for entry in entries {
        ids.push(entry.id.clone());
        ids.extend(flatten_navigation(&entry.children));
    }
    ids
}

fn chapter_ordinal(title: &str) -> Option<u32> {
    let mut words = title.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("chapter") {
        return None;
    }
    words
        .next()?
        .trim_matches(|character: char| !character.is_ascii_digit())
        .parse()
        .ok()
}

fn increasing_ordinals(values: &[(StructureId, Option<u32>)]) -> bool {
    let ordinals: Vec<_> = values.iter().filter_map(|(_, value)| *value).collect();
    ordinals.len() >= 3 && ordinals.windows(2).all(|pair| pair[0] < pair[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContentItem, LayoutIntent, Metadata};

    fn publication() -> Publication {
        Publication {
            metadata: Metadata {
                title: Some("Test".into()),
                ..Metadata::default()
            },
            reading_order: vec![ContentItem {
                id: "item".into(),
                title: None,
                href: "chapter.xhtml".into(),
                media_type: "application/xhtml+xml".into(),
                layout: LayoutIntent::Reflowable,
                page_start: None,
                fixed_class: None,
                viewport: None,
                page_side: None,
                generated: None,
                blocks: (1..=3)
                    .map(|number| Block::Heading {
                        id: format!("c{number}"),
                        level: 1,
                        content: vec![Inline::Text(format!("Chapter {number} Title"))],
                        page_start: None,
                    })
                    .collect(),
            }],
            ..Publication::default()
        }
    }

    fn paragraph_item(id: &str, text: &str) -> ContentItem {
        ContentItem {
            id: id.into(),
            title: None,
            href: format!("{id}.xhtml"),
            media_type: "application/xhtml+xml".into(),
            layout: LayoutIntent::Reflowable,
            page_start: Some(PageStart::Continue),
            fixed_class: None,
            viewport: None,
            page_side: None,
            generated: None,
            blocks: vec![Block::Paragraph {
                content: vec![Inline::Text(text.into())],
            }],
        }
    }

    #[test]
    fn structure_contains_items_and_headings() {
        let publication = publication();
        let nodes = publication.structure();
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[1].parent, Some(StructureId::reading_item("item")));
        assert_eq!(
            publication.reading_order_index_for_structure(&StructureId::from("c2")),
            Some(0)
        );
        assert!(
            publication
                .structure_excerpt(&StructureId::from("c2"), 80)
                .is_some_and(|excerpt| excerpt.contains("Chapter 2 Title"))
        );
    }

    #[test]
    fn compact_keeps_latest_property_edit() {
        let mut plan = PublicationEditPlan::default();
        for included in [false, true, false] {
            plan.push(PublicationEdit::SetIncluded {
                target: StructureId::from("c1"),
                included,
            });
        }
        plan.compact();
        assert_eq!(plan.operations.len(), 1);
        assert!(!plan.included(&StructureId::from("c1")));
    }

    #[test]
    fn descendant_reinclude_reopens_an_excluded_source_container() {
        let publication = publication();
        let mut plan = PublicationEditPlan::default();
        plan.push(PublicationEdit::SetIncluded {
            target: StructureId::from("item"),
            included: false,
        });
        let excluded = plan.inclusion_states(&publication);
        assert_eq!(
            excluded.get(&StructureId::reading_item("item")),
            Some(&false)
        );
        assert_eq!(
            excluded.get(&StructureId::section("item", "c1")),
            Some(&false)
        );

        plan.push(PublicationEdit::SetIncluded {
            target: StructureId::from("c1"),
            included: true,
        });
        let reconciled = plan.reconciled_for(&publication);
        let included = plan.inclusion_states(&publication);
        assert!(reconciled.included(&StructureId::reading_item("item")));
        assert_eq!(
            included.get(&StructureId::reading_item("item")),
            Some(&true)
        );
        assert_eq!(
            included.get(&StructureId::section("item", "c1")),
            Some(&true)
        );
        assert_eq!(
            included.get(&StructureId::section("item", "c2")),
            Some(&true)
        );
    }

    #[test]
    fn sequential_chapters_are_strong_suggestions() {
        let suggestions = analyze_structure(&publication());
        assert_eq!(suggestions.len(), 3);
        assert!(
            suggestions
                .iter()
                .all(|item| item.confidence == Confidence::Strong)
        );
        assert!(
            suggestions
                .iter()
                .all(|item| item.evidence.contains(&StructureEvidence::OrdinalSequence))
        );
    }

    #[test]
    fn flattened_contents_and_page_sharded_chapters_form_grouped_proposals() {
        let publication = Publication {
            reading_order: vec![
                paragraph_item("page-6", "Contents CHAPTER 1 Health 12 CHAPTER 2 Care 30"),
                paragraph_item("page-7", "CHAPTER 3 Food 44 CHAPTER 4 Water 58"),
                paragraph_item(
                    "page-50",
                    "CHAPTER 1 Health in the village This chapter explains care.",
                ),
                paragraph_item(
                    "page-66",
                    "CHAPTER 2 Common sicknesses This chapter compares symptoms.",
                ),
                paragraph_item(
                    "page-77",
                    "CHAPTER 3 Examination How to examine a sick person.",
                ),
            ],
            ..Publication::default()
        };
        let suggestions = analyze_structure(&publication);
        assert!(matches!(
            suggestions[0].kind,
            SuggestionKind::SourceContents
        ));
        assert_eq!(
            suggestions
                .iter()
                .filter(|suggestion| matches!(suggestion.kind, SuggestionKind::ChapterMarker))
                .count(),
            3
        );
        assert!(matches!(
            suggestions[0].proposed_edits[0],
            PublicationEdit::ReplaceRange { .. }
        ));
    }
}
