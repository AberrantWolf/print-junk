//! Publication gathering map. Domain edits and suggestions live in
//! `pj-document`; this module only presents them and records undoable actions.

use eframe::egui;
use pj_document::{
    Confidence, ContentsOptions, GeneratedContent, InsertionPoint, PageStart, PublicationEdit,
    StructureId, StructureKind, TitlePageOptions, analyze_structure,
};

use super::TypesettingState;
use pdf_async_runtime::{PdfCommand, TypesetCommand};

pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
    compact: bool,
    inline_inspector: bool,
) {
    ui.horizontal(|ui| {
        ui.heading("Structure");
        ui.label(egui::RichText::new("Gathering map").monospace().weak());
        if !inline_inspector {
            ui.toggle_value(&mut state.structure_inspector_open, "Inspector");
        }
    });
    ui.label(
        egui::RichText::new(
            "Arrange generated matter, include source sections, and control where leaves begin.",
        )
        .small()
        .weak(),
    );

    let Some(publication) = state
        .publication
        .as_ref()
        .and_then(|session| session.publication.clone())
    else {
        legacy_structure(ui, state);
        return;
    };

    if state.structure_suggestions.is_empty() {
        state.structure_suggestions = analyze_structure(&publication);
    }
    suggestion_inbox(ui, state, &publication);
    ui.separator();

    let mut pending = None;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!state.edit_undo.is_empty(), egui::Button::new("Undo"))
            .clicked()
        {
            undo(state);
        }
        if ui
            .add_enabled(!state.edit_redo.is_empty(), egui::Button::new("Redo"))
            .clicked()
        {
            redo(state);
        }
        ui.menu_button("Insert", |ui| {
            if ui.button("Generated contents").clicked() {
                pending = Some(PublicationEdit::Insert {
                    id: generated_id(state, "contents"),
                    point: insertion_after_selection(state, &publication),
                    content: GeneratedContent::Contents(ContentsOptions::default()),
                });
                ui.close();
            }
            if ui.button("Title page").clicked() {
                pending = Some(PublicationEdit::Insert {
                    id: generated_id(state, "title-page"),
                    point: InsertionPoint::Beginning,
                    content: GeneratedContent::TitlePage(TitlePageOptions::default()),
                });
                ui.close();
            }
            if ui.button("Intentional blank").clicked() {
                pending = Some(PublicationEdit::Insert {
                    id: generated_id(state, "blank"),
                    point: insertion_after_selection(state, &publication),
                    content: GeneratedContent::IntentionalBlank,
                });
                ui.close();
            }
            if ui.button("Page break").clicked() {
                pending = Some(PublicationEdit::Insert {
                    id: generated_id(state, "page-break"),
                    point: insertion_after_selection(state, &publication),
                    content: GeneratedContent::PageBreak(PageStart::Next),
                });
                ui.close();
            }
        });
    });
    if let Some(edit) = pending {
        apply_edit(state, edit);
    }

    let nodes = publication.structure();
    let inclusion_states = state.edit_plan.inclusion_states(&publication);
    let mut row_edit = None;
    let mut focus_after_edit = None;
    let mut navigate_after_click = None;
    let mut current_item = None;
    let mut first_item = true;
    for node in &nodes {
        if node.kind == StructureKind::ReadingOrderItem {
            if let Some(previous) = &current_item {
                generated_rows_after(ui, state, previous);
            }
            generated_rows_before(ui, state, &node.id, first_item);
            current_item = Some(node.id.clone());
            first_item = false;
        }
        let selected = state.selected_structure.as_ref() == Some(&node.id);
        let included = inclusion_states.get(&node.id).copied().unwrap_or(true);
        let page_start = state
            .edit_plan
            .page_start(&node.id)
            .unwrap_or(node.page_start);
        let indent = match node.kind {
            StructureKind::ReadingOrderItem => 0.0,
            StructureKind::Section => f32::from(node.level.max(1)) * 12.0,
            StructureKind::Generated => 12.0,
        };
        let response = ui
            .horizontal(|ui| {
                ui.add_space(indent);
                let mut include = included;
                if ui.checkbox(&mut include, "").changed() {
                    row_edit = Some(PublicationEdit::SetIncluded {
                        target: node.id.clone(),
                        included: include,
                    });
                }
                let symbol = match node.kind {
                    StructureKind::ReadingOrderItem => "▰ Source file ·",
                    StructureKind::Section => "§",
                    StructureKind::Generated => "+",
                };
                let title = state.edit_plan.title(&node.id, &node.title);
                let mut label = egui::RichText::new(format!("{symbol} {title}"));
                if !included {
                    label = label.weak().strikethrough();
                }
                if ui.selectable_label(selected, label).clicked() {
                    state.selected_structure = Some(node.id.clone());
                    navigate_after_click = Some((node.id.clone(), node.title.clone()));
                }
                if let Some(anchor) = state
                    .preview_anchors
                    .iter()
                    .find(|anchor| anchor.id == node.id)
                {
                    ui.label(
                        egui::RichText::new(
                            anchor
                                .page_label
                                .as_deref()
                                .map_or_else(|| anchor.physical_page.to_string(), str::to_owned),
                        )
                        .monospace()
                        .weak(),
                    );
                }
                page_start_menu(ui, &node.id, page_start, &mut row_edit);
            })
            .response;
        if let Some(source) = &node.source {
            response.on_hover_text(format!(
                "Source container: {source}\nExcluding it removes every nested section, even when the EPUB file boundary falls inside a chapter."
            ));
        }
        if let Some((id, title)) = navigate_after_click.take() {
            navigate_to_structure(state, &id, title, command_tx);
        }
        if row_edit.is_some() && focus_after_edit.is_none() {
            focus_after_edit = Some((node.id.clone(), node.title.clone()));
        }
    }
    if let Some(previous) = &current_item {
        generated_rows_after(ui, state, previous);
    }
    generated_rows_at_end(ui, state);
    if let Some(edit) = row_edit {
        apply_edit(state, edit);
        if let Some((focus, title)) = focus_after_edit {
            request_focused_preview(state, &focus, title, command_tx);
        }
    }

    if !inline_inspector {
        return;
    }
    if compact {
        egui::CollapsingHeader::new("Selection inspector")
            .default_open(state.structure_inspector_open)
            .show(ui, |ui| inspector(ui, state, &publication, command_tx));
    } else {
        ui.separator();
        inspector(ui, state, &publication, command_tx);
    }
}

