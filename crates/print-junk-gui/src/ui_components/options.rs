//! Semantic building blocks for every module's settings panel. These describe
//! hierarchy and intent while callers keep ownership of domain state and render
//! their concrete controls through closures.

use eframe::egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Core,
    Advanced,
}

#[derive(Debug, Clone, Copy)]
pub struct SectionSpec<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub help: Option<&'a str>,
    pub kind: SectionKind,
    pub default_open: bool,
}

impl<'a> SectionSpec<'a> {
    pub const fn core(id: &'a str, title: &'a str, help: &'a str) -> Self {
        Self {
            id,
            title,
            help: Some(help),
            kind: SectionKind::Core,
            default_open: true,
        }
    }

    pub const fn advanced(id: &'a str, title: &'a str, help: &'a str) -> Self {
        Self {
            id,
            title,
            help: Some(help),
            kind: SectionKind::Advanced,
            default_open: false,
        }
    }

    pub const fn plain(id: &'a str, title: &'a str, default_open: bool) -> Self {
        Self {
            id,
            title,
            help: None,
            kind: SectionKind::Core,
            default_open,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionNesting {
    Primary,
    Dependent,
}

#[derive(Debug, Clone, Copy)]
pub struct OptionSpec<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub help: Option<&'a str>,
    pub enabled: bool,
    pub nesting: OptionNesting,
}

impl<'a> OptionSpec<'a> {
    pub const fn new(id: &'a str, label: &'a str) -> Self {
        Self {
            id,
            label,
            help: None,
            enabled: true,
            nesting: OptionNesting::Primary,
        }
    }

    pub const fn help(mut self, help: &'a str) -> Self {
        self.help = Some(help);
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn dependent(mut self) -> Self {
        self.nesting = OptionNesting::Dependent;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Warning,
}

fn section_header(ui: &mut egui::Ui, spec: SectionSpec<'_>) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(spec.title.to_uppercase())
                .color(crate::theme::BRASS)
                .size(12.0)
                .strong(),
        );
        if spec.kind == SectionKind::Advanced {
            ui.label(
                egui::RichText::new("ADVANCED")
                    .color(crate::theme::NEWSPRINT)
                    .size(9.0),
            );
        }
        let rest = ui.available_rect_before_wrap();
        if rest.width() > 12.0 {
            ui.painter().hline(
                (rest.left() + 6.0)..=rest.right(),
                ui.cursor().center().y,
                egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE),
            );
        }
    });
}

pub fn options_section(
    ui: &mut egui::Ui,
    spec: SectionSpec<'_>,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(6.0);
    egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        ui.make_persistent_id(spec.id),
        spec.default_open,
    )
    .show_header(ui, |ui| section_header(ui, spec))
    .body(|ui| {
        if let Some(help) = spec.help {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(help)
                    .color(crate::theme::NEWSPRINT)
                    .size(11.0),
            );
            ui.add_space(6.0);
        }
        contents(ui);
    });
}

pub fn options_form(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([10.0, ui.spacing().item_spacing.y.max(5.0)])
        .show(ui, contents);
}

pub fn option_row<R>(
    ui: &mut egui::Ui,
    spec: OptionSpec<'_>,
    add_control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let label = ui
        .push_id(spec.id, |ui| {
            ui.add_enabled_ui(spec.enabled, |ui| {
                ui.horizontal(|ui| {
                    if spec.nesting == OptionNesting::Dependent {
                        let (rail, _) = ui.allocate_exact_size(
                            egui::vec2(12.0, ui.spacing().interact_size.y),
                            egui::Sense::hover(),
                        );
                        ui.painter().vline(
                            rail.center().x,
                            rail.y_range(),
                            egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE),
                        );
                    }
                    ui.label(spec.label)
                })
                .inner
            })
            .inner
        })
        .inner;
    let result = ui.add_enabled_ui(spec.enabled, add_control).inner;
    if let Some(help) = spec.help {
        label.on_hover_text(help);
    }
    ui.end_row();

    if let Some(help) = spec.help {
        ui.label("");
        ui.label(
            egui::RichText::new(help)
                .color(crate::theme::NEWSPRINT)
                .size(10.5),
        );
        ui.end_row();
    }
    result
}

pub fn notice(ui: &mut egui::Ui, kind: NoticeKind, message: &str) {
    let (symbol, color) = match kind {
        NoticeKind::Info => ("ℹ", crate::theme::NEWSPRINT),
        NoticeKind::Warning => ("⚠", crate::theme::BRASS),
    };
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(1.0_f32, crate::theme::HAIRLINE))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(symbol).color(color).strong());
                ui.add(egui::Label::new(message).wrap());
            });
        });
}
