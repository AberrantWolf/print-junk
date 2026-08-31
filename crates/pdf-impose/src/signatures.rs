//! Sheet allocation is resolved once, before page ordering or creep.
use std::ops::Range;

use pdf_units::Length;

use crate::{CreepOptions, ImposeError, Result};

const MAX_PLANNED_PAGES: usize = 1_000_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SignaturePolicy {
    PadToSize,
    ShortFinal,
    #[default]
    Balanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SignatureOptions {
    pub policy: SignaturePolicy,
    pub maximum_sheets: usize,
    pub minimum_sheets: Option<usize>,
    pub last_signatures: Option<usize>,
}

impl Default for SignatureOptions {
    fn default() -> Self {
        Self {
            policy: SignaturePolicy::Balanced,
            maximum_sheets: 1,
            minimum_sheets: None,
            last_signatures: None,
        }
    }
}

impl SignatureOptions {
    pub fn validate(self) -> Result<()> {
        if self.maximum_sheets == 0
            || self.minimum_sheets == Some(0)
            || self.last_signatures == Some(0)
            || self
                .minimum_sheets
                .is_some_and(|min| min > self.maximum_sheets)
        {
            return Err(ImposeError::Config(
                "signature sizes and tail count must be positive; minimum cannot exceed maximum"
                    .into(),
            ));
        }
        if self.policy != SignaturePolicy::Balanced
            && (self.minimum_sheets.is_some() || self.last_signatures.is_some())
        {
            return Err(ImposeError::Config(
                "signature overrides require the balanced policy".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedSignature {
    pub index: usize,
    /// Zero-based, half-open source range. Padding is always after all content.
    pub source_pages: Range<usize>,
    pub physical_sheets: Range<usize>,
    pub padding_pages: usize,
    /// Outermost sheet has depth zero; innermost has this depth.
    pub maximum_nesting_depth: usize,
    /// Total spread creep; each page receives half at maximum nesting depth.
    pub total_creep: Length,
}

impl PlannedSignature {
    pub fn sheet_count(&self) -> usize {
        self.physical_sheets.len()
    }

    pub fn spread_creep(&self, physical_sheet: usize) -> Length {
        if self.maximum_nesting_depth == 0 {
            return Length::ZERO;
        }
        self.total_creep
            * ((physical_sheet - self.physical_sheets.start) as f64
                / self.maximum_nesting_depth as f64)
    }
}

pub fn signature_total_creep(creep: CreepOptions, sheets: usize) -> Length {
    if sheets <= 1 {
        return Length::ZERO;
    }
    match creep {
        CreepOptions::None => Length::ZERO,
        CreepOptions::ManualTotal { total, .. } => total,
        CreepOptions::CaliperEstimate { caliper, .. } => {
            caliper * (std::f64::consts::PI / 2.0) * (sheets - 1) as f64
        }
    }
}

pub fn allocate_signatures(
    page_count: usize,
    pages_per_sheet: usize,
    options: SignatureOptions,
    creep: CreepOptions,
) -> Result<Vec<PlannedSignature>> {
    options.validate()?;
    if pages_per_sheet == 0 {
        return Err(ImposeError::Config(
            "pages per sheet must be positive".into(),
        ));
    }
    let required = page_count.div_ceil(pages_per_sheet);
    let count = required.div_ceil(options.maximum_sheets);
    if count == 0 {
        return Ok(Vec::new());
    }
    let maximum = options.maximum_sheets;
    // A malformed configuration must not allocate an effectively unbounded
    // schedule or pad a tiny book to billions of pages. This exceeds practical
    // production runs by orders of magnitude and bounds downstream placements.
    if page_count > MAX_PLANNED_PAGES || count > MAX_PLANNED_PAGES {
        return Err(ImposeError::Config(
            "job exceeds the one-million-page planning limit".into(),
        ));
    }
    let mut sizes = vec![maximum; count];
    match options.policy {
        SignaturePolicy::PadToSize => {}
        SignaturePolicy::ShortFinal => sizes[count - 1] = required - (count - 1) * maximum,
        SignaturePolicy::Balanced => {
            let region = options.last_signatures.unwrap_or(count).min(count);
            let prefix = count - region;
            let needed = required - prefix * maximum;
            let min_total = region
                .checked_mul(options.minimum_sheets.unwrap_or(1))
                .ok_or_else(|| ImposeError::Config("signature capacity overflow".into()))?;
            let total = needed.max(min_total);
            for (index, sheets) in sizes[prefix..].iter_mut().enumerate() {
                *sheets = total / region + usize::from(index < total % region);
            }
        }
    }
    let planned_pages = sizes.iter().try_fold(0_usize, |total, sheets| {
        total.checked_add(sheets.checked_mul(pages_per_sheet)?)
    });
    if planned_pages.is_none_or(|pages| pages > MAX_PLANNED_PAGES) {
        return Err(ImposeError::Config(
            "signature padding exceeds the one-million-page planning limit".into(),
        ));
    }
    let mut source_start = 0;
    let mut sheet_start = 0;
    sizes
        .into_iter()
        .enumerate()
        .map(|(index, sheets)| {
            let capacity = sheets
                .checked_mul(pages_per_sheet)
                .ok_or_else(|| ImposeError::Config("signature capacity overflow".into()))?;
            let used = capacity.min(page_count - source_start);
            let sheet_end = sheet_start + sheets;
            let signature = PlannedSignature {
                index,
                source_pages: source_start..source_start + used,
                physical_sheets: sheet_start..sheet_end,
                padding_pages: capacity - used,
                maximum_nesting_depth: sheets - 1,
                total_creep: signature_total_creep(creep, sheets),
            };
            source_start += used;
            sheet_start = sheet_end;
            Ok(signature)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enormous_counts_fail_without_attempting_enormous_allocations() {
        assert!(
            allocate_signatures(
                usize::MAX,
                4,
                SignatureOptions::default(),
                CreepOptions::None
            )
            .is_err()
        );
        let padded = SignatureOptions {
            policy: SignaturePolicy::PadToSize,
            maximum_sheets: usize::MAX,
            ..SignatureOptions::default()
        };
        assert!(allocate_signatures(1, 4, padded, CreepOptions::None).is_err());
    }

    #[test]
    fn agreed_hundred_page_schedules() {
        for (policy, tail, min, expected, blanks) in [
            (
                SignaturePolicy::PadToSize,
                None,
                None,
                vec![4, 4, 4, 4, 4, 4, 4],
                12,
            ),
            (
                SignaturePolicy::ShortFinal,
                None,
                None,
                vec![4, 4, 4, 4, 4, 4, 1],
                0,
            ),
            (
                SignaturePolicy::Balanced,
                None,
                None,
                vec![4, 4, 4, 4, 3, 3, 3],
                0,
            ),
            (
                SignaturePolicy::Balanced,
                Some(2),
                None,
                vec![4, 4, 4, 4, 4, 3, 2],
                0,
            ),
            (
                SignaturePolicy::Balanced,
                Some(2),
                Some(3),
                vec![4, 4, 4, 4, 4, 3, 3],
                4,
            ),
        ] {
            let planned = allocate_signatures(
                100,
                4,
                SignatureOptions {
                    policy,
                    maximum_sheets: 4,
                    minimum_sheets: min,
                    last_signatures: tail,
                },
                CreepOptions::None,
            )
            .unwrap();
            assert_eq!(
                planned
                    .iter()
                    .map(PlannedSignature::sheet_count)
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                planned.iter().map(|s| s.padding_pages).sum::<usize>(),
                blanks
            );
            assert_eq!(
                planned
                    .iter()
                    .flat_map(|s| s.source_pages.clone())
                    .collect::<Vec<_>>(),
                (0..100).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn exhaustive_capacity_and_order() {
        for capacity in [4, 8, 16] {
            for pages in 1..=257 {
                for maximum in 1..=8 {
                    let options = SignatureOptions {
                        maximum_sheets: maximum,
                        ..SignatureOptions::default()
                    };
                    let plan =
                        allocate_signatures(pages, capacity, options, CreepOptions::None).unwrap();
                    assert_eq!(
                        plan.iter()
                            .map(PlannedSignature::sheet_count)
                            .sum::<usize>(),
                        pages.div_ceil(capacity)
                    );
                    assert!(plan.iter().all(|s| s.sheet_count() <= maximum));
                    assert!(
                        plan.windows(2)
                            .all(|pair| pair[0].sheet_count() >= pair[1].sheet_count()
                                && pair[0].sheet_count() - pair[1].sheet_count() <= 1)
                    );
                    assert_eq!(
                        plan.iter()
                            .flat_map(|s| s.source_pages.clone())
                            .collect::<Vec<_>>(),
                        (0..pages).collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}
