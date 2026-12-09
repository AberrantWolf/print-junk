mod state;

pub use state::ImposeState;

use crate::ui_components::{NoticeKind, SectionSpec, notice, options_section};
use eframe::egui;
use pdf_async_runtime::{PdfCommand, PreflightIssue};
use pdf_impose::{
    BindingType, BleedRepair, CreepDirection, CreepOptions, FinishSizeBasis, FlipAxis, MarkOffset,
    OutputPlan, PageAlignment, PageArrangement, PageGap, PressMargins, PressSheetOrientationMode,
    Rotation, ScalingPolicy, group_preflight_issues, summarize_pages,
};
use pdf_units::{Insets, Length, Orientation, PaperSize, Size};

pub fn show_impose(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &pdf_async_runtime::CommandSender,
) {
    egui::Panel::left("impose_controls")
        .min_size(340.0)
        .show_inside(ui, |ui| {
            egui::Panel::bottom("impose_actions").show_inside(ui, |ui| {
                show_impose_actions(ui, state, tx);
            });
            egui::CentralPanel::default().show_inside(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Professional imposition");
                    if let Some(notice) = state.migration_notice.as_deref() {
                        crate::ui_components::notice(ui, NoticeKind::Warning, notice);
                        if ui.small_button("Dismiss notice").clicked() {
                            state.migration_notice = None;
                        }
                    }
                    let mut changed = false;
                    options_section(ui, SectionSpec::core(
                        "impose_preflight",
                        "Preflight",
                        "Choose source PDFs and resolve production problems before imposing.",
                    ), |ui| input_and_preflight(ui, state, tx));
                    options_section(ui, SectionSpec::core(
                        "impose_finish",
                        "Finished size and scaling",
                        "Set the trimmed book-page size and how source pages fit it.",
                    ), |ui| {
                        changed |= finish_scaling(ui, state);
                    });
                    options_section(ui, SectionSpec::advanced(
                        "impose_bleed",
                        "Bleed and page spacing",
                        "Control repaired bleed, gaps, and placement tolerances around book pages.",
                    ), |ui| {
                        changed |= bleed_spacing(ui, state);
                    });
                    options_section(ui, SectionSpec::core(
                        "impose_sheet",
                        "Sheet and duplex output",
                        "Match the press sheet, printer feed, and duplex flip direction.",
                    ), |ui| {
                        changed |= sheet_output(ui, state, tx);
                    });
                    options_section(ui, SectionSpec::core(
                        "impose_binding",
                        "Binding and creep",
                        "Choose the binding structure and compensate folded signatures for creep.",
                    ), |ui| {
                        changed |= binding_creep(ui, state);
                    });
                    options_section(ui, SectionSpec::advanced(
                        "impose_marks",
                        "Printer marks",
                        "Add production marks only when the cutter, folder, or press workflow needs them.",
                    ), |ui| changed |= marks(ui, state));
                    options_section(ui, SectionSpec::core(
                        "impose_statistics",
                        "Production summary",
                        "Review printer pages, sheets, signatures, and generated output files.",
                    ), |ui| statistics(ui, state));
                    if changed {
                        state.invalidate_preview();
                        state.plan = None;
                        let _ = tx.send(PdfCommand::ImposeCalculateStats {
                            revision: state.preview_revision,
                            options: state.options.clone(),
                        });
                    }
                });
            });
        });
    show_preview(ui, state, tx);
}

