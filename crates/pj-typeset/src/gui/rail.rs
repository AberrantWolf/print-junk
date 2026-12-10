//! Left Authoring & Book Design Rail for `pj-typeset`:
//! - **Content & Outline**: Open local `.md`/`.txt`/`.html`, fetch URL / `arXiv`,
//!   edit Markdown & Plain Text in-place, and curate the document's section
//!   outline (`SectionOverrides`: include/exclude sections & Recto/Verso starts).
//! - **Book Design**: 1-click Book Style Presets, Book Trim Size + upstream
//!   "Derive Trim from Press Sheet & Folding…", binding-aware spread margins diagram,
//!   typography, headings, tables, and front matter.

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};
use pj_import::ArchiveStatus;
use pj_imposition::PageArrangement;
use pj_project::{SectionOverrides, TypesettingSettings};
use pj_typesetting::{
    FRONT_MATTER_ID, ImportStats, InputFormat, OutlineEntry, PageStart, SectionOverride,
    TableBorder,
};
use pj_ui_kit::{
    theme::{BRASS, HAIRLINE, INK_DEEP, NEWSPRINT, PAPER, PRESS_BLUE, SAGE_OK},
    widgets::{
        NoticeKind, STANDARD_PAPER_SIZES, SectionSpec, button_group, enum_combo, form, form_row,
        form_row_info, format_size, length_field, notice, options_section, wrapped_checkbox,
    },
};
use pj_units::{Length, MeasurementUnit, Orientation, PaperSize, ShopConfig, Size};

