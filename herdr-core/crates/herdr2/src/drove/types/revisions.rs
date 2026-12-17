//! Versioned mid-flight spec revisions. Version 0 is the original `task.spec.change`.
//! Missing fields on old `state.json` stay at their defaults, so workers that never
//! cite a revision keep the previous completion behavior.
use super::now_iso;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MAX_REVISION_BYTES: usize = 1024;
pub const MAX_REVISIONS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SpecRevisionKind {
    Append,
    Correct,
    Replace,
}

impl SpecRevisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Correct => "correct",
            Self::Replace => "replace",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "append" => Ok(Self::Append),
            "correct" => Ok(Self::Correct),
            "replace" => Ok(Self::Replace),
            other => Err(format!("unknown revision kind {other:?} (use append, correct or replace)")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpecRevision {
    pub version: u64,
    pub kind: SpecRevisionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<u64>,
    pub text: String,
    pub created_at: String,
    pub delivered: bool,
    pub acknowledged: bool,
}

fn cap_text(raw: &str) -> Result<String, String> {
    let redacted = crate::ai::compact::redact_secrets(raw);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return Err("revision text cannot be empty".into());
    }
    let mut end = trimmed.len().min(MAX_REVISION_BYTES);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Ok(trimmed[..end].to_string())
}

pub fn superseded(revisions: &[SpecRevision], version: u64) -> bool {
    revisions.iter().any(|r| r.kind == SpecRevisionKind::Replace && r.target_version == Some(version))
}

/// Base text plus every revision a later replace has not retired.
pub fn effective_text(original_change: &str, revisions: &[SpecRevision]) -> String {
    let mut base = original_change.to_string();
    let mut cursor = 0u64;
    let mut base_version = None;
    loop {
        let next = revisions
            .iter()
            .filter(|r| r.kind == SpecRevisionKind::Replace && r.target_version == Some(cursor))
            .max_by_key(|r| r.version);
        match next {
            Some(rev) => {
                base = rev.text.clone();
                base_version = Some(rev.version);
                cursor = rev.version;
            }
            None => break,
        }
    }
    let mut parts = vec![base];
    for rev in revisions {
        if Some(rev.version) == base_version || superseded(revisions, rev.version) {
            continue;
        }
        parts.push(format!("v{} {}: {}", rev.version, rev.kind.as_str(), rev.text));
    }
    parts.join("\n")
}

pub fn apply_revision(
    original_change: &str,
    revisions: &[SpecRevision],
    spec_version: u64,
    kind: SpecRevisionKind,
    target_version: Option<u64>,
    text: &str,
) -> Result<(SpecRevision, Option<String>), String> {
    if revisions.len() >= MAX_REVISIONS {
        return Err(format!("at most {MAX_REVISIONS} spec revisions"));
    }
    if let Some(last) = revisions.last()
        && last.version != spec_version
    {
        return Err(format!("spec version v{spec_version} does not match revision v{}", last.version));
    }
    let text = cap_text(text)?;
    let target = match kind {
        SpecRevisionKind::Append => None,
        SpecRevisionKind::Correct | SpecRevisionKind::Replace => {
            let v = target_version.ok_or_else(|| {
                format!("{} revisions require targetVersion (0 = the original change)", kind.as_str())
            })?;
            if v != 0 && !revisions.iter().any(|r| r.version == v) {
                return Err(format!("target version {v} does not exist"));
            }
            if superseded(revisions, v) {
                return Err(format!("target version {v} was already superseded"));
            }
            Some(v)
        }
    };
    let version = spec_version.checked_add(1).ok_or_else(|| "spec revision limit reached".to_string())?;
    let rev = SpecRevision {
        version,
        kind,
        target_version: target,
        text,
        created_at: now_iso(),
        delivered: false,
        acknowledged: false,
    };
    let mut next = revisions.to_vec();
    next.push(rev.clone());
    Ok((rev, Some(effective_text(original_change, &next))))
}

pub fn acknowledge_up_to(revisions: &mut [SpecRevision], ack_version: u64) {
    let snap = revisions.to_vec();
    for rev in revisions.iter_mut() {
        if rev.delivered && !rev.acknowledged && rev.version <= ack_version && !superseded(&snap, rev.version) {
            rev.acknowledged = true;
        }
    }
}

pub fn unconfirmed_versions(revisions: &[SpecRevision]) -> Vec<u64> {
    revisions
        .iter()
        .filter(|r| r.delivered && !r.acknowledged && !superseded(revisions, r.version))
        .map(|r| r.version)
        .collect()
}

pub fn rework_requirements_excerpt(original_change: &str, revisions: &[SpecRevision]) -> Option<String> {
    if !revisions.iter().any(|r| !superseded(revisions, r.version)) {
        return None;
    }
    let text = effective_text(original_change, revisions);
    let mut end = text.len().min(1200);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(text[..end].to_string())
}

