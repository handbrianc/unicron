//! Deterministic bestpractices role bundles published by the sidecar as
//! `bundles.json`. The manifest is selection metadata only: it names exact
//! piece ids in a universal base and per-role overlays, never prose guardrail
//! text.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::library::{SidecarLibrary, SidecarPiece};

/// Supported sidecar bundle manifest schema version.
pub const BUNDLE_SCHEMA: u32 = 1;

pub const UNIVERSAL_MAX_PIECES: usize = 20;
pub const UNIVERSAL_MAX_CHARS: usize = 8_000;
pub const ROLE_MAX_PIECES: usize = 25;
pub const ROLE_MAX_CHARS: usize = 10_000;
pub const COMBINED_MAX_PIECES: usize = 40;
pub const COMBINED_MAX_CHARS: usize = 18_000;

const BUNDLE_FINGERPRINT_TAG: &str = "unicron-sidecar-bundles-v1";

/// The sidecar's `bundles.json` manifest: universal piece ids plus per-role
/// overlay piece ids in manifest order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BundleManifest {
    pub schema: u32,
    pub universal: Vec<String>,
    pub roles: BTreeMap<String, Vec<String>>,
}

/// One resolved piece in a bundle, carrying the verbatim text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundlePiece {
    pub id: String,
    pub document_id: String,
    pub document: String,
    pub chars: usize,
    pub text: String,
}

impl BundlePiece {
    fn from_piece(piece: &SidecarPiece) -> Self {
        Self {
            id: piece.id.clone(),
            document_id: piece.document_id.clone(),
            document: piece.document.clone(),
            chars: piece.char_count(),
            text: piece.text.clone(),
        }
    }
}

/// A role's resolved overlay and omitted (duplicate/subsumed/base-owned)
/// pieces in manifest order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedRoleBundle {
    pub pieces: Vec<BundlePiece>,
    pub omitted: Vec<BundlePiece>,
}

/// Validated, resolved, cap-enforced bundles and their deterministic
/// fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBundles {
    pub universal: Vec<BundlePiece>,
    pub roles: BTreeMap<String, ResolvedRoleBundle>,
    pub fingerprint: String,
}

impl ResolvedBundles {
    pub fn role(&self, role: &str) -> Option<&ResolvedRoleBundle> {
        self.roles.get(role)
    }

    pub fn universal_chars(&self) -> usize {
        self.universal.iter().map(|piece| piece.chars).sum()
    }