use crate::presets::{BookStylePreset, derive_trim_for_press_sheet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthoringTab {
    #[default]
    ContentAndOutline,
    BookDesign,
}

pub struct DesignRailState {
    pub tab: AuthoringTab,
    pub url_input: String,
    pub fit_sheet_paper: PaperSize,
    pub fit_arrangement: PageArrangement,
}

impl Default for DesignRailState {
    fn default() -> Self {
        Self {
            tab: AuthoringTab::ContentAndOutline,
            url_input: String::new(),
            fit_sheet_paper: PaperSize::A4,
            fit_arrangement: PageArrangement::Folio,
        }
    }
}

#[derive(Default)]
pub struct TypesetRailOutcome {
    pub pick_file: bool,
    pub save_source_back_to_disk: bool,
    pub fetch_url: Option<String>,
    pub text_or_conversion_changed: bool,
    pub style_or_outline_changed: bool,
}

pub fn show_typeset_rail(
    ui: &mut egui::Ui,
    rail: &mut DesignRailState,
    settings: &mut TypesettingSettings,
    local_overrides: &mut SectionOverrides,
    outline: &[OutlineEntry],
    stats: Option<ImportStats>,
    error_msg: Option<&str>,
    epub_notice: Option<&str>,
    shop: &ShopConfig,
) -> TypesetRailOutcome {
    let mut out = TypesetRailOutcome::default();
    let unit = shop.display_unit;

    if let Some(msg) = epub_notice {
        notice(ui, NoticeKind::Warning, msg);
        ui.add_space(4.0);
    }
    if let Some(retired) = &settings.retired_ebook_source {
        notice(ui, NoticeKind::Warning, retired);
        ui.add_space(4.0);
    }
    if let Some(err) = error_msg {
        notice(ui, NoticeKind::Error, err);
        ui.add_space(4.0);
    }

    match rail.tab {
        AuthoringTab::ContentAndOutline => {
            show_content_and_outline(
                ui,
                rail,
                settings,
                local_overrides,
                outline,
                stats,
                &mut out,
            );
        }
        AuthoringTab::BookDesign => {
            show_book_design(ui, rail, settings, shop, unit, &mut out);
        }
    }

    out
}

fn show_content_and_outline(
    ui: &mut egui::Ui,
    rail: &mut DesignRailState,
    settings: &mut TypesettingSettings,
    local_overrides: &mut SectionOverrides,
    outline: &[OutlineEntry],
    stats: Option<ImportStats>,
    out: &mut TypesetRailOutcome,
) {
    options_section(
        ui,
        SectionSpec::plain("ts_source", "1. Manuscript Source", true),
        |ui| {
            ui.horizontal(|ui| {
                if ui.button("Open .md / .txt / .html…").clicked() {
                    out.pick_file = true;
                }
                if settings.import.is_some() && ui.small_button("New Editable Note").clicked() {
                    settings.import = None;
                    settings.source_path = None;
                    settings.format = InputFormat::Markdown;
                    out.text_or_conversion_changed = true;
                }
            });

            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut rail.url_input)
                        .desired_width(ui.available_width() - 64.0)
                        .hint_text("https://… or arXiv:2301.07041"),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Fetch").clicked() || enter) && !rail.url_input.trim().is_empty() {
                    out.fetch_url = Some(rail.url_input.trim().to_owned());
                }
            });

            if let Some(imp) = &settings.import {
                ui.label(
                    egui::RichText::new(format!("Imported ({:?}): {}", imp.kind, imp.source))
                        .color(SAGE_OK)
                        .size(11.5),
                );
                if let Some(rep) = &imp.asset_report {
                    let archive_note = match &rep.archive {
                        ArchiveStatus::Fetched { vector_figures, .. } => format!(
                            "arXiv LaTeX archive fetched ({} hi-res vector upgrades)",
                            rep.figures_upgraded.max(*vector_figures)
                        ),
                        ArchiveStatus::Failed(reason) => format!("HTML images used ({reason})"),
                        ArchiveStatus::NotApplicable | ArchiveStatus::Disabled => String::new(),
                    };
                    if !archive_note.is_empty() {
                        ui.label(
                            egui::RichText::new(archive_note)
                                .color(NEWSPRINT)
                                .size(11.0),
                        );
                    }
                }
            } else {
                ui.horizontal(|ui| {
                    ui.label("Format:");
                    if button_group(
                        ui,
                        &mut settings.format,
                        &[
                            (InputFormat::Markdown, "Markdown"),
                            (InputFormat::Plaintext, "Plain Text"),
                            (InputFormat::Html, "HTML"),
                        ],
                    ) {
                        out.text_or_conversion_changed = true;
                    }
                    if settings.source_path.is_some()
                        && ui
                            .small_button("Save to Source File")
                            .on_hover_text("Write edited text back to the original file on disk")
                            .clicked()
                    {
                        out.save_source_back_to_disk = true;
                    }
                });
            }

            if let Some(s) = stats
                && (s.math_native + s.images_ok + s.citations + s.footnotes) > 0
            {
                ui.label(
                    egui::RichText::new(format!(
                        "{} equations · {} figures · {} citations · {} footnotes",
                        s.math_native + s.math_image,
                        s.images_ok,
                        s.citations,
                        s.footnotes
                    ))
                    .color(NEWSPRINT)
                    .size(11.0)
                    .monospace(),
                );
            }
        },
    );

    // Interactive Section Outline Curation (works for BOTH imported articles AND local Markdown/HTML!)
    if !outline.is_empty() {
        options_section(
            ui,
            SectionSpec::plain(
                "ts_outline_curation",
                &format!("2. Outline & Chapter Starts ({})", outline.len()),
                settings.import.is_some(),
            ),
            |ui| {
                let active_overrides = match settings.import.as_mut() {
                    Some(imp) => &mut imp.overrides,
                    None => local_overrides,
                };

                ui.horizontal(|ui| {
                    let mut show_front = !active_overrides
                        .get(FRONT_MATTER_ID)
                        .copied()
                        .unwrap_or_default()
                        .hidden;
                    if ui
                        .checkbox(&mut show_front, "Include Preamble / Abstract")
                        .changed()
                    {
                        let entry = active_overrides.entry(FRONT_MATTER_ID.into()).or_default();
                        entry.hidden = !show_front;
                        if entry.is_default() {
                            active_overrides.remove(FRONT_MATTER_ID);
                        }
                        out.style_or_outline_changed = true;
                    }
                    if !active_overrides.is_empty() && ui.small_button("Reset All").clicked() {
                        active_overrides.clear();
                        out.style_or_outline_changed = true;
                    }
                });

                egui::ScrollArea::vertical()
                    .id_salt("outline_curation_scroll")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for item in outline {
                            let mut cur =
                                active_overrides.get(&item.id).copied().unwrap_or_default();
                            let mut included = !cur.hidden;
                            let indent = f32::from(item.level.saturating_sub(1)) * 12.0;

                            ui.horizontal(|ui| {
                                ui.add_space(indent);
                                if ui.checkbox(&mut included, &item.title).changed() {
                                    cur.hidden = !included;
                                    update_override_map(active_overrides, &item.id, cur);
                                    out.style_or_outline_changed = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let label = match cur.page_start {
                                            None => "Auto",
                                            Some(PageStart::Continue) => "Cont",
                                            Some(PageStart::Next) => "Next",
                                            Some(PageStart::Recto) => "Recto",
                                            Some(PageStart::Verso) => "Verso",
                                        };
                                        egui::ComboBox::from_id_salt(("sec_start", &item.id))
                                            .selected_text(label)
                                            .width(66.0)
                                            .show_ui(ui, |ui| {
                                                for (opt, txt) in [
                                                    (None, "Auto (Inherit)"),
                                                    (Some(PageStart::Continue), "Continue Inline"),
                                                    (Some(PageStart::Next), "New Page"),
                                                    (Some(PageStart::Recto), "Recto (Odd Right)"),
                                                    (Some(PageStart::Verso), "Verso (Even Left)"),
                                                ] {
                                                    if ui
                                                        .selectable_value(
                                                            &mut cur.page_start,
                                                            opt,
                                                            txt,
                                                        )
                                                        .changed()
                                                    {
                                                        update_override_map(
                                                            active_overrides,
                                                            &item.id,
                                                            cur,
                                                        );
                                                        out.style_or_outline_changed = true;
                                                    }
                                                }
                                            });
                                    },
                                );
                            });
                        }
                    });
            },
        );
    }

    // In-Place Manuscript Editor (for editable Markdown / Plain Text / local HTML)
    if settings.import.is_none() {
        options_section(
            ui,
            SectionSpec::plain("ts_editor", "Manuscript Editor", true),
            |ui| {
                let desired_h = (ui.available_height() - 18.0).max(220.0);
                egui::ScrollArea::vertical()
                    .id_salt("manuscript_editor_scroll")
                    .max_height(desired_h)
                    .show(ui, |ui| {
                        let editor = egui::TextEdit::multiline(&mut settings.source_text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(18)
                            .hint_text("# Chapter One\n\nType or paste Markdown or plain text here, or open a file above…");
                        if ui.add(editor).changed() {
                            out.text_or_conversion_changed = true;
                        }
                    });
            },
        );
    }
}

