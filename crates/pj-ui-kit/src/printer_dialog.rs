//! Shared Printer Profile & Duplex Calibration dialog backed by
//! `~/.config/print-junk/printers.json` (`ShopConfig`).
//!
//! Calibrating a printer once in `pj-impose` makes that exact profile
//! immediately available in `pj-cards` (and vice versa).

use std::path::PathBuf;

use eframe::egui;
use pj_calibration::CalibrationOptions;
use pj_units::{DuplexCalibration, FlipAxis, Orientation, PrinterProfile, ShopConfig, Size};

use crate::widgets::{
    STANDARD_PAPER_SIZES, button_group, enum_combo, form, form_row, length_field, wrapped_checkbox,
};

#[derive(Debug, Clone)]
pub struct CalibrationExportRequest {
    pub options: CalibrationOptions,
    pub output_path: PathBuf,
}

#[derive(Default)]
pub struct PrinterDialogState {
    pub open: bool,
    pub skew_top_mm: f64,
    pub skew_bottom_mm: f64,
}

#[derive(Default)]
pub struct PrinterDialogOutcome {
    pub shop_changed: bool,
    pub apply_to_job: bool,
    pub calibration_export: Option<CalibrationExportRequest>,
}

impl PrinterDialogState {
    /// Render the compact top-bar Printer Profile button (`🖨 <Printer Name> ▾`).
    pub fn top_bar_pill(&mut self, ui: &mut egui::Ui, shop: &ShopConfig) {
        let label = format!("🖨 {} ▾", shop.active_printer().name);
        if ui
            .button(label)
            .on_hover_text(
                "Active shop printer profile (shared across Print Junk Impose & Cards).\nClick to configure margins & duplex registration calibration.",
            )
            .clicked()
        {
            self.open = !self.open;
        }
    }

