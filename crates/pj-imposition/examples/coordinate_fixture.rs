//! Independent-renderer QA for raw origins, inherited rotation and `UserUnit`.
//! Run with an output directory, then inspect with Poppler, not the imposition math.
use lopdf::{Document, Object, Stream, dictionary};
use pj_imposition::{
    PdfSourceSnapshot, ProductionOptions, SourceIdentity, analyze_imposition, render_imposition,
};
use pj_units::{Insets, Length, Size};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("expected output directory")?,
    );
    std::fs::create_dir_all(&directory)?;
    for unit in [1, 2] {
        for rotation in [0, 90, 180, 270] {
            let mut doc = Document::with_version("1.7");
            let root = doc.new_object_id();
            let stream = doc.add_object(Stream::new(dictionary!{}, b"1 0 0 rg 100 200 15 15 re f 0 1 0 rg 185 200 15 15 re f 0 0 1 rg 100 335 15 15 re f 1 1 0 rg 185 335 15 15 re f".to_vec()));
            let page = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => root, "Contents"=>stream,
                "UserUnit"=>unit, "TrimBox"=>vec![100.into(),200.into(),200.into(),350.into()],
            });
            doc.objects.insert(root,Object::Dictionary(dictionary! {
                "Type"=>"Pages", "Count"=>1, "Kids"=>vec![page.into()],
                "MediaBox"=>vec![100.into(),200.into(),200.into(),350.into()], "Rotate"=>rotation,
            }));
            let catalog = doc.add_object(dictionary! {"Type"=>"Catalog", "Pages"=>root});
            doc.trailer.set("Root", catalog);
            let name = format!("rotate-{rotation}-unit-{unit}");
            doc.save(directory.join(format!("{name}-source.pdf")))?;
            let source =
                PdfSourceSnapshot::from_document(SourceIdentity::Generated(name.clone()), doc)?;
            let mut options = ProductionOptions {
                binding: pj_imposition::BindingType::LoosePerfect,
                output: pj_imposition::OutputPlan::Simplex,
                press_sheet: Size::new(Length::from_points(800.0), Length::from_points(800.0)),
                press_sheet_orientation: pj_imposition::PressSheetOrientationMode::Manual,
                ..ProductionOptions::default()
            };
            options.bleed.required = Insets::uniform(Length::ZERO);
            let plan = analyze_imposition(&[source], &options)?;
            let trim = plan.printer_pages[0].placements[0].trim_rect;
            render_imposition(&plan, &pj_imposition::RenderControl::never_cancelled())?
                .save(&directory.join(format!("{name}-imposed.pdf")))?;
            println!(
                "{name} {} {} {} {}",
                trim.min.x.points(),
                trim.min.y.points(),
                trim.max.x.points(),
                trim.max.y.points()
            );
        }
    }
    Ok(())
}