pub(super) fn show_inspector(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.heading("Inspector");
    let Some(publication) = state
        .publication
        .as_ref()
        .and_then(|session| session.publication.clone())
    else {
        ui.label("No publication loaded.");
        return;
    };
    inspector(ui, state, &publication, command_tx);
}

/// External inspectors should only reserve workbench space when they can show
/// a real selection. This also rejects stale IDs after a source is refreshed.
pub(super) fn has_inspectable_selection(state: &TypesettingState) -> bool {
    let Some(selected) = state.selected_structure.as_ref() else {
        return false;
    };
    state
        .publication
        .as_ref()
        .and_then(|session| session.publication.as_deref())
        .is_some_and(|publication| {
            publication
                .structure()
                .into_iter()
                .any(|node| node.id == *selected)
        })
}

fn legacy_structure(ui: &mut egui::Ui, state: &mut TypesettingState) {
    if let Some(import) = &state.import
        && let Some(converted) = &import.converted
    {
        ui.label(format!("{} imported heading(s)", converted.outline.len()));
        ui.label(
            egui::RichText::new(
                "This legacy import will join the publication model when it is refreshed.",
            )
            .small()
            .weak(),
        );
        return;
    }
    ui.label("Import a document to inspect and repair its structure.");
}

fn suggestion_inbox(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    publication: &pj_document::Publication,
) {
    if state.structure_suggestions.is_empty() {
        ui.label(
            egui::RichText::new("No structural proposals need review.")
                .small()
                .weak(),
        );
        return;
    }
    let strong = state
        .structure_suggestions
        .iter()
        .filter(|suggestion| suggestion.confidence == Confidence::Strong)
        .count();
    egui::CollapsingHeader::new(format!(
        "Suggestions · {} strong / {} total",
        strong,
        state.structure_suggestions.len()
    ))
    .default_open(true)
    .show(ui, |ui| {
        if strong > 0 && ui.button("Accept all strong").clicked() {
            let edits: Vec<_> = state
                .structure_suggestions
                .iter()
                .filter(|suggestion| suggestion.confidence == Confidence::Strong)
                .flat_map(|suggestion| suggestion.proposed_edits.clone())
                .collect();
            apply_edits(state, edits);
            state
                .structure_suggestions
                .retain(|suggestion| suggestion.confidence != Confidence::Strong);
        }
        let mut resolved = None;
        for suggestion in state.structure_suggestions.clone() {
            ui.horizontal(|ui| {
                let confidence = match suggestion.confidence {
                    Confidence::Strong => "Strong",
                    Confidence::Review => "Review",
                    Confidence::Weak => "Weak",
                };
                ui.label(egui::RichText::new(confidence).monospace());
                ui.label(&suggestion.title);
                if matches!(suggestion.kind, pj_document::SuggestionKind::SourceContents) {
                    if ui.small_button("Keep source").clicked() {
                        resolved = Some(suggestion.id.clone());
                    }
                    if ui.small_button("Exclude").clicked() {
                        let edits = exclude_range_edits(publication, &suggestion.proposed_edits);
                        apply_edits(state, edits);
                        resolved = Some(suggestion.id.clone());
                    }
                    if ui.small_button("Replace").clicked() {
                        apply_edits(state, suggestion.proposed_edits.clone());
                        resolved = Some(suggestion.id.clone());
                    }
                } else if ui.small_button("Accept").clicked() {
                    apply_edits(state, suggestion.proposed_edits.clone());
                    resolved = Some(suggestion.id.clone());
                }
            });
        }
        if let Some(id) = resolved {
            state
                .structure_suggestions
                .retain(|suggestion| suggestion.id != id);
        }
    });
}