fn show_impose_actions(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &pdf_async_runtime::CommandSender,
) {
    let blocked = state
        .preflight_issues
        .iter()
        .any(|issue| issue.severity == pdf_impose::PreflightSeverity::Blocking);
    let generating = state.preview_generation.is_some();
    let has_input = !state.options.input_files.is_empty();
    let preview_ready = has_input && !generating;
    #[cfg(not(target_arch = "wasm32"))]
    let output_ready =
        state.plan.is_some() && !blocked && has_input && !generating && !state.needs_regeneration;
    ui.horizontal(|ui| {
        let preview_label = if generating {
            "Generating preview…"
        } else if state.preview_viewer.is_some() && state.needs_regeneration {
            "Regenerate preview"
        } else {
            "Generate preview"
        };
        if ui
            .add_enabled(preview_ready, egui::Button::new(preview_label))
            .clicked()
        {
            let revision = state.preview_revision;
            state.preview_generation = Some(revision);
            let _ = tx.send(PdfCommand::ImposeGeneratePreview {
                options: state.options.clone(),
                revision,
            });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ui
            .add_enabled(output_ready, egui::Button::new("Generate PDF…"))
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF", &["pdf"])
                .save_file()
        {
            let _ = tx.send(PdfCommand::ImposeGenerate {
                preview_sources: state.plan.as_ref().map_or_else(Vec::new, |plan| {
                    plan.snapshots
                        .iter()
                        .map(pdf_impose::PdfSourceSnapshot::fingerprint)
                        .collect()
                }),
                options: state.options.clone(),
                output_path: path,
            });
        }
    });
    if generating {
        ui.spinner();
        ui.label(
            "Raster previews use 72 ppi edge strips; final output uses the selected resolution.",
        );
    } else if state.preview_viewer.is_some() && state.needs_regeneration {
        notice(
            ui,
            NoticeKind::Warning,
            "Preview is out of date. Regenerate it to show the current settings.",
        );
    }
    if blocked {
        notice(
            ui,
            NoticeKind::Warning,
            "PDF generation is disabled until blocking preflight items are corrected or explicitly accepted.",
        );
    }
}

fn input_and_preflight(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &pdf_async_runtime::CommandSender,
) {
    #[cfg(not(target_arch = "wasm32"))]
    if ui.button("Add source PDFs…").clicked()
        && let Some(paths) = rfd::FileDialog::new()
            .add_filter("PDF", &["pdf"])
            .pick_files()
    {
        for path in paths {
            if !state.options.input_files.contains(&path) {
                state.options.input_files.push(path);
            }
        }
        state.invalidate_preview();
        state.plan = None;
        let _ = tx.send(PdfCommand::ImposeCalculateStats {
            revision: state.preview_revision,
            options: state.options.clone(),
        });
    }
    if crate::ui_components::FileListEditor::new(&mut state.options.input_files).show(ui) {
        state.invalidate_preview();
        state.plan = None;
        state.preflight_issues.clear();
        let _ = tx.send(PdfCommand::ImposeCalculateStats {
            revision: state.preview_revision,
            options: state.options.clone(),
        });
    }
    for issue in group_preflight_issues(&state.preflight_issues) {
        issue_label(ui, &issue);
    }
}

fn issue_label(ui: &mut egui::Ui, issue: &PreflightIssue) {
    let color = match issue.severity {
        pdf_impose::PreflightSeverity::Blocking => crate::theme::VERMILION,
        pdf_impose::PreflightSeverity::Warning => crate::theme::BRASS,
    };
    ui.colored_label(
        color,
        format!(
            "{}{}",
            issue.page.map_or(String::new(), |p| format!("Page {p}: ")),
            issue.message
        ),
    );
}

fn finish_scaling(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let p = &mut state.options.production;
    let mut changed = false;
    let mut basis = match p.finish_size {
        FinishSizeBasis::ExplicitTrimBox => 0,
        FinishSizeBasis::CropBoxOverride => 1,
        FinishSizeBasis::MediaBoxOverride => 2,
        FinishSizeBasis::Custom(_) => 3,
    };
    changed |= egui::ComboBox::from_label("Finished size basis")
        .selected_text(
            [
                "Explicit TrimBox",
                "CropBox override",
                "MediaBox override",
                "Custom finish",
            ][basis],
        )
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut basis, 0, "Explicit TrimBox")
                .changed()
                | ui.selectable_value(&mut basis, 1, "CropBox override")
                    .changed()
                | ui.selectable_value(&mut basis, 2, "MediaBox override")
                    .changed()
                | ui.selectable_value(&mut basis, 3, "Custom finish")
                    .changed()
        })
        .inner
        .unwrap_or(false);
    p.finish_size = match (basis, p.finish_size) {
        (0, _) => FinishSizeBasis::ExplicitTrimBox,
        (1, _) => FinishSizeBasis::CropBoxOverride,
        (2, _) => FinishSizeBasis::MediaBoxOverride,
        (3, FinishSizeBasis::Custom(s)) => FinishSizeBasis::Custom(s),
        (3, _) => FinishSizeBasis::Custom(Size::from_mm(148.0, 210.0)),
        _ => unreachable!(),
    };
    if let FinishSizeBasis::Custom(mut size) = p.finish_size {
        let mut w = size.width.mm();
        let mut h = size.height.mm();
        changed |= ui
            .add(
                egui::DragValue::new(&mut w)
                    .suffix(" mm")
                    .prefix("Width ")
                    .range(1.0..=2000.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::DragValue::new(&mut h)
                    .suffix(" mm")
                    .prefix("Height ")
                    .range(1.0..=2000.0),
            )
            .changed();
        size = Size::from_mm(w, h);
        p.finish_size = FinishSizeBasis::Custom(size);
    }
    let mut scaling = match p.scaling {
        ScalingPolicy::ActualSize => 0,
        ScalingPolicy::FitFinish => 1,
        ScalingPolicy::FillFinish => 2,
        ScalingPolicy::FitBleed => 3,
        ScalingPolicy::FillBleed => 4,
        ScalingPolicy::Custom { .. } => 5,
    };
    changed |= egui::ComboBox::from_label("Scaling")
        .selected_text(
            [
                "100%",
                "Fit finish",
                "Fill finish",
                "Fit bleed",
                "Fill bleed",
                "Custom X/Y",
            ][scaling],
        )
        .show_ui(ui, |ui| {
            let mut c = false;
            for (i, n) in [
                "100%",
                "Fit finish",
                "Fill finish",
                "Fit bleed",
                "Fill bleed",
                "Custom X/Y",
            ]
            .iter()
            .enumerate()
            {
                c |= ui.selectable_value(&mut scaling, i, *n).changed();
            }
            c
        })
        .inner
        .unwrap_or(false);
    p.scaling = match (scaling, p.scaling) {
        (0, _) => ScalingPolicy::ActualSize,
        (1, _) => ScalingPolicy::FitFinish,
        (2, _) => ScalingPolicy::FillFinish,
        (3, _) => ScalingPolicy::FitBleed,
        (4, _) => ScalingPolicy::FillBleed,
        (
            5,
            ScalingPolicy::Custom {
                x_percent,
                y_percent,
            },
        ) => ScalingPolicy::Custom {
            x_percent,
            y_percent,
        },
        (5, _) => ScalingPolicy::Custom {
            x_percent: 100.0,
            y_percent: 100.0,
        },
        _ => unreachable!(),
    };
    egui::ComboBox::from_label("Alignment")
        .selected_text(match p.alignment {
            PageAlignment::TopLeft => "Top left",
            PageAlignment::Top => "Top",
            PageAlignment::TopRight => "Top right",
            PageAlignment::Left => "Left",
            PageAlignment::Center => "Center",
            PageAlignment::Right => "Right",
            PageAlignment::BottomLeft => "Bottom left",
            PageAlignment::Bottom => "Bottom",
            PageAlignment::BottomRight => "Bottom right",
        })
        .show_ui(ui, |ui| {
            for (value, label) in [
                (PageAlignment::TopLeft, "Top left"),
                (PageAlignment::Top, "Top"),
                (PageAlignment::TopRight, "Top right"),
                (PageAlignment::Left, "Left"),
                (PageAlignment::Center, "Center"),
                (PageAlignment::Right, "Right"),
                (PageAlignment::BottomLeft, "Bottom left"),
                (PageAlignment::Bottom, "Bottom"),
                (PageAlignment::BottomRight, "Bottom right"),
            ] {
                changed |= ui
                    .selectable_value(&mut p.alignment, value, label)
                    .changed();
            }
        });
    if let ScalingPolicy::Custom {
        mut x_percent,
        mut y_percent,
    } = p.scaling
    {
        changed |= ui
            .add(
                egui::DragValue::new(&mut x_percent)
                    .prefix("X scale ")
                    .suffix("%")
                    .range(1.0..=1000.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::DragValue::new(&mut y_percent)
                    .prefix("Y scale ")
                    .suffix("%")
                    .range(1.0..=1000.0),
            )
            .changed();
        p.scaling = ScalingPolicy::Custom {
            x_percent,
            y_percent,
        };
    }
    changed
}

fn bleed_spacing(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let p = &mut state.options.production;
    let mut mm = [
        p.bleed.required.top.mm(),
        p.bleed.required.bottom.mm(),
        p.bleed.required.left.mm(),
        p.bleed.required.right.mm(),
    ];
    let mut changed = false;
    let mut independent = !state.bleed_linked;
    if ui
        .checkbox(&mut independent, "Set cut edges independently")
        .changed()
    {
        state.bleed_linked = !independent;
        if state.bleed_linked {
            let required = mm.into_iter().fold(0.0, f64::max);
            mm = [required; 4];
            changed = true;
        }
    }
    if state.bleed_linked {
        let mut required = mm.into_iter().fold(0.0, f64::max);
        if ui
            .add(
                egui::DragValue::new(&mut required)
                    .prefix("Cut-edge bleed ")
                    .suffix(" mm")
                    .range(0.0..=50.0),
            )
            .changed()
        {
            mm = [required; 4];
            changed = true;
        }
    } else {
        for (i, name) in ["Top", "Bottom", "Inside", "Outside"].iter().enumerate() {
            changed |= ui
                .add(
                    egui::DragValue::new(&mut mm[i])
                        .prefix(format!("{name} cut edge "))
                        .suffix(" mm")
                        .range(0.0..=50.0),
                )
                .changed();
        }
    }
    ui.label("Applied only where an edge is cut. Fold and spine edges always use 0 mm bleed.");
    p.bleed.required = Insets::from_mm(mm[0], mm[1], mm[2], mm[3]);
    changed |= ui
        .checkbox(
            &mut p.bleed.accept_insufficient,
            "Accept insufficient supplied bleed",
        )
        .changed();
    let mut repair = p.bleed.repair;
    egui::ComboBox::from_label("Repair")
        .selected_text(match repair {
            BleedRepair::None => "None",
            BleedRepair::VectorMirror => "Vector mirror",
            BleedRepair::RasterMirror => "Raster mirror",
            BleedRepair::RasterRepeatEdge => "Raster repeat edge",
        })
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut repair, BleedRepair::None, "None")
                .changed();
            changed |= ui
                .selectable_value(&mut repair, BleedRepair::VectorMirror, "Vector mirror")
                .changed();
            #[cfg(not(target_arch = "wasm32"))]
            {
                changed |= ui
                    .selectable_value(&mut repair, BleedRepair::RasterMirror, "Raster mirror")
                    .changed();
                changed |= ui
                    .selectable_value(
                        &mut repair,
                        BleedRepair::RasterRepeatEdge,
                        "Raster repeat edge",
                    )
                    .changed();
            }
        });
    p.bleed.repair = repair;
    if matches!(
        repair,
        BleedRepair::RasterMirror | BleedRepair::RasterRepeatEdge
    ) {
        changed |= ui
            .add(
                egui::DragValue::new(&mut p.bleed.raster_resolution.0)
                    .prefix("Repair resolution ")
                    .suffix(" ppi")
                    .range(72..=2400),
            )
            .changed();
        ui.colored_label(
            crate::theme::BRASS,
            "Synthetic strips are embedded as lossless RGB raster content.",
        );
    }
    let mut gap = match p.page_gap {
        PageGap::AutomaticDoubleCut => 0,
        PageGap::Custom(_) => 1,
        PageGap::SingleCut => 2,
    };
    let signature_trim_out = p.binding.uses_signatures() && p.arrangement != PageArrangement::Folio;
    let gap_applies = !p.binding.uses_signatures() || signature_trim_out;
    let labels = if signature_trim_out {
        ["Automatic trim-out", "Custom", "No trim-out / cut on fold"]
    } else {
        ["Automatic double cut", "Custom", "Single cut / overlap"]
    };
    ui.add_enabled_ui(gap_applies, |ui| {
        egui::ComboBox::from_label(if signature_trim_out {
            "Fold trim-out gap"
        } else {
            "Page gap"
        })
        .selected_text(labels[gap])
        .show_ui(ui, |ui| {
            changed |= ui.selectable_value(&mut gap, 0, labels[0]).changed();
            changed |= ui.selectable_value(&mut gap, 1, labels[1]).changed();
            changed |= ui.selectable_value(&mut gap, 2, labels[2]).changed();
        });
    });
    if gap_applies {
        p.page_gap = match (gap, p.page_gap) {
            (0, _) => PageGap::AutomaticDoubleCut,
            (1, PageGap::Custom(v)) => PageGap::Custom(v),
            (1, _) => PageGap::Custom(Length::from_mm(6.0)),
            (2, _) => PageGap::SingleCut,
            _ => unreachable!(),
        };
        if let PageGap::Custom(mut value) = p.page_gap {
            let mut millimeters = value.mm();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut millimeters)
                        .prefix(if signature_trim_out {
                            "Trim-out gap "
                        } else {
                            "Page gap "
                        })
                        .suffix(" mm")
                        .range(0.0..=100.0),
                )
                .changed();
            value = Length::from_mm(millimeters);
            p.page_gap = PageGap::Custom(value);
        }
    }
    if signature_trim_out {
        ui.weak("The fold is centered between two finished trim edges; the folded waste strip is removed after binding.");
    } else if p.binding.uses_signatures() {
        ui.weak("Folio retains its only internal fold as the spine, so no trim-out gap is needed.");
    }
    changed
}

