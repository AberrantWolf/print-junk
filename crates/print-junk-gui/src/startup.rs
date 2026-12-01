use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Which feature tab is currently active.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Viewer,
    Flashcards,
    Impose,
    Typesetting,
}

impl Mode {
    /// All modes paired with the icon and label used in the tab bar and the
    /// startup selector. Single source of truth so the two stay in sync.
    pub const ALL: [(Mode, &'static str, &'static str); 4] = [
        (Mode::Viewer, "📄", "Viewer"),
        (Mode::Flashcards, "🃏", "Flashcards"),
        (Mode::Impose, "📑", "Impose"),
        (Mode::Typesetting, "📝", "Authoring"),
    ];
}

/// How the app decides which tab to open on launch.
#[derive(Default, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
pub enum StartupBehavior {
    /// Show the startup selector every launch.
    #[default]
    AlwaysAsk,
    /// Open straight into [`StartupSettings::default_mode`].
    AlwaysUse,
    /// Open straight into the last tab that was active.
    UseLast,
}

#[derive(Debug, Clone)]
pub struct HomeProjectInfo {
    pub name: String,
    pub title: Option<String>,
    pub path: Option<std::path::PathBuf>,
    pub dirty: bool,
    pub modules: Vec<String>,
    pub badges: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum HomeAction {
    Continue,
    New(Mode),
    OpenProject,
    #[cfg(not(target_arch = "wasm32"))]
    OpenRecent(std::path::PathBuf),
    RestorePrevious,
}

/// Persisted startup preferences (stored via eframe; works on desktop and web).
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupSettings {
    pub behavior: StartupBehavior,
    /// Remembered choice for [`StartupBehavior::AlwaysUse`].
    pub default_mode: Mode,
    /// Last active tab, updated on save; used by [`StartupBehavior::UseLast`].
    pub last_mode: Mode,
    /// Recently opened/saved project files, most-recent first.
    pub recent_projects: Vec<std::path::PathBuf>,
    pub recent_summaries: BTreeMap<std::path::PathBuf, RecentProjectSummary>,
    /// Short-lived filesystem status cache so Home does not call `stat()` every frame.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    path_status_cache: BTreeMap<std::path::PathBuf, CachedPathStatus>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct CachedPathStatus {
    exists: bool,
    modified: Option<String>,
    checked_at: std::time::Instant,
}

impl StartupSettings {
    #[cfg(not(target_arch = "wasm32"))]
    fn path_status(&mut self, path: &std::path::Path) -> (bool, Option<String>) {
        const TTL: std::time::Duration = std::time::Duration::from_secs(2);
        let now = std::time::Instant::now();
        if let Some(cached) = self.path_status_cache.get(path)
            && now.duration_since(cached.checked_at) < TTL
        {
            return (cached.exists, cached.modified.clone());
        }
        let exists = path.exists();
        let modified = if exists { modified_label(path) } else { None };
        self.path_status_cache.insert(
            path.to_path_buf(),
            CachedPathStatus {
                exists,
                modified: modified.clone(),
                checked_at: now,
            },
        );
        (exists, modified)
    }

    #[cfg(target_arch = "wasm32")]
    fn path_status(&mut self, _path: &std::path::Path) -> (bool, Option<String>) {
        (false, None)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentProjectSummary {
    pub title: Option<String>,
    pub modules: Vec<String>,
    pub badges: Vec<String>,
}

impl StartupSettings {
    /// Remove labels written by the retired publisher workflow. Recent-project
    /// summaries are cached independently of the project archive, so archive
    /// migration alone cannot update the Home screen.
    pub fn normalize_retired_ebook_labels(&mut self) {
        for summary in self.recent_summaries.values_mut() {
            for module in &mut summary.modules {
                if module == "Typesetting" {
                    *module = "Authoring".into();
                }
            }
            let retired = summary.badges.iter().any(|badge| {
                matches!(
                    badge.as_str(),
                    "EPUB"
                        | "Publisher styling"
                        | "Retypeset"
                        | "Mixed layout"
                        | "Fixed layout"
                        | "Reflowable"
                )
            });
            summary.badges.retain(|badge| {
                !matches!(
                    badge.as_str(),
                    "EPUB"
                        | "Publisher styling"
                        | "Retypeset"
                        | "Mixed layout"
                        | "Fixed layout"
                        | "Reflowable"
                )
            });
            if retired
                && !summary
                    .badges
                    .iter()
                    .any(|badge| badge == "Ebook conversion retired")
            {
                summary.badges.push("Ebook conversion retired".into());
            }
        }
    }

    /// Record a project path as most-recently used (deduped, capped).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn push_recent_project(&mut self, path: std::path::PathBuf, summary: RecentProjectSummary) {
        self.recent_projects.retain(|p| p != &path);
        self.recent_summaries.insert(path.clone(), summary);
        self.recent_projects.insert(0, path);
        self.recent_projects.truncate(8);
        self.recent_summaries
            .retain(|path, _| self.recent_projects.contains(path));
    }
}

impl StartupSettings {
    /// The tab to open into on launch.
    pub fn initial_mode(&self) -> Mode {
        match self.behavior {
            StartupBehavior::AlwaysAsk | StartupBehavior::UseLast => self.last_mode,
            StartupBehavior::AlwaysUse => self.default_mode,
        }
    }