    /// Render the floating Printer Profile & Duplex Calibration window when open.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        shop: &mut ShopConfig,
        sheet_orientation: Orientation,
    ) -> PrinterDialogOutcome {
        let mut outcome = PrinterDialogOutcome::default();
        if !self.open {
            return outcome;
        }

        let mut keep_open = self.open;
        let unit = shop.display_unit;
        egui::Window::new("Printer Profiles & Duplex Calibration")
            .open(&mut keep_open)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Profile:");
                    let active_id = shop.active_printer_id.clone();
                    let active_name = shop.active_printer().name.clone();
                    egui::ComboBox::from_id_salt("shop_printer_select")
                        .selected_text(active_name)
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            for profile in &shop.printers {
                                if ui
                                    .selectable_label(profile.id == active_id, &profile.name)
                                    .clicked()
                                {
                                    shop.active_printer_id.clone_from(&profile.id);
                                    outcome.shop_changed = true;
                                    outcome.apply_to_job = true;
                                }
                            }
                        });

                    if ui.small_button("+ New").clicked() {
                        let next_num = shop.printers.len() + 1;
                        let id = format!("printer-{next_num}");
                        let mut fresh = PrinterProfile::default();
                        fresh.id.clone_from(&id);
                        fresh.name = format!("Shop Printer {next_num}");
                        shop.printers.push(fresh);
                        shop.active_printer_id = id;
                        outcome.shop_changed = true;
                        outcome.apply_to_job = true;
                    }
                    if shop.printers.len() > 1 && ui.small_button("Delete").clicked() {
                        let remove_id = shop.active_printer_id.clone();
                        shop.printers.retain(|p| p.id != remove_id);
                        if let Some(first) = shop.printers.first() {
                            shop.active_printer_id.clone_from(&first.id);
                        }
                        outcome.shop_changed = true;
                        outcome.apply_to_job = true;
                    }
                });

                ui.separator();

                let profile = shop.active_printer_mut();
                form(ui, "printer_profile_form", |ui| {
                    outcome.shop_changed |= form_row(ui, "Name", |ui| {
                        ui.text_edit_singleline(&mut profile.name).changed()
                    });
                    outcome.shop_changed |= form_row(ui, "Default Sheet", |ui| {
                        let changed = enum_combo(
                            ui,
                            "printer_default_paper",
                            &mut profile.paper,
                            STANDARD_PAPER_SIZES,
                        );
                        if changed {
                            outcome.apply_to_job = true;
                        }
                        changed
                    });
                    outcome.shop_changed |= form_row(ui, "Duplex Flip", |ui| {
                        let changed = button_group(
                            ui,
                            &mut profile.duplex_flip,
                            &[
                                (FlipAxis::LongEdge, "Long Edge"),
                                (FlipAxis::ShortEdge, "Short Edge"),
                            ],
                        );
                        if changed {
                            outcome.apply_to_job = true;
                        }
                        changed
                    });
                    outcome.shop_changed |= form_row(ui, "Manual Duplex", |ui| {
                        let changed = wrapped_checkbox(
                            ui,
                            &mut profile.manual_duplex_reverse_backs,
                            "Reverse Backs (N..1) on Separate Front/Back",
                        )
                        .changed();
                        if changed {
                            outcome.apply_to_job = true;
                        }
                        changed
                    });
                });

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("NON-PRINTABLE HARDWARE MARGINS")
                        .color(crate::theme::BRASS)
                        .size(11.0)
                        .strong(),
                );
                let mut m_changed = false;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Top");
                    m_changed |=
                        length_field(ui, &mut profile.unprintable_margins.top, unit, 0.0..=35.0);
                    ui.label("Bot");
                    m_changed |= length_field(
                        ui,
                        &mut profile.unprintable_margins.bottom,
                        unit,
                        0.0..=35.0,
                    );
                    ui.label("Left");
                    m_changed |=
                        length_field(ui, &mut profile.unprintable_margins.left, unit, 0.0..=35.0);
                    ui.label("Right");
                    m_changed |= length_field(
                        ui,
                        &mut profile.unprintable_margins.right,
                        unit,
                        0.0..=35.0,
                    );
                });
                if m_changed {
                    outcome.shop_changed = true;
                    outcome.apply_to_job = true;
                }

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("DUPLEX BACK-SIDE REGISTRATION CALIBRATION")
                        .color(crate::theme::BRASS)
                        .size(11.0)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new(
                        "Print the 2-page calibration PDF at 100% (Actual Size), hold it up to a light, and enter the (X, Y) coordinates where the front crosshair pierces the back ruler.",
                    )
                    .color(crate::theme::NEWSPRINT)
                    .size(11.0),
                );

                let mut x_mm = profile.duplex_calibration.back_offset_x.mm();
                let mut y_mm = profile.duplex_calibration.back_offset_y.mm();
                let mut rot_deg = profile.duplex_calibration.back_rotation_deg;
                ui.horizontal_wrapped(|ui| {
                    let xr = ui.add(
                        egui::DragValue::new(&mut x_mm)
                            .prefix("Back X ")
                            .suffix(" mm")
                            .speed(0.1)
                            .fixed_decimals(2)
                            .range(-25.0..=25.0),
                    );
                    let yr = ui.add(
                        egui::DragValue::new(&mut y_mm)
                            .prefix("Back Y ")
                            .suffix(" mm")
                            .speed(0.1)
                            .fixed_decimals(2)
                            .range(-25.0..=25.0),
                    );
                    let rr = ui.add(
                        egui::DragValue::new(&mut rot_deg)
                            .prefix("Skew ")
                            .suffix("°")
                            .speed(0.02)
                            .fixed_decimals(2)
                            .range(-5.0..=5.0),
                    );
                    if xr.changed() || yr.changed() || rr.changed() {
                        profile.duplex_calibration =
                            DuplexCalibration::from_mm_and_deg(x_mm, y_mm, rot_deg);
                        outcome.shop_changed = true;
                        outcome.apply_to_job = true;
                    }
                    if !profile.duplex_calibration.is_zero() && ui.small_button("Reset").clicked() {
                        profile.duplex_calibration = DuplexCalibration::ZERO;
                        outcome.shop_changed = true;
                        outcome.apply_to_job = true;
                    }
                });

                let (sw, sh) = profile.paper.dimensions_with_orientation(sheet_orientation);
                let sheet_size = Size::from_mm(f64::from(sw), f64::from(sh));
                let cal_opts = CalibrationOptions::new(sheet_size, profile.duplex_flip)
                    .with_calibration(profile.duplex_calibration);
                let span_mm = cal_opts.corner_vertical_span_mm();

                ui.collapsing("Calculate skew from top & bottom corner X drift", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut self.skew_top_mm)
                                .prefix("Top X ")
                                .suffix(" mm")
                                .speed(0.1)
                                .fixed_decimals(2)
                                .range(-15.0..=15.0),
                        );
                        ui.add(
                            egui::DragValue::new(&mut self.skew_bottom_mm)
                                .prefix("Bottom X ")
                                .suffix(" mm")
                                .speed(0.1)
                                .fixed_decimals(2)
                                .range(-15.0..=15.0),
                        );
                        let computed = DuplexCalibration::rotation_deg_from_vertical_drift(
                            self.skew_top_mm,
                            self.skew_bottom_mm,
                            span_mm,
                        );
                        if ui.small_button(format!("Apply ({computed:+.2}°)")).clicked() {
                            profile.duplex_calibration.back_rotation_deg = computed;
                            outcome.shop_changed = true;
                            outcome.apply_to_job = true;
                        }
                    });
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let cal_label = if profile.duplex_calibration.is_zero() {
                        "Save 2-Page Calibration Sheet…"
                    } else {
                        "Save 2-Page Verification Sheet…"
                    };
                    if ui.button(cal_label).clicked()
                        && let Some(output_path) = rfd::FileDialog::new()
                            .add_filter("PDF", &["pdf"])
                            .set_file_name(cal_opts.default_filename())
                            .save_file()
                    {
                        outcome.calibration_export = Some(CalibrationExportRequest {
                            options: cal_opts,
                            output_path,
                        });
                    }

                    if ui.button("Apply Profile to Current Job").clicked() {
                        outcome.apply_to_job = true;
                    }
                });
            });

        self.open = keep_open;
        outcome
    }
}