fn sheet_output(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &pdf_async_runtime::CommandSender,
) -> bool {
    let resolved_sheet = state
        .plan
        .as_ref()
        .map_or(state.options.production.press_sheet, |plan| {
            plan.options.press_sheet
        });
    let p = &mut state.options.production;
    let mut changed = press_sheet_controls(
        ui,
        &mut p.press_sheet,
        &mut state.press_sheet_custom,
        &mut p.press_sheet_orientation,
    );
    let mut automatic = matches!(p.press_margins, PressMargins::Automatic);
    changed |= ui
        .checkbox(&mut automatic, "No non-printable press margins")
        .changed();
    p.press_margins = if automatic {
        PressMargins::Automatic
    } else {
        match p.press_margins {
            PressMargins::Manual(i) => PressMargins::Manual(i),
            PressMargins::Automatic => PressMargins::Manual(Insets::uniform(Length::from_mm(5.0))),
        }
    };
    if let PressMargins::Manual(mut insets) = p.press_margins {
        ui.label("Artwork, bleed and marks must stay outside these non-printable areas.");
        let mut values = [
            insets.top.mm(),
            insets.bottom.mm(),
            insets.left.mm(),
            insets.right.mm(),
        ];
        for (i, label) in ["Top", "Bottom", "Left", "Right"].iter().enumerate() {
            changed |= ui
                .add(
                    egui::DragValue::new(&mut values[i])
                        .prefix(format!("{label} press margin "))
                        .suffix(" mm")
                        .range(0.0..=100.0),
                )
                .changed();
        }
        insets = Insets::from_mm(values[0], values[1], values[2], values[3]);
        p.press_margins = PressMargins::Manual(insets);
    }
    if p.press_margins_need_review {
        ui.colored_label(
            crate::theme::BRASS,
            "Migrated margins need review under the non-printable-area rule.",
        );
        if ui.button("Accept reviewed press margins").clicked() {
            p.press_margins_need_review = false;
            changed = true;
        }
    }
    egui::ComboBox::from_label("Output organization")
        .selected_text(match p.output {
            OutputPlan::DuplexInterleaved => "Duplex interleaved",
            OutputPlan::SeparateFrontBack => "Separate front/back files",
            OutputPlan::Simplex => "Simplex",
        })
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(
                    &mut p.output,
                    OutputPlan::DuplexInterleaved,
                    "Duplex interleaved",
                )
                .changed();
            changed |= ui
                .selectable_value(
                    &mut p.output,
                    OutputPlan::SeparateFrontBack,
                    "Separate front/back files",
                )
                .changed();
            ui.add_enabled_ui(!p.binding.uses_signatures(), |ui| {
                changed |= ui
                    .selectable_value(&mut p.output, OutputPlan::Simplex, "Simplex")
                    .changed();
            });
        });
    egui::ComboBox::from_label("Printer duplex flip")
        .selected_text(match p.duplex_flip {
            FlipAxis::LongEdge => "Long edge",
            FlipAxis::ShortEdge => "Short edge",
        })
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut p.duplex_flip, FlipAxis::LongEdge, "Long edge")
                .changed();
            changed |= ui
                .selectable_value(&mut p.duplex_flip, FlipAxis::ShortEdge, "Short edge")
                .changed();
        })
        .response
        .on_hover_text(concat!(
            "Must match the duplex setting in the printer dialog. The back form is registered ",
            "to this physical flip axis and the resolved press-sheet orientation."
        ));
    changed |= crate::ui_components::duplex_calibration_controls(
        ui,
        "impose_duplex_calibration",
        p.output != OutputPlan::Simplex,
        &mut p.duplex_calibration,
        resolved_sheet,
        p.duplex_flip,
        tx,
    );
    egui::ComboBox::from_label("Rotate source pages")
        .selected_text(match p.source_rotation {
            Rotation::None => "None",
            Rotation::Clockwise90 => "90° clockwise",
            Rotation::Clockwise180 => "180°",
            Rotation::Clockwise270 => "270° clockwise",
        })
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut p.source_rotation, Rotation::None, "None")
                .changed();
            changed |= ui
                .selectable_value(
                    &mut p.source_rotation,
                    Rotation::Clockwise90,
                    "90° clockwise",
                )
                .changed();
            changed |= ui
                .selectable_value(&mut p.source_rotation, Rotation::Clockwise180, "180°")
                .changed();
            changed |= ui
                .selectable_value(
                    &mut p.source_rotation,
                    Rotation::Clockwise270,
                    "270° clockwise",
                )
                .changed();
        })
        .response
        .on_hover_text(concat!(
            "Rotates every source page before imposition. Required quarto and octavo ",
            "folding rotations are applied independently."
        ));
    changed
}