    pub fn role_chars(&self, role: &str) -> usize {
        self.roles
            .get(role)
            .map(|bundle| bundle.pieces.iter().map(|piece| piece.chars).sum())
            .unwrap_or(0)
    }
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

impl BundleManifest {
    /// Parses and validates strict JSON manifest bytes. The library check is
    /// separate in [`Self::resolve`] because ids resolve against the indexed
    /// library.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(raw)
            .map_err(|error| format!("bestpractices bundle manifest is malformed JSON: {error}"))?;
        let Some(object) = value.as_object() else {
            return Err("bestpractices bundle manifest must be a JSON object".to_string());
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "schema" | "universal" | "roles") {
                return Err(format!(
                    "bestpractices bundle manifest has unsupported field `{key}`"
                ));
            }
        }
        let schema = object
            .get("schema")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "bestpractices bundle manifest requires integer `schema`".to_string())?;
        let schema = u32::try_from(schema)
            .map_err(|_| "bestpractices bundle manifest schema is out of range".to_string())?;
        if schema != BUNDLE_SCHEMA {
            return Err(format!(
                "unsupported bestpractices bundle manifest schema {schema}; expected {BUNDLE_SCHEMA}"
            ));
        }
        let universal = parse_id_array(
            object.get("universal"),
            "universal",
            "bestpractices bundle manifest requires a `universal` array of piece ids",
        )?;
        let roles_value = object
            .get("roles")
            .ok_or_else(|| "bestpractices bundle manifest requires a `roles` object".to_string())?;
        let roles_object = roles_value
            .as_object()
            .ok_or_else(|| "bestpractices bundle manifest `roles` must be an object".to_string())?;
        let mut roles = BTreeMap::new();
        for (role, ids) in roles_object {
            validate_role_key(role)?;
            let ids = parse_id_array(
                Some(ids),
                &format!("roles.{role}"),
                &format!("roles.{role} must be an array of piece ids"),
            )?;
            roles.insert(role.clone(), ids);
        }
        Ok(Self {
            schema,
            universal,
            roles,
        })
    }

    /// Reads `bundles.json` from the sidecar repository root.
    pub fn load(root: &Path) -> Result<(Self, Vec<u8>), String> {
        let path = root.join("bundles.json");
        let raw = std::fs::read(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "bestpractices bundle manifest `{}` is missing",
                    path.display()
                )
            } else {
                format!(
                    "reading bestpractices bundle manifest `{}`: {error}",
                    path.display()
                )
            }
        })?;
        let text = std::str::from_utf8(&raw).map_err(|error| {
            format!(
                "bestpractices bundle manifest `{}` is not valid UTF-8: {error}",
                path.display()
            )
        })?;
        Ok((Self::parse(text)?, raw.to_vec()))
    }

    fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = format!(
            "schema={}\nuniversal={}\n",
            self.schema,
            self.universal.join(",")
        );
        for (role, ids) in &self.roles {
            out.push_str(&format!("role:{role}={}\n", ids.join(",")));
        }
        out.into_bytes()
    }

    /// Validates every id against the library, deduplicates preserving first
    /// occurrence, applies ancestor subsumption, enforces caps, and computes
    /// the manifest-aware deterministic fingerprint.
    pub fn resolve(&self, library: &SidecarLibrary) -> Result<ResolvedBundles, String> {
        let bytes = self.canonical_bytes();
        self.resolve_with_bytes(library, &bytes)
    }

    pub fn resolve_with_bytes(
        &self,
        library: &SidecarLibrary,
        manifest_bytes: &[u8],
    ) -> Result<ResolvedBundles, String> {
        if self.schema != BUNDLE_SCHEMA {
            return Err(format!(
                "unsupported bestpractices bundle manifest schema {}; expected {BUNDLE_SCHEMA}",
                self.schema
            ));
        }
        let universal_pieces = resolve_strict(library, &self.universal, "universal")?;
        let universal_chars: usize = universal_pieces
            .iter()
            .map(|piece| piece.char_count())
            .sum();
        if universal_pieces.len() > UNIVERSAL_MAX_PIECES {
            return Err(format!(
                "bestpractices universal bundle has {} pieces; maximum is {UNIVERSAL_MAX_PIECES}",
                universal_pieces.len()
            ));
        }
        if universal_chars > UNIVERSAL_MAX_CHARS {
            return Err(format!(
                "bestpractices universal bundle has {universal_chars} characters; maximum is {UNIVERSAL_MAX_CHARS}"
            ));
        }

        let mut roles = BTreeMap::new();
        for (role, ids) in &self.roles {
            let raw_validated = validate_strict_ids(library, ids, &format!("roles.{role}"))?;
            let resolved = library.resolve(&dedupe_preserve_order(ids));
            let universal_refs: Vec<&SidecarPiece> = universal_pieces.clone();
            let mut kept = Vec::new();
            let mut omitted = Vec::new();
            let mut omitted_seen = HashSet::new();
            for piece in resolved {
                let covered_by_base = universal_refs.iter().any(|base| {
                    base.id == piece.id
                        || (base.document == piece.document
                            && base.line_start <= piece.line_start
                            && base.line_end >= piece.line_end)
                });
                if covered_by_base {
                    if omitted_seen.insert(piece.id.clone()) {
                        omitted.push(BundlePiece::from_piece(piece));
                    }
                } else {
                    let covers_base = universal_refs.iter().any(|base| {
                        piece.document == base.document
                            && piece.line_start <= base.line_start
                            && piece.line_end >= base.line_end
                    });
                    if covers_base {
                        return Err(format!(
                            "bestpractices role bundle `{role}` piece `{}` contains universal piece `{}`; resolve the overlapping manifest selection or remove one side",
                            piece.id,
                            universal_refs
                                .iter()
                                .find(|base| {
                                    piece.document == base.document
                                        && piece.line_start <= base.line_start
                                        && piece.line_end >= base.line_end
                                })
                                .map(|base| base.id.as_str())
                                .unwrap_or("unknown")
                        ));
                    }
                    kept.push(BundlePiece::from_piece(piece));
                }
            }
            // Inputs dropped by ancestor subsumption within the role bundle
            // are omitted too, so audit records account for every listed id.
            for piece in &raw_validated {
                if !kept.iter().any(|kept| kept.id == piece.id)
                    && omitted_seen.insert(piece.id.clone())
                {
                    omitted.push(BundlePiece::from_piece(piece));
                }
            }
            let role_chars: usize = kept.iter().map(|piece| piece.chars).sum();
            if kept.len() > ROLE_MAX_PIECES {
                return Err(format!(
                    "bestpractices role bundle `{role}` has {} pieces; maximum is {ROLE_MAX_PIECES}",
                    kept.len()
                ));
            }
            if role_chars > ROLE_MAX_CHARS {
                return Err(format!(
                    "bestpractices role bundle `{role}` has {role_chars} characters; maximum is {ROLE_MAX_CHARS}"
                ));
            }
            let combined_pieces = universal_pieces.len() + kept.len();
            if combined_pieces > COMBINED_MAX_PIECES {
                return Err(format!(
                    "bestpractices bundle for `{role}` has {combined_pieces} combined pieces; maximum is {COMBINED_MAX_PIECES}"
                ));
            }
            let combined_chars = universal_chars + role_chars;
            if combined_chars > COMBINED_MAX_CHARS {
                return Err(format!(
                    "bestpractices bundle for `{role}` has {combined_chars} combined characters; maximum is {COMBINED_MAX_CHARS}"
                ));
            }
            roles.insert(
                role.clone(),
                ResolvedRoleBundle {
                    pieces: kept,
                    omitted,
                },
            );
        }

        let universal: Vec<BundlePiece> = universal_pieces
            .iter()
            .map(|piece| BundlePiece::from_piece(piece))
            .collect();
        let mut hasher = Sha256::new();
        hash_bytes(&mut hasher, BUNDLE_FINGERPRINT_TAG.as_bytes());
        hash_bytes(&mut hasher, library.fingerprint().as_bytes());
        hash_bytes(&mut hasher, manifest_bytes);
        hasher.update((self.universal.len() as u64).to_le_bytes());
        for id in &self.universal {
            hash_bytes(&mut hasher, id.as_bytes());
        }
        hasher.update((self.roles.len() as u64).to_le_bytes());
        for (role, bundle) in &roles {
            hash_bytes(&mut hasher, role.as_bytes());
            hasher.update((bundle.pieces.len() as u64).to_le_bytes());
            for piece in &bundle.pieces {
                hash_bytes(&mut hasher, piece.id.as_bytes());
                hash_bytes(&mut hasher, piece.document_id.as_bytes());
                hash_bytes(&mut hasher, piece.text.as_bytes());
            }
        }
        let fingerprint = format!("{:x}", hasher.finalize());
        Ok(ResolvedBundles {
            universal,
            roles,
            fingerprint,
        })
    }
}

