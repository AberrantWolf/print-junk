//! UI ↔ project DTO adapters. No archive I/O or migration policy lives here.
use crate::views::flashcards::SizingMode;
use crate::views::{FlashcardState, ImportSession, PublicationSession, TypesettingState};
use pj_project::{FlashcardSettings, ImportedSource, PublicationSource, TypesettingSettings};

pub(super) fn flashcard_settings(
    state: &FlashcardState,
    include_editable: bool,
) -> FlashcardSettings {
    FlashcardSettings {
        csv_path: state.csv_path.clone(),
        csv_has_headers: state.csv_has_headers,
        column_roles: state.column_roles.clone(),
        paper_size: state.paper_size,
        measurement_system: state.measurement_system,
        margin_top: state.margin_top,
        margin_bottom: state.margin_bottom,
        margin_left: state.margin_left,
        margin_right: state.margin_right,
        card_width: state.card_width,
        card_height: state.card_height,
        rows: state.rows,
        columns: state.columns,
        row_spacing: state.row_spacing,
        column_spacing: state.column_spacing,
        front_font_size_pt: state.front_font_size_pt,
        back_font_size_pt: state.back_font_size_pt,
        duplex: state.duplex,
        sizing_mode: match state.sizing_mode {
            SizingMode::Grid => pj_project::SizingMode::Grid,
            SizingMode::CardSize => pj_project::SizingMode::CardSize,
        },
        paste_text: if include_editable {
            state.paste_text.clone()
        } else {
            String::new()
        },
    }
}
impl From<FlashcardSettings> for FlashcardState {
    fn from(settings: FlashcardSettings) -> Self {
        Self {
            csv_path: settings.csv_path,
            csv_has_headers: settings.csv_has_headers,
            column_roles: settings.column_roles,
            paper_size: settings.paper_size,
            measurement_system: settings.measurement_system,
            margin_top: settings.margin_top,
            margin_bottom: settings.margin_bottom,
            margin_left: settings.margin_left,
            margin_right: settings.margin_right,
            card_width: settings.card_width,
            card_height: settings.card_height,
            rows: settings.rows,
            columns: settings.columns,
            row_spacing: settings.row_spacing,
            column_spacing: settings.column_spacing,
            front_font_size_pt: settings.front_font_size_pt,
            back_font_size_pt: settings.back_font_size_pt,
            duplex: settings.duplex,
            sizing_mode: match settings.sizing_mode {
                pj_project::SizingMode::Grid => SizingMode::Grid,
                pj_project::SizingMode::CardSize => SizingMode::CardSize,
            },
            paste_text: settings.paste_text,
            ..Self::default()
        }
    }
}
pub(super) fn typesetting_settings(
    state: &TypesettingState,
    include_editable: bool,
) -> TypesettingSettings {
    TypesettingSettings {
        source_path: state.source_path.clone(),
        format: state.format,
        config: state.config.clone(),
        include_imported_sources: state.include_imported_sources,
        edit_plan: state.edit_plan.clone(),
        workspace: state.workspace,
        preview_visible: state.preview_visible,
        structure_inspector_open: state.structure_inspector_open,
        source_text: if include_editable {
            state.source_text.clone()
        } else {
            String::new()
        },
        import: state.import.as_ref().map(ImportedSource::from),
        publication: state.publication.as_ref().map(PublicationSource::from),
    }
}
impl From<TypesettingSettings> for TypesettingState {
    fn from(settings: TypesettingSettings) -> Self {
        Self {
            source_path: settings.source_path,
            format: settings.format,
            config: settings.config,
            include_imported_sources: settings.include_imported_sources,
            edit_plan: settings.edit_plan,
            workspace: settings.workspace,
            preview_visible: settings.preview_visible,
            structure_inspector_open: settings.structure_inspector_open,
            source_text: settings.source_text,
            import: settings.import.map(ImportSession::from),
            publication: settings.publication.map(PublicationSession::from),
            needs_regeneration: true,
            ..Self::with_fonts(Vec::new())
        }
    }
}
impl From<&ImportSession> for ImportedSource {
    fn from(state: &ImportSession) -> Self {
        Self {
            source: state.source.clone(),
            payload: state.payload.clone(),
            kind: state.kind,
            raw_assets: state.raw_assets.clone(),
            overrides: state.overrides.clone(),
            asset_report: state.asset_report.clone(),
        }
    }
}
impl From<ImportedSource> for ImportSession {
    fn from(settings: ImportedSource) -> Self {
        Self {
            source: settings.source,
            payload: settings.payload,
            kind: settings.kind,
            raw_assets: settings.raw_assets,
            overrides: settings.overrides,
            asset_report: settings.asset_report,
            ..Self::default()
        }
    }
}
impl From<&PublicationSession> for PublicationSource {
    fn from(state: &PublicationSession) -> Self {
        Self {
            source: state.source.clone(),
            style_mode: state.style_mode,
            experimental_fixed_layout: state.experimental_fixed_layout,
            overrides: state.overrides.clone(),
            diagnostics: state.diagnostics.clone(),
            fallback_findings: state.fallback_findings.clone(),
            accepted_fallbacks: state.accepted_fallbacks.clone(),
            source_bytes: state.source_bytes.clone(),
            publication: state.publication.clone(),
        }
    }
}
impl From<PublicationSource> for PublicationSession {
    fn from(settings: PublicationSource) -> Self {
        Self {
            source: settings.source,
            style_mode: settings.style_mode,
            experimental_fixed_layout: settings.experimental_fixed_layout,
            overrides: settings.overrides,
            diagnostics: settings.diagnostics,
            fallback_findings: settings.fallback_findings,
            accepted_fallbacks: settings.accepted_fallbacks,
            source_bytes: settings.source_bytes,
            publication: settings.publication,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_adapters_share_payloads_and_never_capture_viewer_or_job_state() {
        let mut state = TypesettingState::with_fonts(Vec::new());
        state.source_text = "unsaved buffer".into();
        state.preview_rendering = true;
        state.import = Some(ImportSession {
            payload: std::sync::Arc::new("source".into()),
            ..ImportSession::default()
        });
        let settings = typesetting_settings(&state, true);
        assert!(std::sync::Arc::ptr_eq(
            &settings.import.as_ref().unwrap().payload,
            &state.import.as_ref().unwrap().payload
        ));
        state.source_text = "edit during save".into();
        let restored = TypesettingState::from(settings);
        assert_eq!(restored.source_text, "unsaved buffer");
        assert!(!restored.preview_rendering);
        assert!(restored.needs_regeneration);
        assert!(restored.preview_viewer.is_none());
        assert!(typesetting_settings(&state, false).source_text.is_empty());
    }
}
