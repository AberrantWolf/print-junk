mod state;

pub use state::ImposeState;

use eframe::egui;
use pdf_async_runtime::{PdfCommand, PreflightIssue};
use pdf_impose::{
    BindingType, BleedRepair, CreepDirection, CreepOptions, FinishSizeBasis, MarkOffset,
    OutputPlan, PageAlignment, PageArrangement, PageGap, PressMargins, Rotation, ScalingPolicy,
    group_preflight_issues, summarize_pages,
};
use pdf_units::{Insets, Length, Orientation, PaperSize, Size};
use tokio::sync::mpsc;

pub fn show_impose(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &mpsc::UnboundedSender<PdfCommand>,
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
                    if let Some(notice) = state.migration_notice.take() {
                        ui.colored_label(egui::Color32::YELLOW, notice);
                    }
                    let mut changed = false;
                    section(ui, "Preflight", |ui| input_and_preflight(ui, state, tx));
                    section(ui, "Finished size and scaling", |ui| {
                        changed |= finish_scaling(ui, state);
                    });
                    section(ui, "Bleed and page spacing", |ui| {
                        changed |= bleed_spacing(ui, state);
                    });
                    section(ui, "Sheet and duplex output", |ui| {
                        changed |= sheet_output(ui, state);
                    });
                    section(ui, "Binding and creep", |ui| {
                        changed |= binding_creep(ui, state);
                    });
                    section(ui, "Marks", |ui| changed |= marks(ui, state));
                    section(ui, "Statistics / output files", |ui| statistics(ui, state));
                    if changed {
                        state.invalidate_preview();
                        state.plan = None;
                        let _ = tx.send(PdfCommand::ImposeCalculateStats {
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
    tx: &mpsc::UnboundedSender<PdfCommand>,
) {
    let blocked = state
        .preflight_issues
        .iter()
        .any(|issue| issue.severity == pdf_impose::PreflightSeverity::Blocking);
    let generating = state.preview_generation.is_some();
    let has_input = !state.options.input_files.is_empty();
    let preview_ready = has_input && !generating;
    #[cfg(not(target_arch = "wasm32"))]
    let output_ready = state.plan.is_some() && !blocked && has_input && !generating;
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
        ui.colored_label(
            egui::Color32::YELLOW,
            "Preview is out of date. Regenerate it to show the current settings.",
        );
    }
    if blocked {
        ui.colored_label(
            egui::Color32::RED,
            "PDF generation is disabled until blocking preflight items are corrected or explicitly accepted.",
        );
    }
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, body);
}

fn input_and_preflight(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &mpsc::UnboundedSender<PdfCommand>,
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
            options: state.options.clone(),
        });
    }
    if crate::ui_components::FileListEditor::new(&mut state.options.input_files).show(ui) {
        state.invalidate_preview();
        state.plan = None;
        state.preflight_issues.clear();
        let _ = tx.send(PdfCommand::ImposeCalculateStats {
            options: state.options.clone(),
        });
    }
    for issue in group_preflight_issues(&state.preflight_issues) {
        issue_label(ui, &issue);
    }
}

fn issue_label(ui: &mut egui::Ui, issue: &PreflightIssue) {
    let color = match issue.severity {
        pdf_impose::PreflightSeverity::Blocking => egui::Color32::RED,
        pdf_impose::PreflightSeverity::Warning => egui::Color32::YELLOW,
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
        .selected_text(format!("{:?}", p.alignment))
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
        .selected_text(format!("{repair:?}"))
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
            egui::Color32::YELLOW,
            "Synthetic strips are embedded as lossless RGB raster content.",
        );
    }
    let mut gap = match p.page_gap {
        PageGap::AutomaticDoubleCut => 0,
        PageGap::Custom(_) => 1,
        PageGap::SingleCut => 2,
    };
    egui::ComboBox::from_label("Page gap")
        .selected_text(["Automatic double cut", "Custom", "Single cut / overlap"][gap])
        .show_ui(ui, |ui| {
            changed |= ui
                .selectable_value(&mut gap, 0, "Automatic double cut")
                .changed();
            changed |= ui.selectable_value(&mut gap, 1, "Custom").changed();
            changed |= ui
                .selectable_value(&mut gap, 2, "Single cut / overlap")
                .changed();
        });
    p.page_gap = match (gap, p.page_gap) {
        (0, _) => PageGap::AutomaticDoubleCut,
        (1, PageGap::Custom(v)) => PageGap::Custom(v),
        (1, _) => PageGap::Custom(Length::from_mm(6.0)),
        (2, _) => PageGap::SingleCut,
        _ => unreachable!(),
    };
    changed
}

fn sheet_output(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let mut changed = press_sheet_controls(
        ui,
        &mut state.options.production.press_sheet,
        &mut state.press_sheet_custom,
    );
    let p = &mut state.options.production;
    let mut automatic = matches!(p.press_margins, PressMargins::Automatic);
    changed |= ui
        .checkbox(
            &mut automatic,
            "Automatically reserve space for marks and bleed",
        )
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
    egui::ComboBox::from_label("Output organization")
        .selected_text(format!("{:?}", p.output))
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
    egui::ComboBox::from_label("Source rotation")
        .selected_text(format!("{:?}", p.source_rotation))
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
        });
    changed
}

fn press_sheet_controls(ui: &mut egui::Ui, size: &mut Size, custom_mode: &mut bool) -> bool {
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
    } else {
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

fn binding_creep(ui: &mut egui::Ui, state: &mut ImposeState) -> bool {
    let p = &mut state.options.production;
    let mut changed = false;
    egui::ComboBox::from_label("Binding")
        .selected_text(format!("{:?}", p.binding))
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
            .selected_text(format!("{:?}", p.arrangement))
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
                egui::DragValue::new(&mut p.sheets_per_signature)
                    .prefix("Sheets/signature ")
                    .range(1..=64),
            )
            .changed();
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
                    "Estimated total: {:.2} mm",
                    caliper.mm() * std::f64::consts::PI / 2.0
                        * p.sheets_per_signature.saturating_sub(1) as f64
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
        .on_hover_text("Cut references only; never drawn on fold or spine edges.")
        .changed();
    changed |= ui
        .checkbox(&mut m.bleed, "Bleed boundary marks")
        .on_hover_text(
            "Inspection references showing where supplied or synthetic bleed ends. These are not cut lines.",
        )
        .changed();
    changed |= ui
        .checkbox(&mut m.fold, "Fold marks")
        .on_hover_text("References for actual planned folds, including the folio spine.")
        .changed();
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

fn show_preview(
    ui: &mut egui::Ui,
    state: &mut ImposeState,
    tx: &mpsc::UnboundedSender<PdfCommand>,
) {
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
                severity: pdf_impose::PreflightSeverity::Blocking,
                page: Some(1),
                message: "top bleed missing".into(),
            },
            PreflightIssue {
                severity: pdf_impose::PreflightSeverity::Blocking,
                page: Some(1),
                message: "bottom bleed missing".into(),
            },
        ];

        assert_eq!(group_preflight_issues(&issues).len(), 2);
    }
}
