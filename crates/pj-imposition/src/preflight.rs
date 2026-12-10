use crate::SignaturePolicy;
use crate::config::{
    BleedRepair, CreepDirection, CreepOptions, FinishSizeBasis, ProductionOptions, ScalingPolicy,
};
use crate::types::BindingType;
use pj_units::{Insets, Length, Orientation, PaperSize, PaperStockPreset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightSeverity {
    /// Tier 2: Actionable bindery advisory; never blocks preview or export.
    Warning,
    /// Tier 3: True physical/corruption blocker; prevents broken output.
    Blocking,
}

/// Machine-applicable 1-click resolution attached directly to a preflight finding.
#[derive(Debug, Clone, PartialEq)]
pub enum PreflightFix {
    /// Switch finished sizing to the sheet-to-page auto-sizer (`FitSheet`).
    AutoSizeToSheet { preserve_aspect: bool },
    /// Switch the press sheet to a larger standard paper size.
    SetPressSheet(PaperSize),
    /// Scale outlier/mismatched source pages proportionally into the finished trim.
    ScalePagesToFit,
    /// Enable synthetic bleed repair (e.g. `VectorMirror`).
    SetBleedRepair(BleedRepair),
    /// Treat the job as a 0 mm bleed white-margin book.
    UseZeroBleed,
    /// Accept insufficient supplied bleed without synthetic repair.
    AcceptInsufficientBleed,
    /// Split an overly thick single saddle-stitch booklet into sewn multi-signatures.
    SwitchToSewnSignatures { sheets_per_signature: usize },
    /// Enable caliper-based paper creep compensation.
    EnablePaperCreep(PaperStockPreset),
    /// Switch signature policy to `Balanced` to minimize/eliminate blank pages.
    BalanceSignatures,
    /// Turn off outer marks so an exact-fit sheet (like 2×A5 on A4) fits without oversized paper.
    DisableOuterMarks,
    /// Acknowledge migrated manual press margins.
    AcceptReviewedMargins,
}

impl PreflightFix {
    pub fn label(&self) -> String {
        match self {
            Self::AutoSizeToSheet {
                preserve_aspect: true,
            } => "Auto-size pages to fit sheet".into(),
            Self::AutoSizeToSheet {
                preserve_aspect: false,
            } => "Fill printable sheet cells".into(),
            Self::SetPressSheet(paper) => format!("Switch sheet to {}", paper.name()),
            Self::ScalePagesToFit => "Scale pages to fit trim".into(),
            Self::SetBleedRepair(BleedRepair::VectorMirror) => "Mirror page edges for bleed".into(),
            Self::SetBleedRepair(BleedRepair::RasterMirror) => {
                "Raster-mirror page edges for bleed".into()
            }
            Self::SetBleedRepair(BleedRepair::RasterRepeatEdge) => {
                "Repeat edge pixels for bleed".into()
            }
            Self::SetBleedRepair(BleedRepair::None) => "Disable bleed repair".into(),
            Self::UseZeroBleed => "Use 0 mm bleed (white-margin book)".into(),
            Self::AcceptInsufficientBleed => "Accept bleed shortfall".into(),
            Self::SwitchToSewnSignatures {
                sheets_per_signature,
            } => format!("Switch to {sheets_per_signature}-sheet sewn signatures"),
            Self::EnablePaperCreep(preset) => format!("Add creep ({})", preset.label()),
            Self::BalanceSignatures => "Balance signatures".into(),
            Self::DisableOuterMarks => "Turn off outer print marks".into(),
            Self::AcceptReviewedMargins => "Accept press margins".into(),
        }
    }

    pub fn apply(&self, options: &mut ProductionOptions) {
        match *self {
            Self::AutoSizeToSheet { preserve_aspect } => {
                options.finish_size = FinishSizeBasis::FitSheet { preserve_aspect };
                if options.scaling == ScalingPolicy::ActualSize {
                    options.scaling = ScalingPolicy::FitFinish;
                }
            }
            Self::SetPressSheet(paper) => {
                let (w, h) = paper.dimensions_with_orientation(Orientation::Portrait);
                options.press_sheet = pj_units::Size::from_mm(f64::from(w), f64::from(h));
            }
            Self::ScalePagesToFit => {
                options.scaling = ScalingPolicy::FitFinish;
            }
            Self::SetBleedRepair(repair) => {
                options.bleed.repair = repair;
            }
            Self::UseZeroBleed => {
                options.bleed.auto_detect = false;
                options.bleed.required = Insets::uniform(Length::ZERO);
            }
            Self::AcceptInsufficientBleed => {
                options.bleed.accept_insufficient = true;
            }
            Self::SwitchToSewnSignatures {
                sheets_per_signature,
            } => {
                options.binding = BindingType::SewnCase;
                options.signatures.maximum_sheets = sheets_per_signature.max(1);
                options.signatures.policy = SignaturePolicy::Balanced;
            }
            Self::EnablePaperCreep(preset) => {
                options.creep = CreepOptions::CaliperEstimate {
                    caliper: preset.caliper(),
                    direction: CreepDirection::In,
                };
            }
            Self::BalanceSignatures => {
                options.signatures.policy = SignaturePolicy::Balanced;
                options.signatures.minimum_sheets = None;
                options.signatures.last_signatures = None;
            }
            Self::DisableOuterMarks => {
                options.marks.trim = false;
                options.marks.bleed = false;
                options.marks.fold = false;
                options.marks.registration = false;
            }
            Self::AcceptReviewedMargins => {
                options.press_margins_need_review = false;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreflightIssue {
    pub severity: PreflightSeverity,
    pub page: Option<usize>,
    pub message: String,
    pub locations: Vec<PreflightLocation>,
    pub fixes: Vec<PreflightFix>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightLocation {
    pub document: pj_geometry::SourceIdentity,
    pub document_index: usize,
    pub local_page: usize,
    pub job_page: usize,
}

/// Transparent Tier-1 assumption made by the planner so the UI/CLI can show
/// what was inferred without spamming warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct AssumedSetting {
    pub summary: String,
    pub detail: String,
}

pub fn group_preflight_issues(issues: &[PreflightIssue]) -> Vec<PreflightIssue> {
    struct Group {
        severity: PreflightSeverity,
        message: String,
        pages: Vec<usize>,
        unscoped_count: usize,
        fixes: Vec<PreflightFix>,
    }
    let mut groups: Vec<Group> = Vec::new();
    for issue in issues {
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g.severity == issue.severity && g.message == issue.message)
        {
            if let Some(page) = issue.page {
                group.pages.push(page);
            } else {
                group.unscoped_count += 1;
            }
            for fix in &issue.fixes {
                if !group.fixes.contains(fix) {
                    group.fixes.push(fix.clone());
                }
            }
        } else {
            groups.push(Group {
                severity: issue.severity,
                message: issue.message.clone(),
                pages: issue.page.into_iter().collect(),
                unscoped_count: usize::from(issue.page.is_none()),
                fixes: issue.fixes.clone(),
            });
        }
    }

    groups
        .into_iter()
        .map(|mut group| {
            group.pages.sort_unstable();
            group.pages.dedup();
            let scope = if group.pages.len() > 12 {
                format!(
                    "{} pages ({}–{}): ",
                    group.pages.len(),
                    group.pages[0],
                    group.pages[group.pages.len() - 1]
                )
            } else if group.pages.len() > 1 {
                format!(
                    "Pages {} ({} pages): ",
                    page_ranges(&group.pages),
                    group.pages.len()
                )
            } else if let Some(page) = group.pages.first() {
                format!("Page {page}: ")
            } else if group.unscoped_count > 1 {
                format!("{} occurrences: ", group.unscoped_count)
            } else {
                String::new()
            };
            PreflightIssue {
                severity: group.severity,
                page: None,
                message: format!("{scope}{}", group.message),
                locations: issues
                    .iter()
                    .filter(|issue| {
                        issue.severity == group.severity && issue.message == group.message
                    })
                    .flat_map(|issue| issue.locations.clone())
                    .collect(),
                fixes: group.fixes,
            }
        })
        .collect()
}

fn page_ranges(pages: &[usize]) -> String {
    let mut ranges = Vec::new();
    let mut start = pages[0];
    let mut end = start;
    for &page in &pages[1..] {
        if page == end + 1 {
            end = page;
        } else {
            ranges.push(format_page_range(start, end));
            start = page;
            end = page;
        }
    }
    ranges.push(format_page_range(start, end));
    ranges.join(", ")
}

fn format_page_range(start: usize, end: usize) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}–{end}")
    }
}

pub(crate) fn block(page: Option<usize>, message: &str) -> PreflightIssue {
    PreflightIssue {
        locations: Vec::new(),
        severity: PreflightSeverity::Blocking,
        page,
        message: message.into(),
        fixes: Vec::new(),
    }
}

pub(crate) fn block_with_fixes(
    page: Option<usize>,
    message: &str,
    fixes: Vec<PreflightFix>,
) -> PreflightIssue {
    PreflightIssue {
        locations: Vec::new(),
        severity: PreflightSeverity::Blocking,
        page,
        message: message.into(),
        fixes,
    }
}

pub(crate) fn warn_with_fixes(
    page: Option<usize>,
    message: impl Into<String>,
    fixes: Vec<PreflightFix>,
) -> PreflightIssue {
    PreflightIssue {
        locations: Vec::new(),
        severity: PreflightSeverity::Warning,
        page,
        message: message.into(),
        fixes,
    }
}

pub(crate) fn check_bleed(
    page: usize,
    a: Insets,
    required: Insets,
    o: &ProductionOptions,
    issues: &mut Vec<PreflightIssue>,
) {
    for (name, got, need) in [
        ("top", a.top, required.top),
        ("bottom", a.bottom, required.bottom),
        ("left", a.left, required.left),
        ("right", a.right, required.right),
    ] {
        if need > Length::ZERO && got.points() + 0.01 < need.points() {
            if o.bleed.repair == BleedRepair::None && !o.bleed.accept_insufficient {
                issues.push(block_with_fixes(
                    Some(page),
                    &format!(
                        "{name} bleed is {:.2} mm; {:.2} mm is required",
                        got.mm().max(0.0),
                        need.mm()
                    ),
                    vec![
                        PreflightFix::SetBleedRepair(BleedRepair::VectorMirror),
                        PreflightFix::UseZeroBleed,
                        PreflightFix::AcceptInsufficientBleed,
                    ],
                ));
            } else {
                issues.push(PreflightIssue {
                    locations: Vec::new(),
                    severity: PreflightSeverity::Warning,
                    page: Some(page),
                    message: format!(
                        "{name} bleed shortfall will be {}",
                        if o.bleed.repair == BleedRepair::None {
                            "accepted"
                        } else {
                            "synthetically repaired"
                        }
                    ),
                    fixes: Vec::new(),
                });
            }
        }
    }
}

pub fn summarize_pages(pages: &[usize], total_pages: usize) -> String {
    if pages.is_empty() {
        "No pages".into()
    } else if pages.len() == total_pages && pages.iter().copied().eq(1..=total_pages) {
        format!("All {total_pages} pages")
    } else if pages.len() > 12 {
        format!(
            "{} pages ({}–{})",
            pages.len(),
            pages[0],
            pages[pages.len() - 1]
        )
    } else if pages.len() == 1 {
        format!("Page {}", pages[0])
    } else {
        format!("Pages {}", page_ranges(pages))
    }
}