    /// Whether the startup selector should be shown automatically on launch.
    pub fn should_show_on_launch(&self) -> bool {
        self.behavior == StartupBehavior::AlwaysAsk
    }
}

fn project_button(ui: &mut egui::Ui, emoji: &str, label: &str) -> bool {
    let text = egui::RichText::new(format!("{emoji}\n{label}")).size(18.0);
    ui.add_sized([ui.available_width(), 82.0], egui::Button::new(text))
        .clicked()
}

/// Responsive Home surface. Actions are returned to the app so resetting or
/// restoring a project remains one centralized operation.
pub fn show_home(
    ui: &mut egui::Ui,
    settings: &mut StartupSettings,
    current: Option<&HomeProjectInfo>,
    has_previous: bool,
) -> Option<HomeAction> {
    let mut action = None;
    let available = ui.available_size();
    let horizontal_gutter = if available.x < 360.0 { 8.0 } else { 16.0 };
    let card_width = (available.x - horizontal_gutter * 2.0).clamp(0.0, 760.0);
    let inner_margin: i8 = if card_width < 420.0 { 16 } else { 28 };
    // The visual mass varies with recents, but this keeps the primary panel
    // optically centered on roomy screens without wasting narrow-window space.
    let top_space = ((available.y - 700.0) / 2.0).max(16.0);
    ui.add_space(top_space);
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - card_width) / 2.0).max(0.0));
            egui::Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().window_stroke)
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(inner_margin, 24))
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width((card_width - f32::from(inner_margin) * 2.0).max(1.0));
                        ui.heading("Print Junk");
                        ui.label("Prepare documents for printing, binding, and the pressroom.");
                        ui.add_space(16.0);

                        if let Some(project) = current {
                            let section_width = ui.available_width();
                            egui::Frame::group(ui.style())
                                .inner_margin(14.0)
                                .show(ui, |ui| {
                                    ui.set_min_width((section_width - 28.0).max(0.0));
                                    ui.label(
                                        egui::RichText::new("CONTINUE WORKING")
                                            .monospace()
                                            .strong(),
                                    );
                                    ui.heading(&project.name);
                                    if let Some(title) = &project.title
                                        && title != &project.name
                                    {
                                        ui.label(title);
                                    }
                                    if let Some(path) = &project.path {
                                        let (exists, modified) = settings.path_status(path);
                                        let availability = if exists {
                                            "available"
                                        } else {
                                            "source unavailable"
                                        };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {availability}",
                                                path.display()
                                            ))
                                            .small()
                                            .weak(),
                                        );
                                        if let Some(modified) = modified {
                                            ui.label(egui::RichText::new(modified).small().weak());
                                        }
                                    } else {
                                        ui.label(
                                            egui::RichText::new("Automatic reference-only session")
                                                .small()
                                                .weak(),
                                        );
                                    }
                                    ui.horizontal_wrapped(|ui| {
                                        for module in &project.modules {
                                            ui.label(
                                                egui::RichText::new(module).monospace().strong(),
                                            );
                                        }
                                        for badge in &project.badges {
                                            ui.label(egui::RichText::new(badge).monospace().weak());
                                        }
                                        if project.dirty {
                                            ui.label(
                                                egui::RichText::new("Unsaved changes").strong(),
                                            );
                                        }
                                    });
                                    if ui.button("Continue project").clicked() {
                                        action = Some(HomeAction::Continue);
                                    }
                                });
                            ui.add_space(18.0);
                        }

                        ui.heading("Start something new");
                        let cards = [
                            (Mode::Viewer, "📄", "View a PDF"),
                            (Mode::Flashcards, "🃏", "Make flashcards"),
                            (Mode::Impose, "📑", "Impose a book"),
                            (Mode::Typesetting, "📝", "Typeset your writing"),
                        ];
                        if ui.available_width() < 480.0 {
                            for (mode, icon, label) in cards {
                                if project_button(ui, icon, label) {
                                    action = Some(HomeAction::New(mode));
                                }
                            }
                        } else {
                            ui.columns(2, |columns| {
                                for (index, (mode, icon, label)) in cards.into_iter().enumerate() {
                                    if project_button(&mut columns[index % 2], icon, label) {
                                        action = Some(HomeAction::New(mode));
                                    }
                                }
                            });
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.button("Open project…").clicked() {
                                action = Some(HomeAction::OpenProject);
                            }
                            if has_previous && ui.button("Restore previous session").clicked() {
                                action = Some(HomeAction::RestorePrevious);
                            }
                        });

                        #[cfg(not(target_arch = "wasm32"))]
                        if !settings.recent_projects.is_empty() {
                            ui.add_space(16.0);
                            ui.heading("Recent projects");
                            for path in settings.recent_projects.clone() {
                                let name = path.file_name().map_or_else(
                                    || path.display().to_string(),
                                    |name| name.to_string_lossy().into_owned(),
                                );
                                let (exists, _) = settings.path_status(&path);
                                let suffix = if exists { "" } else { " · unavailable" };
                                if ui.button(format!("{name}{suffix}")).clicked() {
                                    action = Some(HomeAction::OpenRecent(path.clone()));
                                }
                                if let Some(summary) = settings.recent_summaries.get(&path) {
                                    ui.horizontal_wrapped(|ui| {
                                        if let Some(title) = &summary.title {
                                            ui.label(egui::RichText::new(title).small());
                                        }
                                        for label in summary.modules.iter().chain(&summary.badges) {
                                            ui.label(
                                                egui::RichText::new(label)
                                                    .small()
                                                    .monospace()
                                                    .weak(),
                                            );
                                        }
                                    });
                                }
                            }
                        }

                        ui.add_space(18.0);
                        ui.separator();
                        ui.label("On startup:");
                        ui.radio_value(
                            &mut settings.behavior,
                            StartupBehavior::AlwaysAsk,
                            "Show Home",
                        );
                        ui.radio_value(
                            &mut settings.behavior,
                            StartupBehavior::UseLast,
                            "Continue the last session",
                        );
                        ui.horizontal(|ui| {
                            ui.radio_value(
                                &mut settings.behavior,
                                StartupBehavior::AlwaysUse,
                                "Always open:",
                            );
                            let selected = match settings.default_mode {
                                Mode::Viewer => "PDF Viewer",
                                Mode::Impose => "Imposition",
                                Mode::Flashcards => "Flashcards",
                                Mode::Typesetting => "Authoring",
                            };
                            egui::ComboBox::from_id_salt("startup_default_mode")
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut settings.default_mode,
                                        Mode::Viewer,
                                        "PDF Viewer",
                                    );
                                    ui.selectable_value(
                                        &mut settings.default_mode,
                                        Mode::Impose,
                                        "Imposition",
                                    );
                                    ui.selectable_value(
                                        &mut settings.default_mode,
                                        Mode::Flashcards,
                                        "Flashcards",
                                    );
                                    #[cfg(not(target_arch = "wasm32"))]
                                    ui.selectable_value(
                                        &mut settings.default_mode,
                                        Mode::Typesetting,
                                        "Authoring",
                                    );
                                });
                        });
                    });
                });
        });
    });
    action
}

#[cfg(not(target_arch = "wasm32"))]
fn modified_label(path: &std::path::Path) -> Option<String> {
    let elapsed = path.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    let seconds = elapsed.as_secs();
    let relative = if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 60 * 60 {
        format!("{} min ago", seconds / 60)
    } else if seconds < 24 * 60 * 60 {
        format!("{} h ago", seconds / (60 * 60))
    } else {
        format!("{} d ago", seconds / (24 * 60 * 60))
    };
    Some(format!("Last modified {relative}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_publisher_labels_migrate_as_one_actionable_badge() {
        let path = std::path::PathBuf::from("book.pjproj");
        let mut settings = StartupSettings::default();
        settings.recent_summaries.insert(
            path.clone(),
            RecentProjectSummary {
                modules: vec!["Typesetting".into()],
                badges: vec![
                    "EPUB".into(),
                    "Publisher styling".into(),
                    "Mixed layout".into(),
                ],
                ..RecentProjectSummary::default()
            },
        );
        settings.normalize_retired_ebook_labels();
        let summary = &settings.recent_summaries[&path];
        assert_eq!(summary.modules, ["Authoring"]);
        assert_eq!(summary.badges, ["Ebook conversion retired"]);
    }
}