fn exclude_range_edits(
    publication: &pj_document::Publication,
    proposed: &[PublicationEdit],
) -> Vec<PublicationEdit> {
    let Some((start, end)) = proposed.iter().find_map(|edit| match edit {
        PublicationEdit::ReplaceRange { range, .. } => Some((&range.start, &range.end)),
        _ => None,
    }) else {
        return Vec::new();
    };
    let ids: Vec<_> = publication
        .reading_order
        .iter()
        .map(|item| StructureId::new(item.id.clone()))
        .collect();
    let Some(start) = ids.iter().position(|id| id == start) else {
        return Vec::new();
    };
    let Some(end) = ids.iter().position(|id| id == end) else {
        return Vec::new();
    };
    ids[start.min(end)..=start.max(end)]
        .iter()
        .map(|target| PublicationEdit::SetIncluded {
            target: target.clone(),
            included: false,
        })
        .collect()
}

fn page_start_menu(
    ui: &mut egui::Ui,
    id: &StructureId,
    current: Option<PageStart>,
    pending: &mut Option<PublicationEdit>,
) {
    egui::ComboBox::from_id_salt(("gathering-page-start", &id.0))
        .selected_text(match current {
            None => "Inherit",
            Some(PageStart::Continue) => "Continue",
            Some(PageStart::Next) => "Next",
            Some(PageStart::Recto) => "Recto",
            Some(PageStart::Verso) => "Verso",
        })
        .width(72.0)
        .show_ui(ui, |ui| {
            for (value, label) in [
                (None, "Inherit"),
                (Some(PageStart::Continue), "Continue"),
                (Some(PageStart::Next), "Next page"),
                (Some(PageStart::Recto), "Recto"),
                (Some(PageStart::Verso), "Verso"),
            ] {
                if ui.selectable_label(current == value, label).clicked() {
                    *pending = Some(PublicationEdit::SetPageStart {
                        target: id.clone(),
                        value,
                    });
                    ui.close();
                }
            }
        });
}

fn generated_rows_before(
    ui: &mut egui::Ui,
    state: &TypesettingState,
    target: &StructureId,
    first: bool,
) {
    generated_rows_matching(ui, state, |operation| match operation {
        PublicationEdit::Insert { point, .. } => {
            (first && matches!(point, InsertionPoint::Beginning))
                || matches!(point, InsertionPoint::Before { target: before } if before == target)
        }
        PublicationEdit::ReplaceRange { range, .. } => &range.start == target,
        _ => false,
    });
}

fn generated_rows_after(ui: &mut egui::Ui, state: &TypesettingState, target: &StructureId) {
    generated_rows_matching(ui, state, |operation| {
        matches!(
            operation,
            PublicationEdit::Insert {
                point: InsertionPoint::After { target: after },
                ..
            } if after == target
        )
    });
}

fn generated_rows_at_end(ui: &mut egui::Ui, state: &TypesettingState) {
    generated_rows_matching(ui, state, |operation| {
        matches!(
            operation,
            PublicationEdit::Insert {
                point: InsertionPoint::End,
                ..
            }
        )
    });
}

fn generated_rows_matching(
    ui: &mut egui::Ui,
    state: &TypesettingState,
    include: impl Fn(&PublicationEdit) -> bool,
) {
    for operation in state
        .edit_plan
        .operations
        .iter()
        .filter(|operation| include(operation))
    {
        let (PublicationEdit::Insert { id, content, .. }
        | PublicationEdit::ReplaceRange { id, content, .. }) = operation
        else {
            continue;
        };
        let label = match content {
            GeneratedContent::Contents(_) => "Generated contents",
            GeneratedContent::TitlePage(_) => "Generated title page",
            GeneratedContent::IntentionalBlank => "Intentional blank",
            GeneratedContent::PageBreak(PageStart::Recto) => "Recto break",
            GeneratedContent::PageBreak(PageStart::Verso) => "Verso break",
            GeneratedContent::PageBreak(_) => "Page break",
        };
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(format!("+ {label} · {id}")).strong());
        });
    }
}