fn press_sheet_controls(
    ui: &mut egui::Ui,
    size: &mut Size,
    custom_mode: &mut bool,
    orientation_mode: &mut PressSheetOrientationMode,
) -> bool {
    let (inferred_paper, mut orientation) = infer_press_sheet(*size);
    if matches!(inferred_paper, PaperSize::Custom { .. }) {
        *custom_mode = true;
    }
    let mut paper = if *custom_mode {
        PaperSize::Custom {
            width_mm: size.width.mm() as f32,
            height_mm: size.height.mm() as f32,
        }
    } else {
        inferred_paper
    };
    let original_paper = paper;
    let original_orientation = orientation;
    let custom = PaperSize::Custom {
        width_mm: size.width.mm() as f32,
        height_mm: size.height.mm() as f32,
    };
    egui::ComboBox::from_label("Press sheet")
        .selected_text(paper.name())
        .show_ui(ui, |ui| {
            for &(value, label) in crate::ui_components::STANDARD_PAPER_SIZES {
                ui.selectable_value(&mut paper, value, label);
            }
            ui.selectable_value(&mut paper, custom, "Custom");
        });
    if paper != original_paper {
        *custom_mode = matches!(paper, PaperSize::Custom { .. });
    }
    let mut changed = paper != original_paper;
    let mut manual_orientation = matches!(orientation_mode, PressSheetOrientationMode::Manual);
    if ui
        .checkbox(
            &mut manual_orientation,
            "Override automatic press-sheet orientation",
        )
        .on_hover_text(concat!(
            "Automatic orientation matches the selected sheet to the finished-page grid. ",
            "For portrait pages this normally means landscape Folio, portrait Quarto, ",
            "and landscape Octavo."
        ))
        .changed()
    {
        *orientation_mode = if manual_orientation {
            PressSheetOrientationMode::Manual
        } else {
            PressSheetOrientationMode::Automatic
        };
        changed = true;
    }
    if matches!(paper, PaperSize::Custom { .. }) {
        let mut width = size.width.mm();
        let mut height = size.height.mm();
        changed |= ui
            .add(
                egui::DragValue::new(&mut width)
                    .prefix("Custom width ")
                    .suffix(" mm")
                    .range(1.0..=5_000.0),
            )
            .changed();
        changed |= ui
            .add(
                egui::DragValue::new(&mut height)
                    .prefix("Custom height ")
                    .suffix(" mm")
                    .range(1.0..=5_000.0),
            )
            .changed();
        *size = Size::from_mm(width, height);
        if manual_orientation && ui.button("Swap width / height").clicked() {
            *size = Size::new(size.height, size.width);
            changed = true;
        } else if !manual_orientation {
            ui.weak("Orientation: automatic from finished page and arrangement");
        }
    } else if manual_orientation {
        ui.horizontal(|ui| {
            ui.label("Orientation");
            ui.selectable_value(&mut orientation, Orientation::Portrait, "Portrait");
            ui.selectable_value(&mut orientation, Orientation::Landscape, "Landscape");
        });
        if paper != original_paper || orientation != original_orientation {
            let (width, height) = paper.dimensions_with_orientation(orientation);
            *size = Size::from_mm(f64::from(width), f64::from(height));
            changed = true;
        }
    } else if paper != original_paper {
        let (width, height) = paper.dimensions_with_orientation(Orientation::Portrait);
        *size = Size::from_mm(f64::from(width), f64::from(height));
    } else {
        ui.weak("Orientation: automatic from finished page and arrangement");
    }
    changed
}

