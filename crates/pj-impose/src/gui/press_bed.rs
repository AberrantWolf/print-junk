//! Interactive Right Press Bed for `pj-impose`:
//! - **Sheet Proof**: Signature & Physical Sheet Front/Back navigation +
//!   crisp screen-only vector overlays (Spine & Slit-Open Fold Lines, Trim &
//!   Bleed Boxes, Book Page Numbers & Head Arrows `↑/↓/←/→`, Non-printable
//!   Margins, and **Duplex X-Ray** back-side registration check).
//! - **Book Dummy**: Painted vector cross-section of collated signatures,
//!   outer-spine collation steps, inner sewing stations, and spread table.
//! - **Source Inspector**: Absorbed PDF geometry & text-map health inspector.

use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, vec2};
use pj_geometry::{BoxOrigin, SourceIdentity};
use pj_imposition::{
    EdgeRole, ImpositionPlan, PdfSourceSnapshot, PlannedPrinterPage, PressMargins, SheetFace,
};
use pj_runtime::ViewerCommand;
use pj_ui_kit::{
    OverlayPainter, ViewerState, show_press_bed,
    theme::{BRASS, HAIRLINE, INK, INK_DEEP, NEWSPRINT, PAPER, PRESS_BLUE, SAGE_OK, VERMILION},
    widgets::format_size,
};
use pj_units::{Insets, MeasurementUnit, Point, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BedTab {
    #[default]
    SheetProof,
    BookDummy,
    SourceInspector,
}

#[derive(Clone, Copy)]
pub struct ProofOverlays {
    pub folds_and_spine: bool,
    pub trim_and_bleed: bool,
    pub page_numbers_and_arrows: bool,
    pub margins: bool,
    pub duplex_xray: bool,
}

impl Default for ProofOverlays {
    fn default() -> Self {
        Self {
            folds_and_spine: true,
            trim_and_bleed: true,
            page_numbers_and_arrows: true,
            margins: false,
            duplex_xray: false,
        }
    }
}

#[derive(Default)]
pub struct PressBedState {
    pub tab: BedTab,
    pub overlays: ProofOverlays,
    pub dummy_signature_idx: usize,
    pub inspector_doc_idx: usize,
}

pub fn show_right_press_bed(
    ui: &mut egui::Ui,
    bed: &mut PressBedState,
    viewer: &mut Option<ViewerState>,
    plan: Option<&ImpositionPlan>,
    snapshots: &[PdfSourceSnapshot],
    unit: MeasurementUnit,
    mut emit_viewer: impl FnMut(ViewerCommand),
    mut pick_pdfs: impl FnMut(),
) {
    // Top View Switcher + Overlay Pills
    egui::Panel::top("impose_bed_header")
        .frame(
            egui::Frame::new()
                .fill(INK)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .inner_margin(egui::Margin::symmetric(10, 5)),
        )
        .show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut bed.tab, BedTab::SheetProof, "Sheet Proof");
                ui.selectable_value(&mut bed.tab, BedTab::BookDummy, "Book Dummy");
                ui.selectable_value(
                    &mut bed.tab,
                    BedTab::SourceInspector,
                    format!("Source Inspector ({})", snapshots.len()),
                );

                if bed.tab == BedTab::SheetProof && viewer.is_some() {
                    ui.separator();
                    ui.label(egui::RichText::new("Guides:").color(NEWSPRINT).small());
                    ui.checkbox(&mut bed.overlays.folds_and_spine, "Folds & Spine");
                    ui.checkbox(&mut bed.overlays.trim_and_bleed, "Trim & Bleed");
                    ui.checkbox(&mut bed.overlays.page_numbers_and_arrows, "Page # & ↑");
                    ui.checkbox(&mut bed.overlays.margins, "Margins");
                    ui.checkbox(&mut bed.overlays.duplex_xray, "Duplex X-Ray")
                        .on_hover_text(
                            "Project the opposite side of this physical sheet (mirrored across the duplex flip edge) to verify front-to-back backup alignment.",
                        );
                }
            });
        });

    match bed.tab {
        BedTab::SheetProof => {
            show_sheet_proof(
                ui,
                bed.overlays,
                viewer,
                plan,
                unit,
                &mut emit_viewer,
                &mut pick_pdfs,
            );
        }
        BedTab::BookDummy => {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(INK_DEEP)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show_inside(ui, |ui| {
                    show_book_dummy(ui, &mut bed.dummy_signature_idx, plan, unit);
                });
        }
        BedTab::SourceInspector => {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(INK_DEEP)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show_inside(ui, |ui| {
                    show_source_inspector(ui, &mut bed.inspector_doc_idx, snapshots, unit);
                });
        }
    }
}