pub fn revision_message(rev: &SpecRevision) -> String {
    format!(
        "[drove revision v{ver} ({kind})] {text}\n(Confirm spec_revision: {ver} when calling drove_finish / h2 drove worker done --spec-revision {ver}.)",
        ver = rev.version,
        kind = rev.kind.as_str(),
        text = rev.text,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delivered(version: u64, kind: SpecRevisionKind, target: Option<u64>, text: &str) -> SpecRevision {
        SpecRevision {
            version,
            kind,
            target_version: target,
            text: text.into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            delivered: true,
            acknowledged: false,
        }
    }

    #[test]
    fn append_correct_and_replace_hide_superseded_text() {
        let (v1, eff1) = apply_revision("BASE", &[], 0, SpecRevisionKind::Append, None, "APPEND_OLD").unwrap();
        assert_eq!(v1.version, 1);
        assert!(eff1.as_deref().unwrap().contains("BASE"));
        assert!(eff1.as_deref().unwrap().contains("APPEND_OLD"));

        let mut stored = vec![v1];
        stored[0].delivered = true;
        let (v2, eff2) = apply_revision("BASE", &stored, 1, SpecRevisionKind::Correct, Some(1), "ALSO_THIS").unwrap();
        assert!(eff2.as_deref().unwrap().contains("APPEND_OLD"));
        assert!(eff2.as_deref().unwrap().contains("ALSO_THIS"));

        stored.push({
            let mut r = v2;
            r.delivered = true;
            r
        });
        // A correct does not retire its target, so the append can still be replaced.
        let (_, eff3) = apply_revision("BASE", &stored, 2, SpecRevisionKind::Replace, Some(1), "APPEND_NEW").unwrap();
        let eff3 = eff3.unwrap();
        assert!(eff3.contains("BASE"), "{eff3}");
        assert!(eff3.contains("APPEND_NEW"), "{eff3}");
        assert!(eff3.contains("ALSO_THIS"), "{eff3}");
        assert!(!eff3.contains("APPEND_OLD"), "{eff3}");
    }

    #[test]
    fn replace_of_original_and_repeat_replace_are_rejected() {
        let (v1, eff) =
            apply_revision("ORIGINAL_ALPHA", &[], 0, SpecRevisionKind::Replace, Some(0), "REPLACED_BETA").unwrap();
        let eff = eff.unwrap();
        assert!(eff.contains("REPLACED_BETA"), "{eff}");
        assert!(!eff.contains("ORIGINAL_ALPHA"), "{eff}");
        let mut stored = vec![v1];
        stored[0].delivered = true;
        let err =
            apply_revision("ORIGINAL_ALPHA", &stored, 1, SpecRevisionKind::Replace, Some(0), "again").unwrap_err();
        assert!(err.contains("target version 0 was already superseded"), "{err}");
        assert!(apply_revision("ORIGINAL_ALPHA", &stored, 1, SpecRevisionKind::Replace, None, "x").is_err());
        assert!(
            apply_revision("ORIGINAL_ALPHA", &stored, 1, SpecRevisionKind::Correct, Some(9), "x")
                .unwrap_err()
                .contains("does not exist")
        );
    }

    #[test]
    fn secrets_are_redacted_and_the_list_caps_at_thirty_two() {
        let (rev, _) =
            apply_revision("base", &[], 0, SpecRevisionKind::Append, None, "API_KEY=supersecretvalue").unwrap();
        assert!(rev.text.contains("<REDACTED>"), "{}", rev.text);
        assert!(!rev.text.contains("supersecretvalue"), "{}", rev.text);

        let mut revisions = Vec::new();
        let mut version = 0u64;
        for n in 1..=32 {
            let (rev, _) =
                apply_revision("base", &revisions, version, SpecRevisionKind::Append, None, &format!("n{n}")).unwrap();
            version = rev.version;
            revisions.push(rev);
        }
        assert_eq!(revisions.len(), 32);
        let err = apply_revision("base", &revisions, version, SpecRevisionKind::Append, None, "overflow").unwrap_err();
        assert!(err.contains("32"), "{err}");
    }

    #[test]
    fn acknowledge_skips_superseded_and_lists_the_rest() {
        let mut revisions = vec![
            delivered(1, SpecRevisionKind::Append, None, "old"),
            delivered(2, SpecRevisionKind::Replace, Some(1), "new"),
        ];
        assert_eq!(unconfirmed_versions(&revisions), vec![2]);
        acknowledge_up_to(&mut revisions, 1);
        assert!(!revisions[0].acknowledged, "a superseded revision is not confirmable");
        assert_eq!(unconfirmed_versions(&revisions), vec![2]);
        acknowledge_up_to(&mut revisions, 2);
        assert!(revisions[1].acknowledged);
        assert!(unconfirmed_versions(&revisions).is_empty());
        let excerpt = rework_requirements_excerpt("BASE", &revisions).unwrap();
        assert!(excerpt.contains("new"), "{excerpt}");
        assert!(!excerpt.contains("old"), "{excerpt}");
    }
}
