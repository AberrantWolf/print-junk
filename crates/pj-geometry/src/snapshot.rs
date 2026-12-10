//! Immutable PDF source data shared by analysis, preview and production output.
use std::{path::PathBuf, sync::Arc};

use lopdf::Document;
use sha2::{Digest, Sha256};

use crate::{PageGeometry, PathologicalTextMap, Result, analyze_document, pathological_text_maps};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceIdentity {
    File(PathBuf),
    Generated(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceFingerprint(pub [u8; 32]);
impl SourceFingerprint {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

#[derive(Debug)]
struct SourceData {
    identity: SourceIdentity,
    fingerprint: SourceFingerprint,
    bytes: Arc<[u8]>,
    document: Document,
    geometry: Vec<PageGeometry>,
    text_map_findings: Vec<PathologicalTextMap>,
}

#[derive(Debug, Clone)]
pub struct PdfSourceSnapshot(Arc<SourceData>);
impl PdfSourceSnapshot {
    pub fn from_bytes(identity: SourceIdentity, bytes: Arc<[u8]>) -> Result<Self> {
        let document = Document::load_mem(&bytes)?;
        Self::new(identity, bytes, document)
    }
    pub fn from_document(identity: SourceIdentity, mut document: Document) -> Result<Self> {
        let mut bytes = Vec::new();
        document.save_to(&mut bytes)?;
        Self::new(identity, bytes.into(), document)
    }
    fn new(identity: SourceIdentity, bytes: Arc<[u8]>, document: Document) -> Result<Self> {
        let geometry = analyze_document(&document)?;
        let text_map_findings = pathological_text_maps(&document)?;
        Ok(Self(Arc::new(SourceData {
            identity,
            fingerprint: SourceFingerprint::of(&bytes),
            bytes,
            document,
            geometry,
            text_map_findings,
        })))
    }
    pub fn identity(&self) -> &SourceIdentity {
        &self.0.identity
    }
    pub fn fingerprint(&self) -> SourceFingerprint {
        self.0.fingerprint
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0.bytes
    }
    pub fn document(&self) -> &Document {
        &self.0.document
    }
    pub fn geometry(&self) -> &[PageGeometry] {
        &self.0.geometry
    }
    pub fn text_map_findings(&self) -> &[PathologicalTextMap] {
        &self.0.text_map_findings
    }
}