fn show_sheet_proof(
    ui: &mut egui::Ui,
    overlays: ProofOverlays,
    viewer: &mut Option<ViewerState>,
    plan: Option<&ImpositionPlan>,
    unit: MeasurementUnit,
    emit_viewer: &mut dyn FnMut(ViewerCommand),
    pick_pdfs: &mut dyn FnMut(),
) {
    let slug = plan.and_then(|p| {
        let page_idx = viewer.as_ref().map_or(0, ViewerState::page_index);
        let pp = p.printer_pages.get(page_idx)?;
        let face_str = match pp.face {
            SheetFace::Front => "FRONT",
            SheetFace::Back => "BACK",
        };
        let sig_part = pp
            .signature
            .map_or_else(String::new, |s| format!("Sig {} · ", s + 1));
        Some(format!(
            "{sig_part}Physical Sheet {} of {} ({face_str}) · Sheet {} · Trim {}",
            pp.physical_sheet + 1,
            p.physical_sheets.len(),
            format_size(p.options.press_sheet, unit),
            format_size(p.finish_size, unit),
        ))
    });

    let mut overlay_fn =
        |painter: &egui::Painter, screen_rect: Rect, page_pts: (f32, f32), page_index: usize| {
            if let Some(p) = plan
                && let Some(pp) = p.printer_pages.get(page_index)
            {
                paint_sheet_overlays(painter, screen_rect, page_pts, p, pp, overlays);
            }
        };

    let overlay_arg: Option<OverlayPainter<'_>> = if plan.is_some() {
        Some(&mut overlay_fn)
    } else {
        None
    };

    show_press_bed(
        ui,
        viewer,
        emit_viewer,
        slug.as_deref(),
        |ui, view_state| {
            // Physical Sheet & Front/Back quick switcher inside the proof bar
            if let Some(p) = plan
                && let Some(cur_pp) = p.printer_pages.get(view_state.page_index)
                && let Some(phys) = p.physical_sheets.get(cur_pp.physical_sheet)
            {
                ui.separator();
                if p.signatures.len() > 1
                    && let Some(cur_sig) = cur_pp.signature
                {
                    egui::ComboBox::from_id_salt("proof_sig_jump")
                        .selected_text(format!("Sig {}", cur_sig + 1))
                        .width(74.0)
                        .show_ui(ui, |ui| {
                            for sig in &p.signatures {
                                if ui
                                    .selectable_label(
                                        sig.index == cur_sig,
                                        format!("Sig {} ({} sh)", sig.index + 1, sig.sheet_count()),
                                    )
                                    .clicked()
                                    && let Some(first_sheet) =
                                        p.physical_sheets.get(sig.physical_sheets.start)
                                {
                                    view_state.navigate_to(first_sheet.front, 0.0);
                                    ui.close();
                                }
                            }
                        });
                }

                let is_front = cur_pp.face == SheetFace::Front;
                if ui.selectable_label(is_front, "Front").clicked() {
                    view_state.navigate_to(phys.front, 0.0);
                }
                if let Some(back_idx) = phys.back
                    && ui.selectable_label(!is_front, "Back").clicked()
                {
                    view_state.navigate_to(back_idx, 0.0);
                }
            }
        },
        overlay_arg,
        |ui| {
            ui.add_space(18.0);
            ui.heading("Print Junk Impose");
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(
                    "Drop one or more PDFs onto this press bed\nor click below to assemble signatures & press sheets.",
                )
                .color(NEWSPRINT),
            );
            ui.add_space(12.0);
            if ui.button("Open PDF Files…").clicked() {
                pick_pdfs();
            }
        },
    );
}