fn parse_id_array(
    value: Option<&serde_json::Value>,
    label: &str,
    missing_message: &str,
) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Err(missing_message.to_string());
    };
    let Some(array) = value.as_array() else {
        return Err(format!(
            "bestpractices bundle manifest `{label}` must be an array of piece ids"
        ));
    };
    let mut ids = Vec::with_capacity(array.len());
    for (index, item) in array.iter().enumerate() {
        let Some(id) = item.as_str() else {
            return Err(format!(
                "bestpractices bundle manifest `{label}` entry {index} must be a string piece id"
            ));
        };
        if id.trim().is_empty() || id != id.trim() {
            return Err(format!(
                "bestpractices bundle manifest `{label}` entry {index} is an empty or padded piece id"
            ));
        }
        ids.push(id.to_string());
    }
    Ok(ids)
}

fn validate_role_key(role: &str) -> Result<(), String> {
    if role.trim().is_empty()
        || role != role.trim()
        || role == "."
        || role == ".."
        || role.contains(['/', '\\', '\0'])
    {
        return Err(format!(
            "bestpractices bundle manifest has an invalid role entry `{role}`"
        ));
    }
    Ok(())
}

fn dedupe_preserve_order(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if seen.insert(id.as_str()) {
            out.push(id.clone());
        }
    }
    out
}

