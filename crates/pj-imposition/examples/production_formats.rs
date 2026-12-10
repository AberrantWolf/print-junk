use std::path::PathBuf;

use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use pj_imposition::{
    BleedRepair, PageArrangement, ProductionOptions, analyze_imposition, render_imposition,
};
use pj_units::Size;

#[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
fn render_for_inspection(
    document: &Document,
    output_dir: &std::path::Path,
    name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut serialized = document.clone();
    let mut bytes = Vec::new();
    serialized.save_to(&mut bytes)?;
    for page_index in 0..document.get_pages().len() {
        let (image, _) = junk_libs_platen::render_page_bitmap_from_bytes(&bytes, page_index, 1.0)?;
        image.save(output_dir.join(format!("production-{name}-page-{}.png", page_index + 1)))?;
    }
    Ok(())
}

fn source_document(page_count: usize) -> Document {
    let mut document = Document::with_version("1.7");
    let pages_id = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica-Bold"
    });
    let mut pages = Vec::new();
    for page_number in 1..=page_count {
        let shade = 0.15 + (page_number % 8) as f64 * 0.08;
        let content = format!(
            "{shade} 0.35 0.75 rg 0 0 419.53 595.28 re f \
             1 1 1 rg 28.35 28.35 362.83 538.58 re f \
             0 0 0 RG 1 w 28.35 28.35 362.83 538.58 re S \
             0 0 0 rg BT /F1 36 Tf 190 290 Td ({page_number}) Tj ET \
             190 340 m 230 340 l 210 365 l h f"
        );
        let stream = document.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let page = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
            "CropBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
            "TrimBox" => vec![8.5.into(), 8.5.into(), 411.03.into(), 586.78.into()],
            "BleedBox" => vec![0.into(), 0.into(), 419.53.into(), 595.28.into()],
            "Resources" => dictionary! {"Font"=>dictionary! {"F1"=>font}},
            "Contents" => stream,
        });
        pages.push(Object::Reference(page));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(
            dictionary! {"Type"=>"Pages","Kids"=>pages.clone(),"Count"=>i64::try_from(pages.len()).unwrap_or(i64::MAX)},
        ),
    );
    let catalog = document.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages_id});
    document.trailer.set("Root", catalog);
    document
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output_dir = std::env::args_os()
        .nth(1)
        .map_or_else(std::env::temp_dir, PathBuf::from);
    std::fs::create_dir_all(&output_dir)?;
    for (name, arrangement, count) in [
        ("folio", PageArrangement::Folio, 4),
        ("quarto", PageArrangement::Quarto, 8),
        ("octavo", PageArrangement::Octavo, 16),
    ] {
        let source = pj_imposition::PdfSourceSnapshot::from_document(
            pj_imposition::SourceIdentity::Generated(name.into()),
            source_document(count),
        )?;
        let mut options = ProductionOptions {
            arrangement,
            press_sheet: Size::from_mm(700.0, 1_000.0),
            ..ProductionOptions::default()
        };
        options.marks.trim = true;
        options.marks.fold = true;
        options.bleed.repair = BleedRepair::VectorMirror;
        let plan = analyze_imposition(std::slice::from_ref(&source), &options)?;
        let mut output =
            render_imposition(&plan, &pj_imposition::RenderControl::never_cancelled())?;
        let path = output_dir.join(format!("production-{name}.pdf"));
        output.documents[0].document.save(&path)?;
        #[cfg(all(feature = "raster-bleed", not(target_arch = "wasm32")))]
        render_for_inspection(&output.documents[0].document, &output_dir, name)?;
        println!("{}", path.display());
    }
    Ok(())
}