fn update_override_map(map: &mut SectionOverrides, id: &str, ov: SectionOverride) {
    if ov.is_default() {
        map.remove(id);
    } else {
        map.insert(id.to_owned(), ov);
    }
}

fn show_book_design(
    ui: &mut egui::Ui,
    rail: &mut DesignRailState,
    settings: &mut TypesettingSettings,
    shop: &ShopConfig,
    unit: MeasurementUnit,
    out: &mut TypesetRailOutcome,
) {
    let cfg = &mut settings.config;

    // 1. Curated Book Style Presets
    options_section(
        ui,
        SectionSpec::plain("ts_presets", "1. Book Style Presets", true),
        |ui| {
            let btn_w = ((ui.available_width() - 6.0) / 2.0).max(110.0);
            egui::Grid::new("book_presets_grid")
                .num_columns(2)
                .spacing([6.0, 6.0])
                .show(ui, |ui| {
                    for (idx, &(preset, title, tip)) in BookStylePreset::ALL.iter().enumerate() {
                        if ui
                            .add_sized([btn_w, 28.0], egui::Button::new(title))
                            .on_hover_text(tip)
                            .clicked()
                        {
                            preset.apply(cfg);
                            out.style_or_outline_changed = true;
                        }
                        if idx % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
        },
    );

    // 2. Trim Size & Upstream Sheet-to-Page Auto-Sizer
    options_section(
        ui,
        SectionSpec::plain("ts_trim_size", "2. Book Trim Size", true),
        |ui| {
            form(ui, "ts_trim_form", |ui| {
                out.style_or_outline_changed |= form_row(ui, "Trim Paper", |ui| {
                    paper_size_combo(ui, "ts_paper_combo", &mut cfg.page_size, unit)
                });
                out.style_or_outline_changed |= form_row(ui, "Orientation", |ui| {
                    button_group(
                        ui,
                        &mut cfg.orientation,
                        &[
                            (Orientation::Portrait, "Portrait"),
                            (Orientation::Landscape, "Landscape"),
                        ],
                    )
                });
            });

            if let PaperSize::Custom {
                mut width_mm,
                mut height_mm,
            } = cfg.page_size
            {
                let mut w_len = Length::from_mm(f64::from(width_mm));
                let mut h_len = Length::from_mm(f64::from(height_mm));
                ui.horizontal(|ui| {
                    ui.label("Custom W × H:");
                    let wc = length_field(ui, &mut w_len, unit, 40.0..=500.0);
                    ui.label("×");
                    let hc = length_field(ui, &mut h_len, unit, 40.0..=500.0);
                    if wc || hc {
                        width_mm = w_len.mm() as f32;
                        height_mm = h_len.mm() as f32;
                        cfg.page_size = PaperSize::Custom {
                            width_mm,
                            height_mm,
                        };
                        out.style_or_outline_changed = true;
                    }
                });
            }

            ui.collapsing("Derive Trim from Press Sheet & Folding…", |ui| {
                ui.label(
                    egui::RichText::new(
                        "Paginate natively at 100% font size for your destination press sheet and signature fold (no post-hoc shrinking in Impose).",
                    )
                    .color(NEWSPRINT)
                    .size(11.0),
                );
                form(ui, "derive_trim_form", |ui| {
                    form_row(ui, "Press Sheet", |ui| {
                        enum_combo(
                            ui,
                            "derive_sheet_combo",
                            &mut rail.fit_sheet_paper,
                            STANDARD_PAPER_SIZES,
                        );
                    });
                    form_row(ui, "Folding", |ui| {
                        button_group(
                            ui,
                            &mut rail.fit_arrangement,
                            &[
                                (PageArrangement::Folio, "Folio (4pp)"),
                                (PageArrangement::Quarto, "Quarto (8pp)"),
                                (PageArrangement::Octavo, "Octavo (16pp)"),
                            ],
                        );
                    });
                });

                let (sw, sh) = rail
                    .fit_sheet_paper
                    .dimensions_with_orientation(Orientation::Portrait);
                if let Ok((derived_paper, (tw, th))) = derive_trim_for_press_sheet(
                    Size::from_mm(f64::from(sw), f64::from(sh)),
                    rail.fit_arrangement,
                    Some(shop.active_printer()),
                ) {
                    let derived_size = Size::from_mm(f64::from(tw), f64::from(th));
                    if ui
                        .button(format!(
                            "Apply Derived Trim ({})",
                            format_size(derived_size, unit)
                        ))
                        .clicked()
                    {
                        cfg.page_size = derived_paper;
                        cfg.orientation = Orientation::Portrait;
                        out.style_or_outline_changed = true;
                    }
                }
            });
        },
    );

    // 3. Binding-Aware Spread Margins (with painted Verso | Spine | Recto diagram)
    options_section(
        ui,
        SectionSpec::plain("ts_margins", "3. Spread Margins", true),
        |ui| {
            paint_spread_margin_diagram(ui, cfg);
            ui.add_space(4.0);
            form(ui, "ts_margins_form", |ui| {
                out.style_or_outline_changed |= mm_row(
                    ui,
                    "Inner (Spine)",
                    &mut cfg.margin_inner_mm,
                    unit,
                    4.0..=60.0,
                );
                out.style_or_outline_changed |= mm_row(
                    ui,
                    "Outer (Fore-edge)",
                    &mut cfg.margin_outer_mm,
                    unit,
                    4.0..=60.0,
                );
                out.style_or_outline_changed |=
                    mm_row(ui, "Top (Head)", &mut cfg.margin_top_mm, unit, 4.0..=60.0);
                out.style_or_outline_changed |= mm_row(
                    ui,
                    "Bottom (Foot)",
                    &mut cfg.margin_bottom_mm,
                    unit,
                    4.0..=60.0,
                );
            });
        },
    );

    // 4. Typography & Rhythm
    options_section(
        ui,
        SectionSpec::plain("ts_typography", "4. Typography & Rhythm", true),
        |ui| {
            form(ui, "ts_typo_form", |ui| {
                out.style_or_outline_changed |= form_row_info(
                    ui,
                    "Body Font",
                    "System font family (leave blank for automatic book serif: Libertinus / EB Garamond / Georgia).",
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut cfg.body_font.family)
                                .hint_text("Auto Book Serif (or e.g. EB Garamond)"),
                        )
                        .changed()
                    },
                );
                out.style_or_outline_changed |= form_row(ui, "Font Size", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut cfg.body_font.size_pt)
                            .range(6.0..=36.0)
                            .speed(0.25)
                            .fixed_decimals(1)
                            .suffix(" pt"),
                    )
                    .changed()
                });
                out.style_or_outline_changed |= form_row(ui, "Line Leading", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut cfg.line_spacing_em)
                            .range(0.2..=2.5)
                            .speed(0.02)
                            .fixed_decimals(2)
                            .suffix(" em"),
                    )
                    .changed()
                });
                out.style_or_outline_changed |= mm_row(
                    ui,
                    "First-Line Indent",
                    &mut cfg.paragraph_indent_mm,
                    unit,
                    0.0..=25.0,
                );
                out.style_or_outline_changed |= mm_row(
                    ui,
                    "Paragraph Gap",
                    &mut cfg.paragraph_spacing_mm,
                    unit,
                    0.0..=20.0,
                );
                out.style_or_outline_changed |= form_row(ui, "Chapter Start", |ui| {
                    button_group(
                        ui,
                        &mut cfg.heading_styles[0].page_start,
                        &[
                            (PageStart::Continue, "Inline"),
                            (PageStart::Next, "New Page"),
                            (PageStart::Recto, "Recto"),
                        ],
                    )
                });
            });

            ui.horizontal_wrapped(|ui| {
                out.style_or_outline_changed |= ui.checkbox(&mut cfg.justify, "Justify").changed();
                out.style_or_outline_changed |=
                    ui.checkbox(&mut cfg.hyphenate, "Hyphenate").changed();
                out.style_or_outline_changed |= ui
                    .checkbox(&mut cfg.smart_punctuation, "Smart Quotes")
                    .changed();
                out.style_or_outline_changed |=
                    ui.checkbox(&mut cfg.page_numbers, "Page Numbers").changed();
            });
        },
    );

    // 5. Front Matter & Tables
    options_section(
        ui,
        SectionSpec::plain("ts_front_tables", "5. Title Page, TOC & Tables", false),
        |ui| {
            form(ui, "ts_meta_form", |ui| {
                out.text_or_conversion_changed |= form_row(ui, "Title Page", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut cfg.doc_title)
                            .hint_text("Optional cover title"),
                    )
                    .changed()
                });
                out.style_or_outline_changed |= form_row(ui, "Author", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut cfg.doc_author).hint_text("Author name"))
                        .changed()
                });
                out.style_or_outline_changed |= form_row(ui, "Contents", |ui| {
                    wrapped_checkbox(ui, &mut cfg.generate_toc, "Generate Table of Contents")
                        .changed()
                });
                out.style_or_outline_changed |= form_row(ui, "Table Rules", |ui| {
                    button_group(
                        ui,
                        &mut cfg.table.border,
                        &[
                            (TableBorder::Horizontal, "Book Rules"),
                            (TableBorder::All, "Full Grid"),
                            (TableBorder::None, "Borderless"),
                        ],
                    )
                });
            });
        },
    );
}

