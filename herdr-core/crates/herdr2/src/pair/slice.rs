//! Slice metadata helpers: validation, sanitization and CLI parsing for `PairSliceSpec`.
use super::prompts::truncate_utf8;
use super::types::PairSliceSpec;
use serde_json::Value;

pub(crate) const MAX_SLICE_LABEL_CHARS: usize = 64;
pub(crate) const MAX_SLICE_PLAN_BYTES: usize = 512;

fn clean_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped: String = trimmed.chars().take(MAX_SLICE_LABEL_CHARS).collect();
    Some(capped.trim_end().to_string())
}

fn clean_plan_summary(raw: &str) -> Option<String> {
    let redacted = crate::ai::compact::redact_secrets(raw);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (capped, _) = truncate_utf8(trimmed, MAX_SLICE_PLAN_BYTES);
    Some(capped.trim_end().to_string())
}

impl PairSliceSpec {
    /// Validates slice bounds and returns a trimmed/capped, secret-redacted copy.
    pub fn validate_and_sanitize(&self) -> Result<Self, String> {
        if self.index == 0 {
            return Err("slice index must be >= 1".into());
        }
        if let Some(total) = self.total
            && total < self.index
        {
            return Err(format!("slice total {total} must be >= slice index {}", self.index));
        }
        Ok(Self {
            index: self.index,
            total: self.total,
            label: self.label.as_deref().and_then(clean_label),
            plan_summary: self.plan_summary.as_deref().and_then(clean_plan_summary),
        })
    }
}

/// Parses a CLI slice argument in `K/N` or `K` form (for example `1/3` or `2`).
pub fn parse_cli_slice(
    raw: &str,
    label: Option<String>,
    plan_summary: Option<String>,
) -> Result<PairSliceSpec, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("slice must be <K/N> or <K> (e.g. 1/3 or 2)".into());
    }
    let parse_u16 = |text: &str, what: &str| -> Result<u16, String> {
        text.trim().parse::<u16>().map_err(|_| format!("invalid slice {what} {text:?}: expected a positive integer"))
    };
    let (index_text, total) = match raw.split_once('/') {
        Some((index_text, total_text)) => {
            if total_text.contains('/') {
                return Err(format!("invalid slice {raw:?}: use <K/N> or <K>"));
            }
            let total = parse_u16(total_text, "total")?;
            (index_text, Some(total))
        }
        None => (raw, None),
    };
    let index = parse_u16(index_text, "index")?;
    PairSliceSpec { index, total, label, plan_summary }.validate_and_sanitize()
}

/// Builds the RPC `slice` value from CLI flags, rejecting label/plan without `--slice`.
pub(crate) fn cli_slice_params(
    raw: Option<&str>,
    label: Option<String>,
    plan_summary: Option<String>,
) -> Result<Option<Value>, String> {
    match raw {
        Some(raw) => {
            let spec = parse_cli_slice(raw, label, plan_summary)?;
            serde_json::to_value(spec).map(Some).map_err(|e| format!("failed to encode slice: {e}"))
        }
        None => {
            if label.is_some() || plan_summary.is_some() {
                return Err("--slice-label and --plan-summary require --slice <K/N|K>".into());
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_slice_forms_and_sanitizes_fields() {
        let spec = parse_cli_slice(" 1/3 ", Some("  types  ".into()), Some("add slice fields".into())).unwrap();
        assert_eq!(spec.index, 1);
        assert_eq!(spec.total, Some(3));
        assert_eq!(spec.label.as_deref(), Some("types"));
        assert_eq!(spec.plan_summary.as_deref(), Some("add slice fields"));

        let bare = parse_cli_slice("2", None, None).unwrap();
        assert_eq!((bare.index, bare.total), (2, None));
        assert!(bare.label.is_none() && bare.plan_summary.is_none());

        let long_label = "x".repeat(100);
        let long_plan = format!("use token Authorization: Bearer qwertyuiopasdfgh {}", "p".repeat(800));
        let capped = parse_cli_slice("1/2", Some(long_label), Some(long_plan)).unwrap();
        assert_eq!(capped.label.as_ref().unwrap().chars().count(), MAX_SLICE_LABEL_CHARS);
        let summary = capped.plan_summary.unwrap();
        assert!(summary.len() <= MAX_SLICE_PLAN_BYTES);
        assert!(!summary.contains("qwertyuiopasdfgh"), "{summary}");
        assert!(summary.contains("<REDACTED>"), "{summary}");
    }

    #[test]
    fn rejects_invalid_slice_specs() {
        for raw in ["", "0", "0/3", "3/2", "1/", "/3", "1/2/3", "abc", "1/x", "-1/2", "70000"] {
            assert!(parse_cli_slice(raw, None, None).is_err(), "raw {raw:?} must be rejected");
        }
        assert!(PairSliceSpec { index: 2, total: Some(1), ..Default::default() }.validate_and_sanitize().is_err());
        assert!(PairSliceSpec { index: 0, ..Default::default() }.validate_and_sanitize().is_err());
    }

    #[test]
    fn cli_params_require_slice_for_label_and_plan_summary() {
        assert!(cli_slice_params(None, None, None).unwrap().is_none());
        assert!(cli_slice_params(None, Some("l".into()), None).is_err());
        assert!(cli_slice_params(None, None, Some("p".into())).is_err());
        let value = cli_slice_params(Some("1/2"), Some("l".into()), Some("p".into())).unwrap().unwrap();
        assert_eq!(value["index"], 1);
        assert_eq!(value["total"], 2);
        assert_eq!(value["label"], "l");
        assert_eq!(value["planSummary"], "p");
    }
}
