use crate::config::{BleedRepair, ProductionOptions};
use pdf_units::Insets;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightSeverity {
    Warning,
    Blocking,
}
#[derive(Debug, Clone, PartialEq)]
pub struct PreflightIssue {
    pub severity: PreflightSeverity,
    pub page: Option<usize>,
    pub message: String,
    pub locations: Vec<PreflightLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightLocation {
    pub document: pdf_geometry::SourceIdentity,
    pub document_index: usize,
    pub local_page: usize,
    pub job_page: usize,
}

pub fn group_preflight_issues(issues: &[PreflightIssue]) -> Vec<PreflightIssue> {
    let mut groups: Vec<(PreflightSeverity, String, Vec<usize>, usize)> = Vec::new();
    for issue in issues {
        if let Some((_, _, pages, unscoped_count)) =
            groups.iter_mut().find(|(severity, message, _, _)| {
                *severity == issue.severity && *message == issue.message
            })
        {
            if let Some(page) = issue.page {
                pages.push(page);
            } else {
                *unscoped_count += 1;
            }
        } else {
            groups.push((
                issue.severity,
                issue.message.clone(),
                issue.page.into_iter().collect(),
                usize::from(issue.page.is_none()),
            ));
        }
    }

    groups
        .into_iter()
        .map(|(severity, message, mut pages, unscoped_count)| {
            pages.sort_unstable();
            pages.dedup();
            let scope = if pages.len() > 12 {
                format!(
                    "{} pages ({}–{}): ",
                    pages.len(),
                    pages[0],
                    pages[pages.len() - 1]
                )
            } else if pages.len() > 1 {
                format!("Pages {} ({} pages): ", page_ranges(&pages), pages.len())
            } else if let Some(page) = pages.first() {
                format!("Page {page}: ")
            } else if unscoped_count > 1 {
                format!("{unscoped_count} occurrences: ")
            } else {
                String::new()
            };
            PreflightIssue {
                severity,
                page: None,
                message: format!("{scope}{message}"),
                locations: issues
                    .iter()
                    .filter(|issue| issue.severity == severity && issue.message == message)
                    .flat_map(|issue| issue.locations.clone())
                    .collect(),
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
        if got.points() < need.points() {
            if o.bleed.repair == BleedRepair::None && !o.bleed.accept_insufficient {
                issues.push(block(
                    Some(page),
                    &format!(
                        "{name} bleed is {:.2} mm; {:.2} mm is required",
                        got.mm(),
                        need.mm()
                    ),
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
