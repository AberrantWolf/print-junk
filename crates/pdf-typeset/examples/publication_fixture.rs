//! Generate deterministic output for independent text/visual regression QA.
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use pdf_typeset::{TypesetConfig, TypesetRequest, typeset_publication, typeset_publication_focus};
use pj_document::{
    GeneratedContent, InsertionPoint, PublicationEdit, PublicationEditPlan, StructureId, StyleMode,
    TitlePageOptions,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("supply an output directory")?,
    );
    std::fs::create_dir_all(&directory)?;
    let (publication, _) = pj_html::import_html(
        include_str!("../../../tools/renderer-evaluation/publication.html"),
        "book.xhtml",
        pj_html::HtmlProfile::Generic,
        &pj_document::NoAssets,
    );
    let mut edits = PublicationEditPlan::default();
    edits.push(PublicationEdit::SetIncluded {
        target: StructureId::section("document", "remove"),
        included: false,
    });
    edits.push(PublicationEdit::SetTitle {
        target: StructureId::section("document", "last"),
        title: "RENAMEDLAST".into(),
    });
    edits.push(PublicationEdit::SetLevel {
        target: StructureId::section("document", "last"),
        level: 2,
    });
    edits.push(PublicationEdit::Insert {
        id: StructureId::generated("title"),
        point: InsertionPoint::Beginning,
        content: GeneratedContent::TitlePage(TitlePageOptions {
            title: Some("GENERATEDTITLE".into()),
            subtitle: Some("GENERATEDSUBTITLE".into()),
            creators: vec!["AUTHORNAME".into()],
        }),
    });
    for (name, style_mode) in [
        ("retypeset", StyleMode::Retypeset),
        ("publisher", StyleMode::Publisher),
    ] {
        let request = TypesetRequest {
            authorization: pj_document::OutputAuthorization::default(),
            revision: 1,
            publication: Arc::new(publication.clone()),
            edits: Arc::new(edits.clone()),
            style_mode,
            config: TypesetConfig::default(),
            overrides: HashMap::new(),
            experimental_fixed_layout: false,
        };
        let full = typeset_publication(&request)?;
        std::fs::write(directory.join(format!("{name}.pdf")), full.pdf)?;
        let focus =
            typeset_publication_focus(&request, &StructureId::section("document", "last"), 0)?;
        std::fs::write(directory.join(format!("{name}-focus.pdf")), focus.pdf)?;
    }
    Ok(())
}