fn inspector(
    ui: &mut egui::Ui,
    state: &mut TypesettingState,
    publication: &pj_document::Publication,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    ui.label(egui::RichText::new("Selection").strong());
    let Some(id) = state.selected_structure.clone() else {
        ui.label(
            egui::RichText::new("Select a gathering to inspect it.")
                .small()
                .weak(),
        );
        return;
    };
    let Some(node) = publication
        .structure()
        .into_iter()
        .find(|node| node.id == id)
    else {
        return;
    };
    ui.label(format!("Type: {:?}", node.kind));
    if let Some(source) = &node.source {
        ui.label(format!("Source: {source}"));
    }
    let included = state
        .edit_plan
        .inclusion_states(publication)
        .get(&id)
        .copied()
        .unwrap_or(true);
    ui.label(if included {
        "Included in the book"
    } else {
        "Excluded from the book · source remains available"
    });

    if let Some(anchor) = state.preview_anchors.iter().find(|anchor| anchor.id == id) {
        let label = anchor
            .page_label
            .as_deref()
            .map_or_else(|| anchor.physical_page.to_string(), str::to_owned);
        if ui.button(format!("Go to final page {label}")).clicked() {
            navigate_to_structure(state, &id, node.title.clone(), command_tx);
        }
    } else {
        ui.label(
            egui::RichText::new("Final page location is waiting for whole-book layout.")
                .small()
                .weak(),
        );
    }

    ui.add_space(6.0);
    ui.label(egui::RichText::new("Source proof").strong());
    ui.label(
        egui::RichText::new("Available immediately; this text is independent of final pagination.")
            .small()
            .weak(),
    );
    egui::Frame::group(ui.style())
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(10.0)
        .show(ui, |ui| {
            if let Some(excerpt) = publication.structure_excerpt(&id, 1_200) {
                ui.add(egui::Label::new(excerpt).wrap().selectable(true));
            } else {
                ui.label(egui::RichText::new("No extractable text in this source item.").weak());
            }
        });
    let focus_label = if state.focus_preview_rendering {
        "Rendering local proof…"
    } else {
        "Preview this section now"
    };
    if ui
        .add_enabled(
            !state.focus_preview_rendering,
            egui::Button::new(focus_label),
        )
        .on_hover_text(
            "Renders this source item and its immediate neighbors without waiting for the whole book. Page numbers are local to the proof.",
        )
        .clicked()
    {
        request_focused_preview(state, &id, node.title.clone(), command_tx);
    }
    if let Some(error) = &state.focus_preview_error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }

    ui.add_space(8.0);
    let current_title = state.edit_plan.title(&id, &node.title).to_owned();
    let mut title = current_title.clone();
    if ui.text_edit_singleline(&mut title).lost_focus() && title != current_title {
        apply_edit(state, PublicationEdit::SetTitle { target: id, title });
    }
}

fn request_focused_preview(
    state: &mut TypesettingState,
    focus: &StructureId,
    title: String,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let Some((publication, style_mode, config, experimental_fixed_layout, overrides)) =
        state.publication.as_ref().and_then(|session| {
            session.publication.as_ref().map(|publication| {
                (
                    publication.clone(),
                    session.style_mode,
                    state.config.clone(),
                    session.experimental_fixed_layout,
                    session.overrides.clone(),
                )
            })
        })
    else {
        return;
    };
    state.focus_preview_request_id = state.focus_preview_request_id.wrapping_add(1);
    if state.focused_preview.is_none() {
        state.whole_book_preview_page = state
            .preview_viewer
            .as_ref()
            .map_or(0, super::ViewerState::current_page_index);
    }
    state.focus_preview_rendering = true;
    state.focus_preview_error = None;
    state.focused_preview = Some(super::FocusedPreview {
        focus: focus.clone(),
        title,
        page_count: 0,
    });
    let _ = command_tx.send(PdfCommand::Typeset(TypesetCommand::RenderFocus {
        request_id: state.focus_preview_request_id,
        accepted_fallbacks: state
            .publication
            .as_ref()
            .map(|session| session.accepted_fallbacks.clone())
            .unwrap_or_default(),
        publication,
        edits: std::sync::Arc::new(state.edit_plan.clone()),
        overrides,
        focus: focus.clone(),
        config,
        style_mode,
        experimental_fixed_layout,
    }));
}