fn paint_sheet_overlays(
    painter: &egui::Painter,
    screen_rect: Rect,
    page_pts: (f32, f32),
    plan: &ImpositionPlan,
    pp: &PlannedPrinterPage,
    overlays: ProofOverlays,
) {
    let pw = page_pts.0.max(1.0);
    let ph = page_pts.1.max(1.0);
    let to_screen = |pt: Point| -> Pos2 {
        let sx = screen_rect.left() + (pt.x.points() as f32 / pw) * screen_rect.width();
        let sy = screen_rect.bottom() - (pt.y.points() as f32 / ph) * screen_rect.height();
        Pos2::new(sx, sy)
    };
    let rect_to_screen = |r: pj_units::Rect| -> Rect {
        let tl = to_screen(Point::new(r.min.x, r.max.y));
        let br = to_screen(Point::new(r.max.x, r.min.y));
        Rect::from_min_max(tl, br)
    };

    // 1. Non-printable hardware margins
    if overlays.margins
        && let PressMargins::Manual(m) = plan.options.press_margins
    {
        let sheet_size = Size::new(
            pj_units::Length::from_points(f64::from(pw)),
            pj_units::Length::from_points(f64::from(ph)),
        );
        let eff = match pp.face {
            SheetFace::Front => m,
            SheetFace::Back => match plan.options.duplex_flip {
                pj_units::FlipAxis::LongEdge if sheet_size.width >= sheet_size.height => Insets {
                    top: m.bottom,
                    bottom: m.top,
                    ..m
                },
                pj_units::FlipAxis::ShortEdge if sheet_size.width < sheet_size.height => Insets {
                    top: m.bottom,
                    bottom: m.top,
                    ..m
                },
                _ => Insets {
                    left: m.right,
                    right: m.left,
                    ..m
                },
            },
        };
        let safe = pj_units::Rect::from_points(
            eff.left.points(),
            eff.bottom.points(),
            f64::from(pw) - eff.right.points(),
            f64::from(ph) - eff.top.points(),
        );
        painter.rect_stroke(
            rect_to_screen(safe),
            0.0,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(210, 59, 42, 160)),
            StrokeKind::Inside,
        );
    }

    // 2. Duplex X-Ray (opposite face mirrored across flip_axis)
    if overlays.duplex_xray
        && let Some(phys) = plan.physical_sheets.get(pp.physical_sheet)
    {
        let other_idx = match pp.face {
            SheetFace::Front => phys.back,
            SheetFace::Back => Some(phys.front),
        };
        if let Some(opp_page) = other_idx.and_then(|idx| plan.printer_pages.get(idx)) {
            let sheet_size = Size::new(
                pj_units::Length::from_points(f64::from(pw)),
                pj_units::Length::from_points(f64::from(ph)),
            );
            let xray_color = Color32::from_rgba_unmultiplied(80, 210, 235, 170);
            for pl in &opp_page.placements {
                let p1 = plan
                    .options
                    .duplex_flip
                    .mirror_point(sheet_size, pl.trim_rect.min);
                let p2 = plan
                    .options
                    .duplex_flip
                    .mirror_point(sheet_size, pl.trim_rect.max);
                let mirrored = pj_units::Rect::from_points(
                    p1.x.points().min(p2.x.points()),
                    p1.y.points().min(p2.y.points()),
                    p1.x.points().max(p2.x.points()),
                    p1.y.points().max(p2.y.points()),
                );
                let sr = rect_to_screen(mirrored);
                paint_dashed_rect(painter, sr, xray_color);
                if let Some(bp) = pl.book_page {
                    painter.text(
                        Pos2::new(sr.center().x, sr.bottom() - 12.0),
                        Align2::CENTER_CENTER,
                        format!("Back p.{}", bp + 1),
                        FontId::monospace(10.5),
                        xray_color,
                    );
                }
            }
        }
    }

    // 3. Trim & Bleed rectangles
    if overlays.trim_and_bleed {
        for pl in &pp.placements {
            if pl.bleed_rect != pl.trim_rect {
                let br = rect_to_screen(pl.bleed_rect);
                paint_dashed_rect(
                    painter,
                    br,
                    Color32::from_rgba_unmultiplied(210, 59, 42, 150),
                );
            }
            let tr = rect_to_screen(pl.trim_rect);
            painter.rect_stroke(
                tr,
                0.0,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(181, 137, 60, 190)),
                StrokeKind::Inside,
            );
        }
    }

    // 4. Spine & Slit-Open Fold Lines
    if overlays.folds_and_spine {
        for &(a, b) in &pp.fold_lines {
            let sa = to_screen(a);
            let sb = to_screen(b);
            let is_horizontal = (sa.y - sb.y).abs() < 1.5;
            if is_horizontal {
                // Horizontal Quarto/Octavo slit-open head fold
                super::schematics::paint_dashed_hline(
                    painter,
                    sa.x.min(sb.x),
                    sa.x.max(sb.x),
                    sa.y,
                    BRASS,
                );
                painter.text(
                    Pos2::new(f32::midpoint(sa.x, sb.x), sa.y - 7.0),
                    Align2::CENTER_CENTER,
                    "✂ SLIT FOLD",
                    FontId::monospace(9.5),
                    BRASS,
                );
            } else {
                painter.line_segment([sa, sb], Stroke::new(1.6_f32, PRESS_BLUE));
            }
        }
        // Highlight individual Spine edges on placements
        for pl in &pp.placements {
            let tr = rect_to_screen(pl.trim_rect);
            // edge_roles order: [Top, Bottom, Left, Right]
            if pl.edge_roles[2] == EdgeRole::Spine {
                painter.vline(tr.left(), tr.y_range(), Stroke::new(1.8_f32, PRESS_BLUE));
            }
            if pl.edge_roles[3] == EdgeRole::Spine {
                painter.vline(tr.right(), tr.y_range(), Stroke::new(1.8_f32, PRESS_BLUE));
            }
        }
    }

    // 5. Book Page Numbers & Head Orientation Arrows (`↑`, `↓`, `←`, `→`)
    if overlays.page_numbers_and_arrows {
        for pl in &pp.placements {
            let tr = rect_to_screen(pl.trim_rect);
            if tr.width() < 26.0 || tr.height() < 22.0 {
                continue;
            }
            let arrow = match pl.rotation_degrees.rem_euclid(360) {
                90 => "→",
                180 => "↓",
                270 => "←",
                _ => "↑",
            };
            let label = match pl.book_page {
                Some(bp) => format!("{} {arrow}", bp + 1),
                None => format!("Blank {arrow}"),
            };
            let badge_size = vec2(52.0_f32.min(tr.width() - 4.0), 20.0);
            let badge = Rect::from_center_size(tr.center(), badge_size);
            painter.rect_filled(
                badge,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(21, 20, 15, 205),
            );
            painter.rect_stroke(
                badge,
                CornerRadius::same(3),
                Stroke::new(1.0_f32, PRESS_BLUE),
                StrokeKind::Inside,
            );
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace(11.5),
                PAPER,
            );
        }
    }
}

