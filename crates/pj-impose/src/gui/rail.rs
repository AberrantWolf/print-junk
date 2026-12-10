//! Task-ordered Left Rail for `pj-impose`:
//! 1. Sources, Curation & Preflight (with 1-click `PreflightFix` actions)
//! 2. Binding & Signatures (with painted folding tiles & live schedule bar)
//! 3. Sheet & Page Fit (with first-class Sheet-to-Page Auto-Sizer)
//! 4. Finishing, Creep & Output

use eframe::egui;
use pj_imposition::{
    BindingDirection, BindingType, BleedRepair, CreepDirection, CreepOptions, FinishSizeBasis,
    ImpositionJobOptions, ImpositionPlan, OutputPlan, PageAlignment, PreflightSeverity,
    PressMargins, PressSheetOrientationMode, ProductionMarks, ScalingPolicy, SignaturePolicy,
    SpreadSplitMode, group_preflight_issues, parse_one_based_ranges,
};
use pj_ui_kit::{
    theme::{NEWSPRINT, SAGE_OK},
    widgets::{
        FileListEditor, NoticeKind, STANDARD_PAPER_SIZES, SectionSpec, actionable_notice,
        assumption_chip, button_group, enum_combo, form, form_row, form_row_info, format_size,
        length_field, notice, num_field, options_section, selectable_pill, wrapped_checkbox,
    },
};
use pj_units::{Insets, Length, MeasurementUnit, Orientation, PaperSize, PaperStockPreset, Size};

use super::schematics::{arrangement_tiles, flat_arrangement_tiles, signature_schedule_bar};

#[derive(Default)]
pub struct RailUiState {
    pub selected_source_idx: usize,
    pub blank_before_text: String,
    pub synced_blank_vec: Vec<usize>,
}

pub struct RailOutcome {
    pub sources_changed: bool,
    pub options_changed: bool,
    pub pick_pdfs_clicked: bool,
}