fn validate_strict_ids<'a>(
    library: &'a SidecarLibrary,
    ids: &[String],
    label: &str,
) -> Result<Vec<&'a SidecarPiece>, String> {
    let mut pieces = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        let Some(piece) = library.sections().iter().find(|piece| piece.id == *id) else {
            return Err(format!(
                "bestpractices bundle manifest `{label}` names unknown piece id `{id}`"
            ));
        };
        if seen.insert(piece.id.as_str()) {
            pieces.push(piece);
        }
    }
    Ok(pieces)
}

fn resolve_strict<'a>(
    library: &'a SidecarLibrary,
    ids: &[String],
    label: &str,
) -> Result<Vec<&'a SidecarPiece>, String> {
    validate_strict_ids(library, ids, label)?;
    Ok(library.resolve(&dedupe_preserve_order(ids)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> SidecarLibrary {
        SidecarLibrary::from_documents([(
            "src/vol-01-code.md".to_string(),
            "# 1. Scope\n\nRoot body.\n\n## 1.1 Clarity\n\nChild body.\n\n## 1.2 Tests\n\nTest body.\n"
                .to_string(),
        )])
    }

    #[test]
    fn valid_manifest_resolves_with_ancestor_subsumption_and_omissions() {
        let library = library();
        let manifest = BundleManifest::parse(
            r#"{"schema":1,"universal":["vol-01-code#1-scope"],"roles":{"implementer":["vol-01-code#1-1-clarity","vol-01-code#1-2-tests"]}}"#,
        )
        .expect("parse manifest");
        let resolved = manifest.resolve(&library).expect("resolve bundles");
        assert_eq!(resolved.universal.len(), 1);
        assert_eq!(resolved.universal[0].id, "vol-01-code#1-scope");
        assert!(resolved.roles["implementer"].pieces.is_empty());
        assert_eq!(resolved.roles["implementer"].omitted.len(), 2);
    }

    #[test]
    fn role_piece_containing_a_universal_descendant_is_rejected() {
        let library = library();
        let manifest = BundleManifest::parse(
            r#"{"schema":1,"universal":["vol-01-code#1-1-clarity"],"roles":{"implementer":["vol-01-code#1-scope"]}}"#,
        )
        .expect("parse manifest");
        let error = manifest.resolve(&library).unwrap_err();
        assert!(error.contains("contains universal piece"), "{error}");
    }

    #[test]
    fn manifest_rejects_unknown_ids_malformed_json_and_bad_schema() {
        let library = library();
        let unknown =
            BundleManifest::parse(r#"{"schema":1,"universal":["missing#id"],"roles":{}}"#)
                .expect("parse");
        let error = unknown.resolve(&library).unwrap_err();
        assert!(error.contains("unknown piece id"), "{error}");

        for raw in [
            "not json",
            r#"{"schema":1,"universal":{},"roles":{}}"#,
            r#"{"schema":2,"universal":[],"roles":{}}"#,
            r#"{"schema":1,"universal":[],"roles":[]}"#,
            r#"{"schema":1,"universal":[1],"roles":{}}"#,
        ] {
            assert!(BundleManifest::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn load_reports_missing_or_malformed_manifest_and_dedupes_preserving_order() {
        let dir = std::env::temp_dir().join(format!("unicron-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let missing = BundleManifest::load(&dir).unwrap_err();
        assert!(missing.contains("missing"), "{missing}");

        std::fs::write(dir.join("bundles.json"), "{not json").unwrap();
        let malformed = BundleManifest::load(&dir).unwrap_err();
        assert!(malformed.contains("malformed"), "{malformed}");

        let library = library();
        let manifest = BundleManifest::parse(
            r#"{"schema":1,"universal":["vol-01-code#1-scope","vol-01-code#1-scope"],"roles":{}}"#,
        )
        .expect("parse");
        let resolved = manifest.resolve(&library).expect("resolve");
        assert_eq!(
            resolved
                .universal
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["vol-01-code#1-scope"]
        );
        let role_manifest = BundleManifest::parse(
            r#"{"schema":1,"universal":[],"roles":{"verifier":["vol-01-code#1-1-clarity","vol-01-code#1-1-clarity"]}}"#,
        )
        .expect("parse");
        let role_resolved = role_manifest.resolve(&library).expect("resolve");
        assert_eq!(
            role_resolved.roles["verifier"]
                .pieces
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["vol-01-code#1-1-clarity"]
        );
        assert!(role_resolved.roles["verifier"].omitted.is_empty());

        let invalid_role =
            BundleManifest::parse(r#"{"schema":1,"universal":[],"roles":{"../bad":[]}}"#)
                .unwrap_err();
        assert!(
            invalid_role.contains("invalid role entry"),
            "{invalid_role}"
        );
        let empty_role =
            BundleManifest::parse(r#"{"schema":1,"universal":[],"roles":{" ":[]}}"#).unwrap_err();
        assert!(empty_role.contains("invalid role entry"), "{empty_role}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_fail_closed_and_manifest_bytes_change_fingerprint() {
        let library = library();
        let manifest = BundleManifest::parse(
            r#"{"schema":1,"universal":["vol-01-code#1-2-tests"],"roles":{"verifier":["vol-01-code#1-1-clarity"]}}"#,
        )
        .expect("parse");
        let first = manifest.resolve(&library).expect("resolve");
        let second = manifest
            .resolve_with_bytes(&library, b"{\"different\":true}")
            .expect("resolve");
        assert_ne!(first.fingerprint, second.fingerprint);

        let mut documents = Vec::new();
        for index in 0..41 {
            documents.push((
                format!("src/vol-{index:02}.md"),
                format!("# Doc {index}\n\nBody {index}.\n"),
            ));
        }
        let big_library = SidecarLibrary::from_documents(documents);
        let ids: Vec<String> = big_library
            .sections()
            .iter()
            .map(|piece| piece.id.clone())
            .collect();
        let too_many = BundleManifest {
            schema: 1,
            universal: ids[..21].to_vec(),
            roles: BTreeMap::new(),
        };
        let error = too_many.resolve(&big_library).unwrap_err();
        assert!(error.contains("maximum is 20"), "{error}");

        let mut roles = BTreeMap::new();
        roles.insert("implementer".to_string(), ids[..26].to_vec());
        let too_many_role = BundleManifest {
            schema: 1,
            universal: Vec::new(),
            roles,
        };
        let error = too_many_role.resolve(&big_library).unwrap_err();
        assert!(error.contains("maximum is 25"), "{error}");

        let mut roles = BTreeMap::new();
        roles.insert("implementer".to_string(), ids[20..41].to_vec());
        let too_many_combined = BundleManifest {
            schema: 1,
            universal: ids[..20].to_vec(),
            roles,
        };
        let error = too_many_combined.resolve(&big_library).unwrap_err();
        assert!(error.contains("maximum is 40"), "{error}");
    }
}
