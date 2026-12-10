use std::path::Path;

use lopdf::Document;

use crate::{PdfSourceSnapshot, Result, SourceIdentity};

pub fn load_pdf_bytes(label: impl Into<String>, bytes: Vec<u8>) -> Result<PdfSourceSnapshot> {
    Ok(PdfSourceSnapshot::from_bytes(
        SourceIdentity::Generated(label.into()),
        bytes.into(),
    )?)
}

pub async fn load_pdf(path: impl AsRef<Path>) -> Result<PdfSourceSnapshot> {
    let path = path.as_ref().to_owned();
    let bytes = crate::async_fs::read(&path).await?;
    Ok(tokio::task::spawn_blocking(move || {
        PdfSourceSnapshot::from_bytes(SourceIdentity::File(path), bytes.into())
    })
    .await??)
}

pub async fn load_multiple_pdfs(paths: &[impl AsRef<Path>]) -> Result<Vec<PdfSourceSnapshot>> {
    refresh_sources(paths, &[]).await
}

/// Re-read bytes even when a path is unchanged; reuse parsed data only after
/// content identity has been verified. Bound expensive parsing to one job.
pub async fn refresh_sources(
    paths: &[impl AsRef<Path>],
    previous: &[PdfSourceSnapshot],
) -> Result<Vec<PdfSourceSnapshot>> {
    let mut snapshots = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.as_ref().to_owned();
        let bytes = crate::async_fs::read(&path).await?;
        let candidates = previous.to_vec();
        snapshots.push(
            tokio::task::spawn_blocking(move || {
                let fingerprint = crate::SourceFingerprint::of(&bytes);
                let identity = SourceIdentity::File(path);
                if let Some(snapshot) = candidates
                    .iter()
                    .find(|s| s.identity() == &identity && s.fingerprint() == fingerprint)
                {
                    Ok(snapshot.clone())
                } else {
                    PdfSourceSnapshot::from_bytes(identity, bytes.into())
                }
            })
            .await??,
        );
    }
    Ok(snapshots)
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