fn infer_press_sheet(size: Size) -> (PaperSize, Orientation) {
    const TOLERANCE_MM: f64 = 0.05;
    for &(paper, _) in crate::ui_components::STANDARD_PAPER_SIZES {
        let (portrait_width, portrait_height) = paper.dimensions_mm();
        for orientation in [Orientation::Portrait, Orientation::Landscape] {
            let (width, height) = match orientation {
                Orientation::Portrait => (portrait_width, portrait_height),
                Orientation::Landscape => (portrait_height, portrait_width),
            };
            if (size.width.mm() - f64::from(width)).abs() <= TOLERANCE_MM
                && (size.height.mm() - f64::from(height)).abs() <= TOLERANCE_MM
            {
                return (paper, orientation);
            }
        }
    }
    (
        PaperSize::Custom {
            width_mm: size.width.mm() as f32,
            height_mm: size.height.mm() as f32,
        },
        Orientation::Portrait,
    )
}

fn signature_override(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<usize>,
    calculated: usize,
    maximum: usize,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let mut enabled = value.is_some();
        if ui.checkbox(&mut enabled, "Override").changed() {
            *value = enabled.then_some(calculated.min(maximum).max(1));
            changed = true;
        }
        if let Some(value) = value {
            changed |= ui
                .add(egui::DragValue::new(value).range(1..=maximum))
                .changed();
        } else {
            ui.label(calculated.to_string());
        }
    });
    changed
}

