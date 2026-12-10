//! Regressions for the production-correctness audit. Test page identities, not
//! merely the existence of output objects.
use lopdf::{Document, Object, dictionary};
use pj_imposition::{
    FinishSizeBasis, PressMargins, PressSheetOrientationMode, ProductionOptions, SignatureOptions,
    analyze_imposition,
};
use pj_units::{Insets, Length, Size};

fn source(pages: usize) -> pj_imposition::PdfSourceSnapshot {
    let mut doc = Document::with_version("1.7");
    let root = doc.new_object_id();
    let kids: Vec<_> = (0..pages)
        .map(|_| {
            Object::Reference(doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => root,
                "MediaBox" => vec![0.into(), 0.into(), 100.into(), 150.into()],
                "TrimBox" => vec![0.into(), 0.into(), 100.into(), 150.into()],
            }))
        })
        .collect();
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => i64::try_from(pages).unwrap_or(i64::MAX),
        }),
    );
    let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => root});
    doc.trailer.set("Root", catalog);
    pj_imposition::PdfSourceSnapshot::from_document(
        pj_imposition::SourceIdentity::Generated("regression".into()),
        doc,
    )
    .unwrap()
}

fn options() -> ProductionOptions {
    let mut options = ProductionOptions {
        binding: pj_imposition::BindingType::SewnCase,
        press_sheet: size(600.0, 600.0),
        press_sheet_orientation: PressSheetOrientationMode::Manual,
        signatures: SignatureOptions {
            maximum_sheets: 4,
            ..SignatureOptions::default()
        },
        ..ProductionOptions::default()
    };
    options.bleed = pj_imposition::BleedOptions::zero();
    options
}

fn size(width: f64, height: f64) -> Size {
    Size::new(Length::from_points(width), Length::from_points(height))
}

#[test]
fn partial_signatures_never_drop_source_pages() {
    for arrangement in [
        pj_imposition::PageArrangement::Folio,
        pj_imposition::PageArrangement::Quarto,
        pj_imposition::PageArrangement::Octavo,
    ] {
        for policy in [
            pj_imposition::SignaturePolicy::PadToSize,
            pj_imposition::SignaturePolicy::ShortFinal,
            pj_imposition::SignaturePolicy::Balanced,
        ] {
            for count in [1, 7, 8, 9, 15, 17, 100] {
                let mut options = options();
                options.arrangement = arrangement;
                options.signatures.policy = policy;
                let plan = analyze_imposition(&[source(count)], &options).unwrap();
                let mut assigned: Vec<_> = plan
                    .printer_pages
                    .iter()
                    .flat_map(|page| &page.placements)
                    .filter_map(|placement| placement.source_page)
                    .collect();
                assigned.sort_unstable();
                assert_eq!(
                    assigned,
                    (0..count).collect::<Vec<_>>(),
                    "source count {count}"
                );
                assert_eq!(
                    plan.statistics.blank_pages + count,
                    plan.physical_sheets.len() * arrangement.pages_per_sheet()
                );
            }
        }
    }
}

#[test]
fn manual_creep_reaches_the_same_total_in_different_signature_sizes() {
    let mut options = options();
    options.signatures.last_signatures = Some(2);
    options.creep = pj_imposition::CreepOptions::ManualTotal {
        total: Length::from_points(2.0),
        direction: pj_imposition::CreepDirection::In,
    };
    let plan = analyze_imposition(&[source(100)], &options).unwrap();
    assert_eq!(
        plan.signatures
            .iter()
            .map(pj_imposition::PlannedSignature::sheet_count)
            .collect::<Vec<_>>(),
        vec![4, 4, 4, 4, 4, 3, 2]
    );
    for signature in &plan.signatures {
        assert_eq!(signature.total_creep, Length::from_points(2.0));
        assert_eq!(
            signature.spread_creep(signature.physical_sheets.end - 1),
            Length::from_points(2.0)
        );
        assert_eq!(
            signature.spread_creep(signature.physical_sheets.start),
            Length::ZERO
        );
    }
}

#[test]
fn every_passing_mark_and_artwork_envelope_fits_printable_area() {
    for flip in [
        pj_imposition::FlipAxis::LongEdge,
        pj_imposition::FlipAxis::ShortEdge,
    ] {
        for width in [220.0, 260.0, 500.0] {
            let mut options = options();
            options.press_sheet = size(width, 250.0);
            options.duplex_flip = flip;
            options.marks = pj_imposition::ProductionMarks {
                trim: true,
                bleed: true,
                fold: true,
                registration: true,
                sewing: true,
                collation: true,
                ..pj_imposition::ProductionMarks::default()
            };
            let margins = Insets::from_mm(2.0, 4.0, 7.0, 1.0);
            options.press_margins = PressMargins::Manual(margins);
            let plan = analyze_imposition(&[source(100)], &options).unwrap();
            if plan.has_blocking_errors() {
                continue;
            }
            for page in &plan.printer_pages {
                for rect in page
                    .placements
                    .iter()
                    .map(|p| p.clip_rect)
                    .chain(page.marks.iter().map(|m| m.bounds(options.marks.weight)))
                    .chain(page.filled_marks.iter().copied())
                {
                    assert!(rect.min.x >= margins.left && rect.min.y >= margins.bottom);
                    assert!(rect.max.x <= options.press_sheet.width - margins.right);
                    assert!(rect.max.y <= options.press_sheet.height - margins.top);
                }
            }
        }
    }
}

#[test]
fn passing_plan_never_has_negative_printable_clearance() {
    let mut options = options();
    options.press_sheet = size(220.0, 170.0);
    options.press_margins = PressMargins::Manual(Insets {
        left: Length::from_points(20.0),
        ..Insets::uniform(Length::ZERO)
    });
    let plan = analyze_imposition(&[source(8)], &options).unwrap();
    assert!(
        plan.has_blocking_errors()
            || [
                plan.media_clearance.top,
                plan.media_clearance.bottom,
                plan.media_clearance.left,
                plan.media_clearance.right
            ]
            .iter()
            .all(|value| *value >= Length::ZERO)
    );
}

#[test]
fn missing_finished_content_cannot_be_waived_as_bleed() {
    let mut options = options();
    options.finish_size = FinishSizeBasis::Custom(size(200.0, 300.0));
    options.bleed.accept_insufficient = true;
    options.bleed.repair = pj_imposition::BleedRepair::VectorMirror;
    let plan = analyze_imposition(&[source(4)], &options).unwrap();
    assert!(
        plan.has_blocking_errors(),
        "bleed repair cannot fill missing trim content"
    );
}

#[tokio::test]
async fn replacing_a_source_at_the_same_path_invalidates_the_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.pdf");
    std::fs::write(&path, source(4).bytes()).unwrap();
    let original = pj_imposition::refresh_sources(std::slice::from_ref(&path), &[])
        .await
        .unwrap();
    let plan = analyze_imposition(&original, &options()).unwrap();
    std::fs::write(&path, source(8).bytes()).unwrap();
    let changed = pj_imposition::refresh_sources(&[path], &original)
        .await
        .unwrap();
    assert_ne!(original[0].fingerprint(), changed[0].fingerprint());
    assert_eq!(plan.snapshots[0].geometry().len(), 4);
    assert_eq!(changed[0].geometry().len(), 8);
    assert_eq!(
        pj_imposition::render_imposition(&plan, &pj_imposition::RenderControl::never_cancelled())
            .unwrap()
            .documents[0]
            .document
            .get_pages()
            .len(),
        2
    );
}
