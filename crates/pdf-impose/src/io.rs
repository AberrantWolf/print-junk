use std::path::Path;

use lopdf::Document;

use crate::Result;

pub async fn load_pdf(path: impl AsRef<Path>) -> Result<Document> {
    let bytes = crate::async_fs::read(path).await?;
    Ok(tokio::task::spawn_blocking(move || Document::load_mem(&bytes)).await??)
}

pub async fn load_multiple_pdfs(paths: &[impl AsRef<Path>]) -> Result<Vec<Document>> {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, path) in paths.iter().enumerate() {
        let path = path.as_ref().to_owned();
        tasks.spawn(async move {
            let bytes = crate::async_fs::read(path).await?;
            let document =
                tokio::task::spawn_blocking(move || Document::load_mem(&bytes)).await??;
            Ok::<_, crate::ImposeError>((index, document))
        });
    }
    let mut documents = Vec::with_capacity(paths.len());
    while let Some(result) = tasks.join_next().await {
        documents.push(result??);
    }
    documents.sort_by_key(|(index, _)| *index);
    Ok(documents
        .into_iter()
        .map(|(_, document)| document)
        .collect())
}

pub async fn save_pdf(mut document: Document, path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref().to_owned();
    let bytes = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        document.save_to(&mut bytes)?;
        Ok::<_, crate::ImposeError>(bytes)
    })
    .await??;
    crate::async_fs::write(path, bytes).await?;
    Ok(())
}