fn binding_creep(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let source_pages = state
        .plan
        .as_ref()
        .map_or(0, |plan| plan.statistics.source_pages);
    let p = &mut state.options.production;
    let mut changed = false;
    egui::ComboBox::from_label("Binding")
        .selected_text(match p.binding {
            BindingType::SaddleStitch => "Saddle stitch",
            BindingType::SewnCase => "Sewn / case",
            BindingType::GatheredPerfect => "Gathered perfect binding",
            BindingType::LoosePerfect => "Loose-leaf perfect binding",
            BindingType::SideStitch => "Side stitch",
            BindingType::SpiralCoil => "Spiral / coil",
        })
        .show_ui(ui, |ui| {
            for (v, n) in [
                (BindingType::SaddleStitch, "Saddle stitch"),
                (BindingType::SewnCase, "Sewn / case"),
                (BindingType::GatheredPerfect, "Gathered perfect binding"),
                (BindingType::LoosePerfect, "Loose-leaf perfect binding"),
                (BindingType::SideStitch, "Side stitch"),
                (BindingType::SpiralCoil, "Spiral / coil"),
            ] {
                changed |= ui.selectable_value(&mut p.binding, v, n).changed();
            }
        });
    if p.binding.uses_signatures() {
        egui::ComboBox::from_label("Arrangement")
            .selected_text(match p.arrangement {
                PageArrangement::Folio => "Folio",
                PageArrangement::Quarto => "Quarto",
                PageArrangement::Octavo => "Octavo",
            })
            .show_ui(ui, |ui| {
                changed |= ui
                    .selectable_value(&mut p.arrangement, PageArrangement::Folio, "Folio")
                    .changed();
                changed |= ui
                    .selectable_value(&mut p.arrangement, PageArrangement::Quarto, "Quarto")
                    .changed();
                changed |= ui
                    .selectable_value(&mut p.arrangement, PageArrangement::Octavo, "Octavo")
                    .changed();
            });
        changed |= ui
            .add(
                egui::DragValue::new(&mut p.signatures.maximum_sheets)
                    .prefix("Maximum sheets/signature ")
                    .range(1..=64),
            )
            .changed();
        egui::ComboBox::from_label("Signature policy")
            .selected_text(match p.signatures.policy {
                pdf_impose::SignaturePolicy::Balanced => "Balance signatures",
                pdf_impose::SignaturePolicy::PadToSize => "Pad every signature to size",
                pdf_impose::SignaturePolicy::ShortFinal => "Short final signature",
            })
            .show_ui(ui, |ui| {
                for (policy, label) in [
                    (pdf_impose::SignaturePolicy::Balanced, "Balance signatures"),
                    (
                        pdf_impose::SignaturePolicy::PadToSize,
                        "Pad every signature to size",
                    ),
                    (
                        pdf_impose::SignaturePolicy::ShortFinal,
                        "Short final signature",
                    ),
                ] {
                    changed |= ui
                        .selectable_value(&mut p.signatures.policy, policy, label)
                        .changed();
                }
            });
        if p.signatures.policy == pdf_impose::SignaturePolicy::Balanced {
            let schedule = pdf_impose::allocate_signatures(
                source_pages,
                p.arrangement.pages_per_sheet(),
                p.signatures,
                p.creep,
            )
            .unwrap_or_default();
            let minimum = schedule
                .iter()
                .map(pdf_impose::PlannedSignature::sheet_count)
                .min()
                .unwrap_or(1);
            let affected = p
                .signatures
                .last_signatures
                .unwrap_or(schedule.len())
                .min(schedule.len())
                .max(1);
            changed |= signature_override(
                ui,
                "Minimum sheets",
                &mut p.signatures.minimum_sheets,
                minimum,
                p.signatures.maximum_sheets,
            );
            changed |= signature_override(
                ui,
                "Affected signatures",
                &mut p.signatures.last_signatures,
                affected,
                schedule.len().max(1),
            );
        } else {
            p.signatures.minimum_sheets = None;
            p.signatures.last_signatures = None;
        }
        let mut mode = match p.creep {
            CreepOptions::None => 0,
            CreepOptions::ManualTotal { .. } => 1,
            CreepOptions::CaliperEstimate { .. } => 2,
        };
        egui::ComboBox::from_label("Creep")
            .selected_text(["None", "Manual total", "Caliper estimate"][mode])
            .show_ui(ui, |ui| {
                changed |= ui.selectable_value(&mut mode, 0, "None").changed();
                changed |= ui.selectable_value(&mut mode, 1, "Manual total").changed();
                changed |= ui
                    .selectable_value(&mut mode, 2, "Caliper estimate")
                    .changed();
            });
        p.creep = match (mode, p.creep) {
            (0, _) => CreepOptions::None,
            (1, CreepOptions::ManualTotal { total, direction }) => {
                CreepOptions::ManualTotal { total, direction }
            }
            (1, _) => CreepOptions::ManualTotal {
                total: Length::from_mm(1.0),
                direction: CreepDirection::In,
            },
            (2, CreepOptions::CaliperEstimate { caliper, direction }) => {
                CreepOptions::CaliperEstimate { caliper, direction }
            }
            (2, _) => CreepOptions::CaliperEstimate {
                caliper: Length::from_mm(0.1),
                direction: CreepDirection::In,
            },
            _ => unreachable!(),
        };
        match &mut p.creep {
            CreepOptions::ManualTotal { total, .. } => {
                let mut mm = total.mm();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut mm)
                            .prefix("Total creep ")
                            .suffix(" mm")
                            .range(0.0..=20.0),
                    )
                    .changed();
                *total = Length::from_mm(mm);
            }
            CreepOptions::CaliperEstimate { caliper, .. } => {
                let mut mm = caliper.mm();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut mm)
                            .prefix("Paper caliper ")
                            .suffix(" mm")
                            .range(0.01..=2.0),
                    )
                    .changed();
                *caliper = Length::from_mm(mm);
                ui.label(format!(
                    "Maximum-size signature estimate: {:.2} mm (actual totals below)",
                    pdf_impose::signature_total_creep(
                        CreepOptions::CaliperEstimate {
                            caliper: *caliper,
                            direction: CreepDirection::In
                        },
                        p.signatures.maximum_sheets
                    )
                    .mm()
                ));
            }
            CreepOptions::None => {}
        }
        let direction = match &mut p.creep {
            CreepOptions::ManualTotal { direction, .. }
            | CreepOptions::CaliperEstimate { direction, .. } => Some(direction),
            CreepOptions::None => None,
        };
        if let Some(direction) = direction {
            ui.horizontal(|ui| {
                ui.label("Creep direction");
                changed |= ui
                    .selectable_value(direction, CreepDirection::In, "In")
                    .changed();
                changed |= ui
                    .selectable_value(direction, CreepDirection::Out, "Out")
                    .changed();
            });
        }
    }
    changed
}
fn marks(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let binding = state.options.production.binding;
    let required_bleed = state.options.production.bleed.required;
    let minimum_offset = [
        required_bleed.top.mm(),
        required_bleed.bottom.mm(),
        required_bleed.left.mm(),
        required_bleed.right.mm(),
    ]
    .into_iter()
    .fold(0.0, f64::max);
    let m = &mut state.options.production.marks;
    let mut changed = false;
    changed |= ui
        .checkbox(&mut m.trim, "Trim marks")
        .on_hover_text(concat!(
            "Finished cut references. Trim-open folds get one trim edge on each side; ",
            "the retained spine does not get a trim mark."
        ))
        .changed();
    changed |= ui
        .checkbox(&mut m.bleed, "Bleed boundary marks")
        .on_hover_text(
            "Inspection references showing where supplied or synthetic bleed ends. These are not cut lines.",
        )
        .changed();
    changed |= ui
        .checkbox(&mut m.fold, "Fold marks")
        .on_hover_text(concat!(
            "References at the center of every actual planned fold, including folds that ",
            "will later be trimmed open and the retained spine."
        ))
        .changed();
    if binding.uses_signatures() {
        ui.weak(
            "For trim-open folds, enable both Fold marks and Trim marks to show the fold center and its two finished cut edges.",
        );
    }
    changed |= ui
        .checkbox(&mut m.registration, "Registration marks")
        .changed();
    ui.add_enabled_ui(
        matches!(binding, BindingType::SewnCase | BindingType::SaddleStitch),
        |ui| changed |= ui.checkbox(&mut m.sewing, "Sewing marks").changed(),
    );
    ui.add_enabled_ui(binding.uses_signatures(), |ui| {
        changed |= ui.checkbox(&mut m.collation, "Collation marks").changed();
    });
    let mut weight = m.weight.points();
    let mut length = m.length.mm();
    changed |= ui
        .add(
            egui::DragValue::new(&mut weight)
                .prefix("Weight ")
                .suffix(" pt")
                .range(0.05..=5.0),
        )
        .changed();
    changed |= ui
        .add(
            egui::DragValue::new(&mut length)
                .prefix("Length ")
                .suffix(" mm")
                .range(1.0..=50.0),
        )
        .changed();
    changed |= ui
        .add(egui::Slider::new(&mut m.gray, 0.0..=1.0).text("Gray"))
        .changed();
    m.weight = Length::from_points(weight);
    m.length = Length::from_mm(length);
    let mut automatic = matches!(m.offset, MarkOffset::Automatic);
    changed |= ui
        .checkbox(&mut automatic, "Automatic mark offset")
        .changed();
    m.offset = if automatic {
        MarkOffset::Automatic
    } else {
        let mut offset = match m.offset {
            MarkOffset::Custom(value) => value.mm(),
            MarkOffset::Automatic => minimum_offset + 1.0,
        };
        changed |= ui
            .add(
                egui::DragValue::new(&mut offset)
                    .prefix("Mark offset ")
                    .suffix(" mm")
                    .range(minimum_offset..=50.0),
            )
            .changed();
        MarkOffset::Custom(Length::from_mm(offset))
    };
    changed
}
fn statistics(ui: &mut egui::Ui, state: &ImposeState) {
    if let Some(plan) = &state.plan {
        let s = &plan.statistics;
        ui.label(format!(
            "{} source pages · {} physical sheets · {} printer pages{}",
            s.source_pages,
            s.physical_sheets,
            s.printer_pages,
            s.signatures
                .map_or_else(String::new, |count| format!(" · {count} signatures"))
        ));
        if s.blank_pages > 0 {
            ui.label(format!("{} blank pages", s.blank_pages));
        }
        if !plan.signatures.is_empty() {
            ui.label(format!(
                "Signature sheets: {}",
                plan.signatures
                    .iter()
                    .map(|signature| signature.sheet_count().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            for signature in &plan.signatures {
                if signature.total_creep > Length::ZERO {
                    ui.label(format!(
                        "Signature {}: {:.2} mm total creep",
                        signature.index + 1,
                        signature.total_creep.mm()
                    ));
                }
            }
        }
        if s.maximum_creep > Length::ZERO {
            ui.label(format!("Maximum creep: {:.2} mm", s.maximum_creep.mm()));
        }
        ui.label(format!(
            "Effective finish: {:.2} × {:.2} mm",
            plan.finish_size.width.mm(),
            plan.finish_size.height.mm()
        ));
        ui.label(format!("Page gap: {:.2} mm", plan.effective_gap.mm()));
        let clearance = plan.media_clearance;
        if displayed_length_matches(clearance.top, clearance.bottom)
            && displayed_length_matches(clearance.left, clearance.right)
        {
            if displayed_length_matches(clearance.top, clearance.left) {
                ui.label(format!("Media clearance: {:.2} mm", clearance.top.mm()));
            } else {
                ui.label(format!(
                    "Media clearance: {:.2} mm horizontal · {:.2} mm vertical",
                    clearance.left.mm(),
                    clearance.top.mm()
                ));
            }
        } else {
            ui.label(format!(
                "Media clearance T {:.2} / B {:.2} / L {:.2} / R {:.2} mm",
                clearance.top.mm(),
                clearance.bottom.mm(),
                clearance.left.mm(),
                clearance.right.mm()
            ));
        }
        if s.scale.minimum == s.scale.maximum {
            ui.label(format!(
                "Scale: {:.2}% × {:.2}%",
                s.scale.minimum.0, s.scale.minimum.1
            ));
        } else {
            ui.label(format!(
                "Scale range: {:.2}%–{:.2}% × {:.2}%–{:.2}%",
                s.scale.minimum.0, s.scale.maximum.0, s.scale.minimum.1, s.scale.maximum.1
            ));
        }
        ui.label(format!(
            "Synthetic bleed: {} pages · {} edges",
            s.synthetic_bleed_pages, s.synthetic_bleed_edges
        ));
        for group in &s.source_bleed {
            let origin = if group.explicit_bleed_box {
                "explicit BleedBox"
            } else {
                "defaulted BleedBox"
            };
            ui.label(format!(
                "{}: supplied bleed T {:.2} / B {:.2} / L {:.2} / R {:.2} mm ({origin})",
                summarize_pages(&group.pages, s.source_pages),
                group.available.top.mm(),
                group.available.bottom.mm(),
                group.available.left.mm(),
                group.available.right.mm()
            ));
        }
        for group in &s.output_bleed {
            ui.label(format!(
                "{}: effective output bleed T {:.2} / B {:.2} / L {:.2} / R {:.2} mm{}",
                summarize_pages(&group.pages, s.source_pages),
                group.effective.top.mm(), group.effective.bottom.mm(),
                group.effective.left.mm(), group.effective.right.mm(),
                if group.synthetic_edges.iter().any(|edge| *edge) { " (includes synthetic repair)" } else { " (supplied artwork only)" },
            )).on_hover_text(format!(
                "Transformed supplied bleed T {:.2} / B {:.2} / L {:.2} / R {:.2} mm. Accepted shortfalls remain shortfalls.",
                group.supplied.top.mm(), group.supplied.bottom.mm(), group.supplied.left.mm(), group.supplied.right.mm(),
            ));
        }
        let outputs = match state.options.production.output {
            OutputPlan::SeparateFrontBack => "fronts.pdf + backs.pdf",
            _ => "one interleaved PDF",
        };
        ui.label(format!("Output: {outputs}"));
    } else {
        ui.label("Add a source PDF to run preflight.");
    }
}

fn displayed_length_matches(a: Length, b: Length) -> bool {
    (a.mm() - b.mm()).abs() < 0.005
}

fn show_preview(ui: &mut egui::Ui, state: &mut ImposeState, tx: &pdf_async_runtime::CommandSender) {
    let has = !state.options.input_files.is_empty();
    super::preview::show_preview_pane(ui, &mut state.preview_viewer, tx, None, |ui| {
        ui.heading(if has {
            "Preflight ready"
        } else {
            "No input files"
        });
        ui.label(if has {
            "Generate a preview after preflight passes."
        } else {
            "Add PDF files to begin."
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_sheet_inference_recognizes_a3_orientation() {
        assert_eq!(
            infer_press_sheet(Size::from_mm(297.0, 420.0)),
            (PaperSize::A3, Orientation::Portrait)
        );
        assert_eq!(
            infer_press_sheet(Size::from_mm(420.0, 297.0)),
            (PaperSize::A3, Orientation::Landscape)
        );
    }

    #[test]
    fn press_sheet_inference_distinguishes_a3_nobi_from_super_b() {
        assert_eq!(
            infer_press_sheet(Size::from_mm(329.0, 483.0)),
            (PaperSize::A3Nobi, Orientation::Portrait)
        );
        assert_eq!(
            infer_press_sheet(Size::from_mm(482.6, 330.2)),
            (PaperSize::SuperB, Orientation::Landscape)
        );
    }

    #[test]
    fn preflight_groups_repeated_page_findings() {
        let issues: Vec<_> = [1, 2, 3, 5]
            .into_iter()
            .map(|page| PreflightIssue {
                locations: Vec::new(),
                severity: pdf_impose::PreflightSeverity::Blocking,
                page: Some(page),
                message: "top bleed is 0.00 mm; 3.00 mm is required".into(),
            })
            .collect();

        let grouped = group_preflight_issues(&issues);

        assert_eq!(grouped.len(), 1);
        assert_eq!(
            grouped[0].message,
            "Pages 1–3, 5 (4 pages): top bleed is 0.00 mm; 3.00 mm is required"
        );
    }

    #[test]
    fn preflight_keeps_distinct_edge_findings_separate() {
        let issues = vec![
            PreflightIssue {
                locations: Vec::new(),
                severity: pdf_impose::PreflightSeverity::Blocking,
                page: Some(1),
                message: "top bleed missing".into(),
            },
            PreflightIssue {
                locations: Vec::new(),
                severity: pdf_impose::PreflightSeverity::Blocking,
                page: Some(1),
                message: "bottom bleed missing".into(),
            },
        ];

        assert_eq!(group_preflight_issues(&issues).len(), 2);
    }
}