fn paint_dashed_rect(painter: &egui::Painter, rect: Rect, color: Color32) {
    super::schematics::paint_dashed_hline(painter, rect.left(), rect.right(), rect.top(), color);
    super::schematics::paint_dashed_hline(painter, rect.left(), rect.right(), rect.bottom(), color);
    let dash = 4.0;
    let gap = 3.0;
    let mut y = rect.top();
    while y < rect.bottom() {
        let end = (y + dash).min(rect.bottom());
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.left(), end)],
            Stroke::new(1.0_f32, color),
        );
        painter.line_segment(
            [Pos2::new(rect.right(), y), Pos2::new(rect.right(), end)],
            Stroke::new(1.0_f32, color),
        );
        y += dash + gap;
    }
}

fn show_book_dummy(
    ui: &mut egui::Ui,
    selected_sig: &mut usize,
    plan: Option<&ImpositionPlan>,
    unit: MeasurementUnit,
) {
    let Some(plan) = plan else {
        ui.label(
            egui::RichText::new(
                "Load a PDF to inspect the collated book dummy and signature gatherings.",
            )
            .color(NEWSPRINT),
        );
        return;
    };

    ui.heading("Collated Book Block Dummy");
    ui.label(
        egui::RichText::new(format!(
            "{} book pages (+ {} blanks) · {} physical sheets · Finished trim {}",
            plan.statistics.source_pages,
            plan.statistics.blank_pages,
            plan.statistics.physical_sheets,
            format_size(plan.finish_size, unit),
        ))
        .color(NEWSPRINT)
        .monospace(),
    );
    ui.add_space(10.0);

    if plan.signatures.is_empty() {
        ui.label("Flat cut-leaf binding (no folded signatures). Switch to Sheet Proof to verify cut-and-stack sheet order.");
        return;
    }

    *selected_sig = (*selected_sig).min(plan.signatures.len().saturating_sub(1));

    // Visual Spine Collation Diagram across all signatures
    let spine_h = 110.0;
    let avail_w = ui.available_width().max(240.0);
    let (spine_rect, _) = ui.allocate_exact_size(vec2(avail_w, spine_h), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(spine_rect, CornerRadius::same(4), INK);
    painter.rect_stroke(
        spine_rect,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );

    let count = plan.signatures.len();
    let col_w = ((spine_rect.width() - 24.0) / count.max(1) as f32).clamp(10.0, 44.0);
    let step_h = ((spine_rect.height() - 28.0) / count.clamp(1, 12) as f32).max(5.0);

    for (i, _sig) in plan.signatures.iter().enumerate() {
        let x = spine_rect.left() + 12.0 + i as f32 * col_w;
        if x + col_w > spine_rect.right() - 6.0 {
            break;
        }
        let col = Rect::from_min_size(
            Pos2::new(x, spine_rect.top() + 10.0),
            vec2(col_w - 3.0, spine_rect.height() - 24.0),
        );
        let is_sel = i == *selected_sig;
        let resp = ui.interact(col, ui.id().with(("dummy_sig", i)), Sense::click());
        if resp.clicked() {
            *selected_sig = i;
        }
        painter.rect_filled(
            col,
            CornerRadius::same(2),
            if is_sel {
                Color32::from_rgb(44, 62, 74)
            } else {
                Color32::from_rgb(32, 30, 24)
            },
        );
        painter.rect_stroke(
            col,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, if is_sel { PRESS_BLUE } else { HAIRLINE }),
            StrokeKind::Inside,
        );

        // Outer-spine stepped collation mark preview
        let step_y = col.top() + (i % 12) as f32 * step_h;
        let mark_rect = Rect::from_min_size(
            Pos2::new(col.left() + 2.0, step_y.min(col.bottom() - 8.0)),
            vec2((col.width() - 4.0).max(4.0), 6.0),
        );
        painter.rect_filled(mark_rect, 1.0, VERMILION);

        if col.width() >= 18.0 {
            painter.text(
                Pos2::new(col.center().x, col.bottom() + 7.0),
                Align2::CENTER_CENTER,
                format!("S{}", i + 1),
                FontId::monospace(9.5),
                if is_sel { PAPER } else { NEWSPRINT },
            );
        }
    }

    ui.add_space(10.0);
    let sig = &plan.signatures[*selected_sig];
    ui.label(
        egui::RichText::new(format!(
            "Signature {} of {} — {} nested physical sheets (Sheets {}..={}) · Max creep {:.2} mm · {} padding blanks",
            sig.index + 1,
            plan.signatures.len(),
            sig.sheet_count(),
            sig.physical_sheets.start + 1,
            sig.physical_sheets.end,
            sig.total_creep.mm(),
            sig.padding_pages,
        ))
        .strong(),
    );

    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("dummy_sheets_table")
        .show(ui, |ui| {
            egui::Grid::new("dummy_sig_detail_grid")
                .striped(true)
                .num_columns(4)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("Nesting");
                    ui.strong("Physical Sheet");
                    ui.strong("Front Book Pages");
                    ui.strong("Back Book Pages");
                    ui.end_row();

                    for (depth, sheet_idx) in sig.physical_sheets.clone().enumerate() {
                        let role = if depth == 0 {
                            "Outermost (Collation Spine)"
                        } else if depth + 1 == sig.sheet_count() {
                            "Innermost Valley (Sewing)"
                        } else {
                            "Nested Middle"
                        };
                        ui.label(role);
                        ui.monospace(format!("Sheet #{}", sheet_idx + 1));

                        if let Some(phys) = plan.physical_sheets.get(sheet_idx) {
                            let front_pages =
                                format_placed_pages(plan.printer_pages.get(phys.front));
                            let back_pages = format_placed_pages(
                                phys.back.and_then(|b| plan.printer_pages.get(b)),
                            );
                            ui.monospace(front_pages);
                            ui.monospace(back_pages);
                        } else {
                            ui.label("—");
                            ui.label("—");
                        }
                        ui.end_row();
                    }
                });
        });
}