fn mm_row(
    ui: &mut egui::Ui,
    label: &str,
    mm_val: &mut f32,
    unit: MeasurementUnit,
    range_mm: std::ops::RangeInclusive<f64>,
) -> bool {
    form_row(ui, label, |ui| {
        let mut len = Length::from_mm(f64::from(*mm_val));
        let changed = length_field(ui, &mut len, unit, range_mm);
        if changed {
            *mm_val = len.mm() as f32;
        }
        changed
    })
}

fn paper_size_combo(
    ui: &mut egui::Ui,
    id: &str,
    paper: &mut PaperSize,
    unit: MeasurementUnit,
) -> bool {
    let mut changed = false;
    let (w, h) = paper.dimensions_mm();
    let sel = match *paper {
        PaperSize::Custom { .. } => {
            format!(
                "Custom ({})",
                format_size(Size::from_mm(f64::from(w), f64::from(h)), unit)
            )
        }
        named => named.name().to_owned(),
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(sel)
        .width(ui.available_width().max(80.0))
        .truncate()
        .show_ui(ui, |ui| {
            for &(p, label) in STANDARD_PAPER_SIZES {
                if ui.selectable_value(paper, p, label).changed() {
                    changed = true;
                }
            }
            let is_custom = matches!(paper, PaperSize::Custom { .. });
            if ui.selectable_label(is_custom, "Custom…").clicked() && !is_custom {
                *paper = PaperSize::Custom {
                    width_mm: w,
                    height_mm: h,
                };
                changed = true;
            }
        });
    changed
}

fn paint_spread_margin_diagram(ui: &mut egui::Ui, cfg: &pj_typesetting::TypesetConfig) {
    let (pw, ph) = cfg.page_size.dimensions_with_orientation(cfg.orientation);
    let pw = pw.max(40.0);
    let ph = ph.max(40.0);

    let box_h = 74.0;
    let page_w = (box_h * (pw / ph)).clamp(38.0, 90.0);
    let total_w = ui.available_width().max(page_w * 2.0 + 16.0);
    let (canvas, _) = ui.allocate_exact_size(vec2(total_w, box_h + 8.0), Sense::hover());
    let painter = ui.painter();

    let center_x = canvas.center().x;
    let verso = Rect::from_min_size(
        Pos2::new(center_x - page_w, canvas.top() + 4.0),
        vec2(page_w, box_h),
    );
    let recto = Rect::from_min_size(Pos2::new(center_x, canvas.top() + 4.0), vec2(page_w, box_h));

    for (rect, is_verso, label) in [(verso, true, "VERSO"), (recto, false, "RECTO")] {
        painter.rect_filled(rect, CornerRadius::ZERO, INK_DEEP);
        painter.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, HAIRLINE),
            StrokeKind::Inside,
        );
        let sx = rect.width() / pw;
        let sy = rect.height() / ph;
        let left_m = if is_verso {
            cfg.margin_outer_mm * sx
        } else {
            cfg.margin_inner_mm * sx
        };
        let right_m = if is_verso {
            cfg.margin_inner_mm * sx
        } else {
            cfg.margin_outer_mm * sx
        };
        let text_block = Rect::from_min_max(
            Pos2::new(
                (rect.left() + left_m).min(rect.center().x),
                (rect.top() + cfg.margin_top_mm * sy).min(rect.center().y),
            ),
            Pos2::new(
                (rect.right() - right_m).max(rect.center().x),
                (rect.bottom() - cfg.margin_bottom_mm * sy).max(rect.center().y),
            ),
        );
        painter.rect_filled(
            text_block,
            1.0,
            Color32::from_rgba_unmultiplied(181, 137, 60, 45),
        );
        painter.rect_stroke(
            text_block,
            1.0,
            Stroke::new(1.0_f32, BRASS),
            StrokeKind::Inside,
        );
        painter.text(
            text_block.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::monospace(9.0),
            PAPER,
        );
    }
    painter.vline(center_x, verso.y_range(), Stroke::new(1.6_f32, PRESS_BLUE));
}