pub fn show_left_rail(
    ui: &mut egui::Ui,
    rail_state: &mut RailUiState,
    job: &mut ImpositionJobOptions,
    plan: Option<&ImpositionPlan>,
    plan_error: Option<&str>,
    epub_notice: Option<&str>,
    unit: MeasurementUnit,
) -> RailOutcome {
    let mut out = RailOutcome {
        sources_changed: false,
        options_changed: false,
        pick_pdfs_clicked: false,
    };

    if rail_state.synced_blank_vec != job.production.blank_pages_before {
        rail_state
            .synced_blank_vec
            .clone_from(&job.production.blank_pages_before);
        rail_state.blank_before_text = job
            .production
            .blank_pages_before
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
    }

    // =========================================================================
    // 1. Sources, Curation & Preflight
    // =========================================================================
    options_section(
        ui,
        SectionSpec::plain("imp_sources", "1. Sources & Preflight", true),
        |ui| {
            ui.horizontal(|ui| {
                if ui.button("+ Add PDFs…").clicked() {
                    out.pick_pdfs_clicked = true;
                }
                if !job.input_files.is_empty() && ui.button("Clear").clicked() {
                    job.input_files.clear();
                    job.source_specs.clear();
                    out.sources_changed = true;
                }
            });

            if let Some(epub_msg) = epub_notice {
                ui.add_space(4.0);
                notice(ui, NoticeKind::Warning, epub_msg);
            }

            let prev_files = job.input_files.clone();
            let (list_changed, clicked_idx) = FileListEditor::new(&mut job.input_files).show(ui);
            if let Some(idx) = clicked_idx {
                rail_state.selected_source_idx = idx;
            }
            if list_changed {
                // Keep source_specs aligned when files are reordered or removed.
                let old_pairs: Vec<_> = prev_files
                    .into_iter()
                    .zip(std::mem::take(&mut job.source_specs))
                    .collect();
                job.source_specs = job
                    .input_files
                    .iter()
                    .map(|p| {
                        old_pairs
                            .iter()
                            .find(|(op, _)| op == p)
                            .map_or_default(|(_, s)| s.clone())
                    })
                    .collect();
                out.sources_changed = true;
            }

            if !job.input_files.is_empty() {
                job.sync_specs_len();
                rail_state.selected_source_idx = rail_state
                    .selected_source_idx
                    .min(job.input_files.len().saturating_sub(1));

                ui.collapsing("Source Curation, Covers & Flyleaves", |ui| {
                    if job.input_files.len() > 1 {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Editing:");
                            for (i, p) in job.input_files.iter().enumerate() {
                                let name = p
                                    .file_name()
                                    .map_or_else(|| format!("#{}", i + 1), |n| n.to_string_lossy().into_owned());
                                if ui
                                    .selectable_label(rail_state.selected_source_idx == i, name)
                                    .clicked()
                                {
                                    rail_state.selected_source_idx = i;
                                }
                            }
                        });
                    }

                    let spec = job.spec_for_mut(rail_state.selected_source_idx);
                    form(ui, "source_curation_form", |ui| {
                        out.options_changed |= form_row_info(
                            ui,
                            "Page Range",
                            "1-based selection (e.g. `2-120` or `1, 3, 5-12`). Leave blank for all pages.",
                            |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut spec.page_range)
                                        .hint_text("All pages (e.g. 2-120)"),
                                )
                                .changed()
                            },
                        );
                        out.options_changed |= form_row(ui, "Covers", |ui| {
                            let mut c = false;
                            ui.horizontal_wrapped(|ui| {
                                c |= ui
                                    .checkbox(&mut spec.skip_first_page, "Skip Page 1 (Front Cover)")
                                    .changed();
                                c |= ui
                                    .checkbox(&mut spec.skip_last_page, "Skip Last (Back Cover)")
                                    .changed();
                            });
                            c
                        });
                        out.options_changed |= form_row_info(
                            ui,
                            "2-Up Scans",
                            "Split wide scanned reader spreads down the center gutter into individual book pages.",
                            |ui| {
                                button_group(
                                    ui,
                                    &mut spec.split_spreads,
                                    &[
                                        (SpreadSplitMode::Off, "Off"),
                                        (SpreadSplitMode::LandscapeOnly, "Wide Spreads"),
                                        (SpreadSplitMode::AllPages, "All Pages"),
                                    ],
                                )
                            },
                        );
                        out.options_changed |= form_row_info(
                            ui,
                            "Crop Margins",
                            "Shave uniform excessive outer whitespace off source pages before imposition.",
                            |ui| {
                                let mut uniform = spec.trim_whitespace.top;
                                let changed = length_field(ui, &mut uniform, unit, 0.0..=50.0);
                                if changed {
                                    spec.trim_whitespace = Insets::uniform(uniform);
                                }
                                changed
                            },
                        );
                    });

                    ui.separator();
                    form(ui, "flyleaves_form", |ui| {
                        out.options_changed |= form_row_info(
                            ui,
                            "Flyleaves",
                            "Blank endpaper protection leaves (1 leaf = 2 blank book pages) at front/back of book block.",
                            |ui| {
                                let mut c = false;
                                ui.horizontal(|ui| {
                                    ui.label("Front");
                                    c |= num_field(
                                        ui,
                                        &mut job.production.front_flyleaves,
                                        0..=8,
                                        " lf",
                                    );
                                    ui.label("Back");
                                    c |= num_field(
                                        ui,
                                        &mut job.production.back_flyleaves,
                                        0..=8,
                                        " lf",
                                    );
                                });
                                c
                            },
                        );
                        out.options_changed |= form_row_info(
                            ui,
                            "Parity Blanks",
                            "1-based content page numbers before which a single blank page is inserted (e.g. `2` so Page 1 is followed by a blank verso).",
                            |ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut rail_state.blank_before_text)
                                        .hint_text("None (Page 1 = Recto)"),
                                );
                                if resp.changed()
                                    && let Ok(parsed) = parse_one_based_ranges(
                                        &rail_state.blank_before_text,
                                        100_000,
                                    )
                                {
                                    let next = if rail_state.blank_before_text.trim().is_empty() {
                                        Vec::new()
                                    } else {
                                        parsed
                                    };
                                    job.production.blank_pages_before.clone_from(&next);
                                    rail_state.synced_blank_vec = next;
                                    return true;
                                }
                                false
                            },
                        );
                    });
                });
            }

            if let Some(err) = plan_error {
                ui.add_space(4.0);
                notice(ui, NoticeKind::Error, err);
            } else if let Some(plan) = plan {
                ui.add_space(4.0);
                // Tier-1 transparent assumptions
                let is_auto_sized =
                    matches!(job.production.finish_size, FinishSizeBasis::FitSheet { .. });
                for assumed in &plan.assumptions {
                    let revert_btn = (is_auto_sized
                        && assumed.summary.to_ascii_lowercase().contains("sheet"))
                    .then_some("Use 100% Trim");
                    if assumption_chip(
                        ui,
                        &format!("{}: {}", assumed.summary, assumed.detail),
                        revert_btn,
                    ) {
                        job.production.finish_size = FinishSizeBasis::Auto;
                        job.production.scaling = ScalingPolicy::ActualSize;
                        out.options_changed = true;
                    }
                }

                // Tier-2/3 grouped preflight findings with 1-click fixes
                let grouped = group_preflight_issues(&plan.issues);
                if grouped.is_empty() {
                    ui.label(
                        egui::RichText::new(format!(
                            "✓ Preflight clean · {} book pages → {} physical sheets",
                            plan.statistics.source_pages, plan.statistics.physical_sheets
                        ))
                        .color(SAGE_OK)
                        .size(12.0),
                    );
                } else {
                    for issue in &grouped {
                        let kind = match issue.severity {
                            PreflightSeverity::Warning => NoticeKind::Warning,
                            PreflightSeverity::Blocking => NoticeKind::Error,
                        };
                        let actions: Vec<_> =
                            issue.fixes.iter().map(|f| (f.label(), f.clone())).collect();
                        if let Some(chosen_fix) =
                            actionable_notice(ui, kind, &issue.message, &actions)
                        {
                            chosen_fix.apply(&mut job.production);
                            out.options_changed = true;
                        }
                    }
                }
            }
        },
    );

    // =========================================================================
    // 2. Binding & Signatures
    // =========================================================================
    options_section(
        ui,
        SectionSpec::plain("imp_binding", "2. Binding & Signatures", true),
        |ui| {
            let prod = &mut job.production;
            form(ui, "binding_top_form", |ui| {
                out.options_changed |= form_row(ui, "Direction", |ui| {
                    let mut changed = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let is_ltr = prod.direction == BindingDirection::LeftToRight;
                        if selectable_pill(ui, is_ltr, "LTR (Left Spine)")
                            .on_hover_text(
                                "Western left-to-right reading progression (spine on left of Page 1).",
                            )
                            .clicked()
                            && !is_ltr
                        {
                            prod.direction = BindingDirection::LeftToRight;
                            changed = true;
                        }
                        let is_rtl = prod.direction == BindingDirection::RightToLeft;
                        if selectable_pill(ui, is_rtl, "RTL (Right Spine)")
                            .on_hover_text(
                                "East Asian, Arabic & Hebrew right-to-left progression (spine on right of Page 1).",
                            )
                            .clicked()
                            && !is_rtl
                        {
                            prod.direction = BindingDirection::RightToLeft;
                            changed = true;
                        }
                    });
                    changed
                });
                out.options_changed |= form_row(ui, "Binding", |ui| {
                    let prev = prod.binding;
                    let changed = enum_combo(
                        ui,
                        "imp_binding_combo",
                        &mut prod.binding,
                        &[
                            (
                                BindingType::SaddleStitch,
                                "Saddle-Stitch Booklet (1 nested sig)",
                            ),
                            (BindingType::SewnCase, "Sewn Signatures (hardcover / Smyth)"),
                            (
                                BindingType::GatheredPerfect,
                                "Gathered Signatures (milled perfect)",
                            ),
                            (BindingType::LoosePerfect, "Flat Cut & Stack — Perfect Bind"),
                            (BindingType::SideStitch, "Flat Cut & Stack — Side-Stitch"),
                            (BindingType::SpiralCoil, "Flat Cut & Stack — Coil / Wire-O"),
                        ],
                    );
                    if changed
                        && !prev.uses_multiple_signatures()
                        && prod.binding.uses_multiple_signatures()
                    {
                        prod.signatures.maximum_sheets =
                            prod.arrangement.recommended_sheets_for_16_pages();
                    }
                    changed
                });
            });

            ui.add_space(4.0);
            if prod.binding.uses_signatures() {
                if arrangement_tiles(ui, &mut prod.arrangement) {
                    if prod.binding.uses_multiple_signatures() {
                        prod.signatures.maximum_sheets =
                            prod.arrangement.recommended_sheets_for_16_pages();
                    }
                    out.options_changed = true;
                }

                if prod.binding.uses_multiple_signatures() {
                    ui.add_space(4.0);
                    let pp_per_sheet = prod.arrangement.pages_per_sheet();
                    form(ui, "multi_sig_form", |ui| {
                        out.options_changed |= form_row_info(
                            ui,
                            "Sig Size",
                            "Physical sheets nested inside each signature (e.g. 4 Folio sheets = 16 book pages).",
                            |ui| {
                                let mut c = false;
                                ui.horizontal(|ui| {
                                    c |= num_field(
                                        ui,
                                        &mut prod.signatures.maximum_sheets,
                                        1..=16,
                                        " sh",
                                    );
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "= {} pp/sig",
                                            prod.signatures.maximum_sheets * pp_per_sheet
                                        ))
                                        .color(NEWSPRINT)
                                        .monospace(),
                                    );
                                });
                                c
                            },
                        );
                        out.options_changed |= form_row(ui, "Remainder", |ui| {
                            button_group(
                                ui,
                                &mut prod.signatures.policy,
                                &[
                                    (SignaturePolicy::Balanced, "Balanced"),
                                    (SignaturePolicy::ShortFinal, "Short Last"),
                                    (SignaturePolicy::PadToSize, "Pad Full"),
                                ],
                            )
                        });
                    });
                }

                if let Some(plan) = plan {
                    signature_schedule_bar(
                        ui,
                        &plan.signatures,
                        prod.arrangement.pages_per_sheet(),
                    );
                }
            } else if flat_arrangement_tiles(ui, &mut prod.flat_arrangement) {
                out.options_changed = true;
            }
        },
    );

    // =========================================================================
    // 3. Sheet & Page Fit (with Sheet-to-Page Auto-Sizer)
    // =========================================================================
    options_section(
        ui,
        SectionSpec::plain("imp_sheet_fit", "3. Sheet & Page Fit", true),
        |ui| {
            let prod = &mut job.production;
            form(ui, "sheet_fit_form", |ui| {
                out.options_changed |= form_row(ui, "Press Sheet", |ui| {
                    sheet_size_picker(ui, &mut prod.press_sheet, unit)
                });
                out.options_changed |= form_row(ui, "Orientation", |ui| {
                    let mut mode_choice = match prod.press_sheet_orientation {
                        PressSheetOrientationMode::Automatic => 0_u8,
                        PressSheetOrientationMode::Manual
                            if prod.press_sheet.width >= prod.press_sheet.height =>
                        {
                            1
                        }
                        PressSheetOrientationMode::Manual => 2,
                    };
                    let changed = button_group(
                        ui,
                        &mut mode_choice,
                        &[(0, "Auto"), (1, "Landscape"), (2, "Portrait")],
                    );
                    if changed {
                        let w = prod.press_sheet.width.min(prod.press_sheet.height);
                        let h = prod.press_sheet.width.max(prod.press_sheet.height);
                        match mode_choice {
                            0 => {
                                prod.press_sheet_orientation = PressSheetOrientationMode::Automatic;
                            }
                            1 => {
                                prod.press_sheet_orientation = PressSheetOrientationMode::Manual;
                                prod.press_sheet = Size::new(h, w);
                            }
                            _ => {
                                prod.press_sheet_orientation = PressSheetOrientationMode::Manual;
                                prod.press_sheet = Size::new(w, h);
                            }
                        }
                    }
                    changed
                });

                // Sizing mode: 100% Source Trim vs Auto-Size to Sheet vs Custom
                out.options_changed |= form_row_info(
                    ui,
                    "Page Sizing",
                    "Keep exact source trim dimensions (100%) or let Print Junk derive the maximum trim size that fits your press sheet, margins, gaps, and marks.",
                    |ui| {
                        let mut mode = match prod.finish_size {
                            FinishSizeBasis::FitSheet { .. } => 1_u8,
                            FinishSizeBasis::Custom(_) => 2,
                            _ => 0,
                        };
                        let changed = button_group(
                            ui,
                            &mut mode,
                            &[(0, "Source Trim"), (1, "Auto-Size to Sheet"), (2, "Custom")],
                        );
                        if changed {
                            match mode {
                                0 => {
                                    prod.finish_size = FinishSizeBasis::Auto;
                                    prod.scaling = ScalingPolicy::ActualSize;
                                }
                                1 => {
                                    prod.finish_size = FinishSizeBasis::FitSheet {
                                        preserve_aspect: true,
                                    };
                                    prod.scaling = ScalingPolicy::FitFinish;
                                }
                                _ => {
                                    let seed = plan.map_or_else(
                                        || Size::from_mm(148.0, 210.0),
                                        |p| p.finish_size,
                                    );
                                    prod.finish_size = FinishSizeBasis::Custom(seed);
                                    prod.scaling = ScalingPolicy::FitFinish;
                                }
                            }
                        }
                        changed
                    },
                );

                match &mut prod.finish_size {
                    FinishSizeBasis::FitSheet { preserve_aspect } => {
                        out.options_changed |= form_row(ui, "Cell Shape", |ui| {
                            button_group(
                                ui,
                                preserve_aspect,
                                &[(true, "Match Source Aspect"), (false, "Fill Sheet Cell")],
                            )
                        });
                    }
                    FinishSizeBasis::Custom(custom_size) => {
                        out.options_changed |= form_row(ui, "Trim W × H", |ui| {
                            let mut c = false;
                            ui.horizontal(|ui| {
                                c |= length_field(ui, &mut custom_size.width, unit, 30.0..=600.0);
                                ui.label("×");
                                c |= length_field(ui, &mut custom_size.height, unit, 30.0..=600.0);
                            });
                            c
                        });
                    }
                    _ => {
                        out.options_changed |= form_row(ui, "Content Fit", |ui| {
                            button_group(
                                ui,
                                &mut prod.scaling,
                                &[
                                    (ScalingPolicy::ActualSize, "100% Exact"),
                                    (ScalingPolicy::FitFinish, "Scale Outliers"),
                                ],
                            )
                        });
                    }
                }

                out.options_changed |= form_row_info(
                    ui,
                    "Spine Gutter",
                    "Extra inner binding margin pushing content away from the spine fold or perfect-bind glue edge.",
                    |ui| {
                        let changed = length_field(ui, &mut prod.spine_gutter, unit, 0.0..=40.0);
                        if changed && prod.spine_gutter > Length::ZERO {
                            prod.alignment = PageAlignment::SpineCenter;
                        }
                        changed
                    },
                );
            });

            if let Some(plan) = plan {
                let (sx, _) = plan.statistics.scale.minimum;
                let scale_text = if sx.is_finite() {
                    format!("{sx:.1}%")
                } else {
                    "100%".into()
                };
                ui.label(
                    egui::RichText::new(format!(
                        "Finished Page: {} · Scale: {}",
                        format_size(plan.finish_size, unit),
                        scale_text
                    ))
                    .color(NEWSPRINT)
                    .size(11.5)
                    .monospace(),
                );
            }
        },
    );

    // =========================================================================
    // 4. Finishing, Creep & Output
    // =========================================================================
    options_section(
        ui,
        SectionSpec::plain("imp_finishing", "4. Finishing, Creep & Output", true),
        |ui| {
            let prod = &mut job.production;
            form(ui, "finishing_form", |ui| {
                // Paper-stock creep compensation
                if prod.binding.uses_signatures() {
                    out.options_changed |= form_row_info(
                        ui,
                        "Paper Creep",
                        "Compensate inner nested sheets for paper thickness so fore-edge margins stay aligned after trimming.",
                        |ui| creep_stock_picker(ui, &mut prod.creep, unit),
                    );
                }

                // Bleed toggle
                out.options_changed |= form_row_info(
                    ui,
                    "Outer Bleed",
                    "White-margin books need 0 mm bleed. Full-bleed artwork uses 3 mm overhang (or automatic edge mirroring).",
                    |ui| {
                        let mut full_bleed = !prod.bleed.auto_detect
                            && prod.bleed.required.top > Length::from_mm(0.05);
                        let changed = wrapped_checkbox(
                            ui,
                            &mut full_bleed,
                            "Require 3.0 mm full-bleed trim",
                        )
                        .changed();
                        if changed {
                            prod.bleed.auto_detect = false;
                            if full_bleed {
                                prod.bleed.required = Insets::uniform(Length::from_mm(3.0));
                                if prod.bleed.repair == BleedRepair::None {
                                    prod.bleed.repair = BleedRepair::VectorMirror;
                                }
                            } else {
                                prod.bleed.required = Insets::uniform(Length::ZERO);
                                prod.bleed.repair = BleedRepair::None;
                            }
                        }
                        changed
                    },
                );

                if !prod.bleed.auto_detect && prod.bleed.required.top > Length::ZERO {
                    out.options_changed |= form_row(ui, "Bleed Repair", |ui| {
                        enum_combo(
                            ui,
                            "imp_bleed_repair",
                            &mut prod.bleed.repair,
                            &[
                                (BleedRepair::VectorMirror, "Vector Mirror Edges (Crisp)"),
                                (BleedRepair::RasterMirror, "Raster Mirror Edges"),
                                (BleedRepair::RasterRepeatEdge, "Raster Stretch Edge Pixels"),
                                (BleedRepair::None, "None (Require Supplied Bleed)"),
                            ],
                        )
                    });
                }

                // Print Marks presets
                out.options_changed |= form_row(ui, "Print Marks", |ui| {
                    let mut changed = false;
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Clean").clicked() {
                            prod.marks = ProductionMarks::default();
                            changed = true;
                        }
                        if ui.small_button("Bindery").clicked() {
                            prod.marks = ProductionMarks::bindery_essentials(prod.binding);
                            changed = true;
                        }
                        if ui.small_button("Full Crop").clicked() {
                            prod.marks = ProductionMarks::full_guillotine(prod.binding);
                            changed = true;
                        }
                    });
                    changed
                });

                // Duplex & Output organization
                out.options_changed |= form_row(ui, "Output PDF", |ui| {
                    enum_combo(
                        ui,
                        "imp_output_mode",
                        &mut prod.output,
                        &[
                            (
                                OutputPlan::DuplexInterleaved,
                                "Auto-Duplex (1 Interleaved PDF)",
                            ),
                            (
                                OutputPlan::SeparateFrontBack,
                                "Manual Duplex (Fronts + Backs PDFs)",
                            ),
                            (OutputPlan::Simplex, "Simplex (Fronts Only)"),
                        ],
                    )
                });

                if prod.output == OutputPlan::SeparateFrontBack {
                    out.options_changed |= form_row(ui, "Back Order", |ui| {
                        wrapped_checkbox(
                            ui,
                            &mut prod.reverse_backs,
                            "Reverse Backs (N..1) for face-up stack refeed",
                        )
                        .changed()
                    });
                }
            });

            ui.collapsing("Individual Marks & Press Margins", |ui| {
                let mut mc = false;
                ui.horizontal_wrapped(|ui| {
                    mc |= ui
                        .checkbox(&mut prod.marks.collation, "Collation Blocks")
                        .changed();
                    mc |= ui
                        .checkbox(&mut prod.marks.sewing, "Sewing Ticks")
                        .changed();
                    mc |= ui.checkbox(&mut prod.marks.fold, "Fold Marks").changed();
                    mc |= ui.checkbox(&mut prod.marks.trim, "Trim Crops").changed();
                    mc |= ui.checkbox(&mut prod.marks.bleed, "Bleed Crops").changed();
                    mc |= ui
                        .checkbox(&mut prod.marks.registration, "Registration")
                        .changed();
                    mc |= ui
                        .checkbox(&mut prod.marks.sheet_slugs, "Sheet ID Slugs")
                        .changed();
                });
                if mc {
                    out.options_changed = true;
                }

                ui.separator();
                let mut manual_margins = matches!(prod.press_margins, PressMargins::Manual(_));
                if ui
                    .checkbox(&mut manual_margins, "Custom non-printable sheet margins")
                    .changed()
                {
                    prod.press_margins = if manual_margins {
                        PressMargins::Manual(Insets::uniform(Length::from_mm(5.0)))
                    } else {
                        PressMargins::Automatic
                    };
                    prod.press_margins_need_review = false;
                    out.options_changed = true;
                }
                if let PressMargins::Manual(ref mut m) = prod.press_margins {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("T");
                        out.options_changed |= length_field(ui, &mut m.top, unit, 0.0..=40.0);
                        ui.label("B");
                        out.options_changed |= length_field(ui, &mut m.bottom, unit, 0.0..=40.0);
                        ui.label("L");
                        out.options_changed |= length_field(ui, &mut m.left, unit, 0.0..=40.0);
                        ui.label("R");
                        out.options_changed |= length_field(ui, &mut m.right, unit, 0.0..=40.0);
                    });
                }
            });
        },
    );

    out
}