fn navigate_to_structure(
    state: &mut TypesettingState,
    focus: &StructureId,
    title: String,
    command_tx: &pdf_async_runtime::CommandSender,
) {
    let page_index = final_page_for_structure(&state.preview_anchors, focus);
    let Some(page_index) = page_index else {
        request_focused_preview(state, focus, title, command_tx);
        return;
    };

    if state.focused_preview.is_some() || state.preview_viewer.is_none() {
        super::restore_whole_book_preview(state, command_tx, page_index);
    } else if let Some(viewer) = state.preview_viewer.as_mut() {
        viewer.navigate_to_page(page_index);
    }
}

fn final_page_for_structure(
    anchors: &[pj_document::AnchorPlacement],
    focus: &StructureId,
) -> Option<usize> {
    anchors
        .iter()
        .find(|anchor| anchor.id == *focus)
        .map(|anchor| anchor.physical_page.saturating_sub(1))
}

fn insertion_after_selection(
    state: &TypesettingState,
    publication: &pj_document::Publication,
) -> InsertionPoint {
    let Some(selected) = state.selected_structure.as_ref() else {
        return InsertionPoint::End;
    };
    let nodes = publication.structure();
    let mut target = selected.clone();
    while let Some(node) = nodes.iter().find(|node| node.id == target) {
        if node.kind == StructureKind::ReadingOrderItem {
            return InsertionPoint::After { target };
        }
        let Some(parent) = &node.parent else {
            break;
        };
        target = parent.clone();
    }
    InsertionPoint::End
}

fn generated_id(state: &TypesettingState, prefix: &str) -> StructureId {
    StructureId::new(format!(
        "generated-{prefix}-{}",
        state.edit_plan.revision + 1
    ))
}

fn apply_edit(state: &mut TypesettingState, edit: PublicationEdit) {
    apply_edits(state, vec![edit]);
}

fn apply_edits(state: &mut TypesettingState, edits: Vec<PublicationEdit>) {
    if edits.is_empty() {
        return;
    }
    state.edit_undo.push(state.edit_plan.clone());
    state.edit_redo.clear();
    for edit in edits {
        state.edit_plan.push(edit);
    }
    state.edit_plan.compact();
    state.needs_regeneration = true;
}

fn undo(state: &mut TypesettingState) {
    if let Some(previous) = state.edit_undo.pop() {
        state
            .edit_redo
            .push(std::mem::replace(&mut state.edit_plan, previous));
        state.needs_regeneration = true;
    }
}

fn redo(state: &mut TypesettingState) {
    if let Some(next) = state.edit_redo.pop() {
        state
            .edit_undo
            .push(std::mem::replace(&mut state.edit_plan, next));
        state.needs_regeneration = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn structure_navigation_uses_zero_based_final_page_when_anchor_exists() {
        let anchors = vec![pj_document::AnchorPlacement {
            id: StructureId::new("chapter"),
            physical_page: 7,
            page_label: Some("5".into()),
        }];
        assert_eq!(
            final_page_for_structure(&anchors, &StructureId::new("chapter")),
            Some(6)
        );
        assert_eq!(
            final_page_for_structure(&anchors, &StructureId::new("missing")),
            None
        );
    }

    #[test]
    fn changing_local_proofs_does_not_overwrite_the_saved_book_position() {
        let (command_tx, _command_rx) = pdf_async_runtime::command_channel();
        let mut state = TypesettingState {
            publication: Some(super::super::PublicationSession {
                accepted_fallbacks: Vec::new(),
                fallback_findings: Vec::new(),
                source: "book.epub".into(),
                style_mode: pj_document::StyleMode::Publisher,
                experimental_fixed_layout: false,
                overrides: pdf_async_runtime::SectionOverrides::new(),
                diagnostics: Vec::new(),
                source_bytes: Arc::new(Vec::new()),
                publication: Some(Arc::new(pj_document::Publication::default())),
            }),
            focused_preview: Some(super::super::FocusedPreview {
                focus: StructureId::new("adventure-iii"),
                title: "Adventure III".into(),
                page_count: 3,
            }),
            whole_book_preview_page: 42,
            ..TypesettingState::default()
        };

        request_focused_preview(
            &mut state,
            &StructureId::new("adventure-iv"),
            "Adventure IV".into(),
            &command_tx,
        );

        assert_eq!(state.whole_book_preview_page, 42);
        assert_eq!(
            state.focused_preview.as_ref().unwrap().focus,
            StructureId::new("adventure-iv")
        );
    }
}