fn format_placed_pages(pp: Option<&PlannedPrinterPage>) -> String {
    let Some(pp) = pp else {
        return "—".into();
    };
    pp.placements
        .iter()
        .map(|pl| {
            pl.book_page
                .map_or_else(|| "Blank".into(), |bp| format!("p.{}", bp + 1))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn show_source_inspector(
    ui: &mut egui::Ui,
    doc_idx: &mut usize,
    snapshots: &[PdfSourceSnapshot],
    unit: MeasurementUnit,
) {
    if snapshots.is_empty() {
        ui.label(egui::RichText::new("No source PDFs loaded yet.").color(NEWSPRINT));
        return;
    }

    *doc_idx = (*doc_idx).min(snapshots.len().saturating_sub(1));
    if snapshots.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for (i, snap) in snapshots.iter().enumerate() {
                let title = match snap.identity() {
                    SourceIdentity::File(p) => p.file_name().map_or_else(
                        || format!("Document {}", i + 1),
                        |n| n.to_string_lossy().into_owned(),
                    ),
                    SourceIdentity::Generated(label) => label.clone(),
                };
                if ui.selectable_label(*doc_idx == i, title).clicked() {
                    *doc_idx = i;
                }
            }
        });
        ui.separator();
    }

    let snap = &snapshots[*doc_idx];
    let text_findings = snap.text_map_findings().len();
    let health_msg = if text_findings == 0 {
        format!(
            "✓ {} pages inspected · ToUnicode text maps healthy",
            snap.geometry().len()
        )
    } else {
        format!(
            "⚠ {} pages inspected · {text_findings} pathological ToUnicode font maps detected",
            snap.geometry().len()
        )
    };
    ui.label(
        egui::RichText::new(health_msg)
            .color(if text_findings == 0 { SAGE_OK } else { BRASS })
            .monospace(),
    );
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("source_inspector_scroll")
        .show(ui, |ui| {
            egui::Grid::new("source_boxes_grid")
                .striped(true)
                .num_columns(6)
                .spacing([16.0, 5.0])
                .show(ui, |ui| {
                    ui.strong("Page");
                    ui.strong("MediaBox");
                    ui.strong("CropBox");
                    ui.strong("Explicit TrimBox");
                    ui.strong("Explicit BleedBox");
                    ui.strong("Rotation");
                    ui.end_row();

                    for (idx, page) in snap.geometry().iter().enumerate() {
                        ui.monospace(format!("{}", idx + 1));
                        ui.monospace(format_size(page.media_box.size(), unit));
                        ui.monospace(format_size(page.crop_box.rect.size(), unit));
                        ui.monospace(
                            page.explicit_trim_box()
                                .map_or_else(|| "—".into(), |r| format_size(r.size(), unit)),
                        );
                        let explicit_bleed = (page.bleed_box.origin == BoxOrigin::Explicit)
                            .then_some(page.bleed_box.rect);
                        ui.monospace(
                            explicit_bleed
                                .map_or_else(|| "—".into(), |r| format_size(r.size(), unit)),
                        );
                        ui.monospace(format!("{}°", page.rotation));
                        ui.end_row();
                    }
                });
        });
}