fn sheet_size_picker(ui: &mut egui::Ui, sheet: &mut Size, unit: MeasurementUnit) -> bool {
    let mut changed = false;
    let min_mm = sheet.width.mm().min(sheet.height.mm()) as f32;
    let max_mm = sheet.width.mm().max(sheet.height.mm()) as f32;
    let current_paper = PaperSize::from_dimensions_mm(min_mm, max_mm);
    let selected_label = match current_paper {
        PaperSize::Custom { .. } => "Custom Size".to_owned(),
        named => format!("{} ({})", named.name(), format_size(*sheet, unit)),
    };

    egui::ComboBox::from_id_salt("press_sheet_picker")
        .selected_text(selected_label)
        .width(ui.available_width().max(80.0))
        .truncate()
        .show_ui(ui, |ui| {
            for &(paper, label) in STANDARD_PAPER_SIZES {
                let is_sel = current_paper == paper;
                if ui.selectable_label(is_sel, label).clicked() {
                    let (pw, ph) = paper.dimensions_with_orientation(Orientation::Portrait);
                    let keep_landscape = sheet.width >= sheet.height;
                    *sheet = if keep_landscape {
                        Size::from_mm(f64::from(ph), f64::from(pw))
                    } else {
                        Size::from_mm(f64::from(pw), f64::from(ph))
                    };
                    changed = true;
                }
            }
            if ui
                .selectable_label(matches!(current_paper, PaperSize::Custom { .. }), "Custom…")
                .clicked()
                && !matches!(current_paper, PaperSize::Custom { .. })
            {
                *sheet = Size::from_mm(sheet.width.mm() + 1.0, sheet.height.mm());
                changed = true;
            }
        });

    if matches!(current_paper, PaperSize::Custom { .. }) {
        ui.horizontal(|ui| {
            changed |= length_field(ui, &mut sheet.width, unit, 50.0..=1200.0);
            ui.label("×");
            changed |= length_field(ui, &mut sheet.height, unit, 50.0..=1200.0);
        });
    }
    changed
}

