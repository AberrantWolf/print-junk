//! Presentation approvals are content-addressed. They cannot authorize missing
//! content, invalid geometry, or a malformed PDF; those remain ordinary errors.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationFallback {
    pub construct: String,
    pub fallback: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackFinding {
    pub id: String,
    pub source_fingerprint: String,
    pub settings_fingerprint: String,
    pub renderer: String,
    pub presentation: PresentationFallback,
}

impl FallbackFinding {
    pub fn bind(
        source_fingerprint: &str,
        settings: &[u8],
        renderer: &str,
        presentation: PresentationFallback,
    ) -> Self {
        let settings_fingerprint = format!("{:x}", Sha256::digest(settings));
        let encoded = serde_json::to_vec(&(
            source_fingerprint,
            &settings_fingerprint,
            renderer,
            &presentation,
        ))
        .expect("approval context is serializable");
        Self {
            id: format!("publisher-{:x}", Sha256::digest(encoded)),
            source_fingerprint: source_fingerprint.into(),
            settings_fingerprint,
            renderer: renderer.into(),
            presentation,
        }
    }
}

/// The complete finding ID commits to the source, construct, fallback, layout
/// and renderer. A stale record may remain in a project, but cannot approve a
/// changed finding. There is deliberately no blanket approval switch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputAuthorization {
    pub production: bool,
    pub accepted_findings: Vec<String>,
}

impl OutputAuthorization {
    pub fn accepts(&self, finding: &FallbackFinding) -> bool {
        self.accepted_findings.contains(&finding.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn any_context_change_invalidates_approval() {
        let fallback = PresentationFallback {
            construct: "chapter/dropcap-1".into(),
            fallback: "indented paragraph".into(),
            message: "float unavailable".into(),
        };
        let finding =
            FallbackFinding::bind("source-a", b"layout-a", "renderer-a", fallback.clone());
        let authorization = OutputAuthorization {
            production: true,
            accepted_findings: vec![finding.id.clone()],
        };
        assert!(authorization.accepts(&finding));
        for candidate in [
            FallbackFinding::bind("source-b", b"layout-a", "renderer-a", fallback.clone()),
            FallbackFinding::bind("source-a", b"layout-b", "renderer-a", fallback.clone()),
            FallbackFinding::bind("source-a", b"layout-a", "renderer-b", fallback.clone()),
            FallbackFinding::bind(
                "source-a",
                b"layout-a",
                "renderer-a",
                PresentationFallback {
                    fallback: "different fallback".into(),
                    ..fallback
                },
            ),
        ] {
            assert!(!authorization.accepts(&candidate));
        }
    }
}