fn creep_stock_picker(ui: &mut egui::Ui, creep: &mut CreepOptions, unit: MeasurementUnit) -> bool {
    let mut changed = false;
    let current_label = match *creep {
        CreepOptions::None => "Off (0 mm)".to_owned(),
        CreepOptions::CaliperEstimate { caliper, .. } => PaperStockPreset::ALL
            .iter()
            .find(|(p, _)| (p.caliper().mm() - caliper.mm()).abs() < 0.002)
            .map_or_else(
                || format!("Custom ({:.3} mm leaf)", caliper.mm()),
                |(_, label)| (*label).to_owned(),
            ),
        CreepOptions::ManualTotal { total, .. } => {
            format!("Total Shift ({:.2} mm)", total.mm())
        }
    };

    egui::ComboBox::from_id_salt("creep_stock_combo")
        .selected_text(current_label)
        .width(ui.available_width().max(80.0))
        .truncate()
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(matches!(creep, CreepOptions::None), "Off (0 mm)")
                .clicked()
            {
                *creep = CreepOptions::None;
                changed = true;
            }
            for &(preset, label) in PaperStockPreset::ALL {
                let is_sel = matches!(
                    creep,
                    CreepOptions::CaliperEstimate { caliper, .. }
                    if (caliper.mm() - preset.caliper().mm()).abs() < 0.002
                );
                if ui.selectable_label(is_sel, label).clicked() {
                    *creep = CreepOptions::CaliperEstimate {
                        caliper: preset.caliper(),
                        direction: CreepDirection::In,
                    };
                    changed = true;
                }
            }
            if ui.selectable_label(false, "Custom Caliper…").clicked() {
                *creep = CreepOptions::CaliperEstimate {
                    caliper: Length::from_mm(0.115),
                    direction: CreepDirection::In,
                };
                changed = true;
            }
        });

    if let CreepOptions::CaliperEstimate {
        ref mut caliper, ..
    } = *creep
        && !PaperStockPreset::ALL
            .iter()
            .any(|(p, _)| (p.caliper().mm() - caliper.mm()).abs() < 0.002)
    {
        changed |= length_field(ui, caliper, unit, 0.02..=1.0);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use pj_ui_kit::widgets::show_studio_rail;

    fn raw_input(screen: egui::Rect, pointer: Option<egui::Pos2>) -> egui::RawInput {
        let mut events = Vec::new();
        if let Some(pos) = pointer {
            events.push(egui::Event::PointerMoved(pos));
        } else {
            events.push(egui::Event::PointerGone);
        }
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        }
    }

    #[test]
    fn impose_left_rail_width_holds_steady_across_mode_changes_and_rtl_hover() {
        let ctx = egui::Context::default();
        pj_ui_kit::setup_fonts(&ctx);
        pj_ui_kit::theme::apply(&ctx);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0));
        let mut rail_ui = RailUiState::default();
        let mut job = ImpositionJobOptions::default();

        let mut run_frame = |job: &mut ImpositionJobOptions, pointer: Option<egui::Pos2>| {
            let mut state_pair = (&mut rail_ui, job);
            let mut panel_id = egui::Id::NULL;
            let mut out = ctx.run_ui(raw_input(screen, pointer), |ui| {
                panel_id = ui.scope_id().with("impose_left_rail");
                show_studio_rail(
                    ui,
                    "impose_left_rail",
                    382.0,
                    330.0..=520.0,
                    &mut state_pair,
                    |_st, ui| {
                        ui.label("JOB TICKET");
                    },
                    |(rail_ui, job), ui| {
                        let _ = show_left_rail(
                            ui,
                            rail_ui,
                            job,
                            None,
                            None,
                            None,
                            MeasurementUnit::Millimeters,
                        );
                    },
                );
            });
            out.textures_delta.clear();
            let state = egui::containers::panel::PanelState::load(&ctx, panel_id)
                .expect("impose_left_rail state");
            assert!(
                (state.outer_rect.width() - 382.0).abs() < 0.5,
                "impose_left_rail resized itself to {}",
                state.outer_rect.width()
            );
            out
        };

        // Settle initial multi-frame panel + scroll-area geometry before sweeping hover positions.
        for _ in 0..3 {
            let _ = run_frame(&mut job, None);
        }

        // Sweep hover positions across the Direction row inside the 382 px rail; on any fixed
        // hover coordinate, consecutive frames must converge immediately with zero oscillation.
        for x in [160.0_f32, 220.0, 280.0, 330.0] {
            let pos = egui::pos2(x, 125.0);
            let _ = run_frame(&mut job, Some(pos));
            let f1 = run_frame(&mut job, Some(pos));
            let f2 = run_frame(&mut job, Some(pos));
            assert_eq!(
                f1.shapes.len(),
                f2.shapes.len(),
                "shape count oscillated while hovering at {pos:?}"
            );
            for (a, b) in f1.shapes.iter().zip(f2.shapes.iter()) {
                assert_eq!(
                    a.shape.visual_bounding_rect(),
                    b.shape.visual_bounding_rect(),
                    "widget visual rect oscillated between frames while hovering at {pos:?}"
                );
            }
        }

        // Exercise all mode transitions that previously resized the rail or shifted columns.
        let transitions: Vec<fn(&mut ImpositionJobOptions)> = vec![
            |j| j.production.direction = BindingDirection::RightToLeft,
            |j| j.production.binding = BindingType::SewnCase,
            |j| j.production.binding = BindingType::LoosePerfect,
            |j| j.production.binding = BindingType::SaddleStitch,
            |j| {
                j.production.finish_size = FinishSizeBasis::FitSheet {
                    preserve_aspect: true,
                };
            },
            |j| j.production.finish_size = FinishSizeBasis::Custom(Size::from_mm(135.0, 205.0)),
            |j| j.production.press_sheet = Size::from_mm(311.0, 457.0), // Custom sheet -> extra W×H row
            |j| {
                j.production.creep = CreepOptions::CaliperEstimate {
                    caliper: Length::from_mm(0.117), // Custom caliper -> extra field
                    direction: CreepDirection::In,
                };
            },
            |j| {
                j.production.bleed.auto_detect = false;
                j.production.bleed.required = Insets::uniform(Length::from_mm(3.0));
            },
            |j| j.production.output = OutputPlan::SeparateFrontBack,
        ];

        for apply in transitions {
            apply(&mut job);
            let _ = run_frame(&mut job, None);
            let settled_a = run_frame(&mut job, None);
            let settled_b = run_frame(&mut job, None);
            assert_eq!(
                settled_a.shapes.len(),
                settled_b.shapes.len(),
                "layout failed to settle after mode switch"
            );
        }
    }
}
