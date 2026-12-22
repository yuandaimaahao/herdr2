//! Program Resume Protocol (`OSC 7577`) and declarative `[resume]` rules.
//!
//! Supports two complementary ways to bring foreground terminal programs back
//! in place after a daemon/host restart:
//! 1. **OSC 7577 reports** authenticated with per-terminal `OSC7577_TOKEN`
//!    (`SHA-256("<body_before_:mac=>:<token>")`, `±60s` replay window, monotonic
//!    per-PID timestamps, strict key/base64/path validation).
//! 2. **Declarative `[resume.rules.<name>]` rules** in `config.toml`, both for
//!    constraining/filtering OSC 7577 reports (`dirs`, `flags`, `enabled = false`)
//!    and for `detect = true` auto-resuming non-OSC-7577 programs (`ssh`, `nvim`,
//!    `lazygit`, `htop`, etc.).

use crate::crypto::{secure_eq, sha256_hex};
use crate::foreground::Foreground;
use crate::rpc::RpcError;
use crate::terminals::Terminal;
use base64::Engine as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const TOKEN_ENV: &str = "OSC7577_TOKEN";
const MAX_OSC7577_BODY: usize = 16 * 1024;
const MAX_ARGV_ITEMS: usize = 128;
const TIME_WINDOW_SECS: u64 = 60;
const EXIT_GRACE_MS: u64 = 2_000;
const SUPPORTED_KEYS: &[&str] = &["pid", "time", "mac", "argv", "cwd", "clear", "need"];

/// Generates a fresh 32-char CSPRNG token (`[A-Za-z0-9_-]`, 192 bits of entropy).
pub fn generate_token() -> String {
    let mut bytes = [0u8; 24];
    crate::platform::random_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

// ---------------------------------------------------------------------------
// Streaming OSC 7577 byte scanner
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
enum ScanState {
    #[default]
    Ground,
    Esc,
    OscPrefix(usize),
    Body,
    BodyEsc,
}

/// Reassembles `ESC ] 7577 ; <body> (BEL | ESC \)` across arbitrary PTY read chunks.
#[derive(Clone, Debug, Default)]
pub struct Osc7577Scanner {
    state: ScanState,
    buf: Vec<u8>,
    ready: Vec<Vec<u8>>,
}

impl Osc7577Scanner {
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        const PREFIX: &[u8] = b"7577;";
        for &b in bytes {
            match self.state {
                ScanState::Ground => {
                    if b == 0x1b {
                        self.state = ScanState::Esc;
                    }
                }
                ScanState::Esc => {
                    if b == b']' {
                        self.state = ScanState::OscPrefix(0);
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::OscPrefix(idx) => {
                    if b == PREFIX[idx] {
                        if idx + 1 == PREFIX.len() {
                            self.buf.clear();
                            self.state = ScanState::Body;
                        } else {
                            self.state = ScanState::OscPrefix(idx + 1);
                        }
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::Body => {
                    if b == 0x07 {
                        self.ready.push(std::mem::take(&mut self.buf));
                        self.state = ScanState::Ground;
                    } else if b == 0x1b {
                        self.state = ScanState::BodyEsc;
                    } else if self.buf.len() >= MAX_OSC7577_BODY {
                        self.buf.clear();
                        self.state = ScanState::Ground;
                    } else {
                        self.buf.push(b);
                    }
                }
                ScanState::BodyEsc => {
                    if b == b'\\' {
                        self.ready.push(std::mem::take(&mut self.buf));
                        self.state = ScanState::Ground;
                    } else if b == b']' {
                        self.buf.clear();
                        self.state = ScanState::OscPrefix(0);
                    } else if b == 0x1b {
                        self.buf.clear();
                        self.state = ScanState::Esc;
                    } else {
                        self.buf.clear();
                        self.state = ScanState::Ground;
                    }
                }
            }
        }
    }

    pub fn take_bodies(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.ready)
    }
}

// ---------------------------------------------------------------------------
// Persisted state on `Terminal`
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Osc7577Record {
    pub pid: u32,
    pub time: u64,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapper_shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct DetectedResumeRecord {
    pub pid: u32,
    pub argv: Vec<String>,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapper_shell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedResumeState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<u32, Osc7577Record>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_times: BTreeMap<u32, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected: Option<DetectedResumeRecord>,
}

impl SavedResumeState {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.last_times.is_empty() && self.detected.is_none()
    }

    pub fn has_resumable(&self) -> bool {
        !self.records.is_empty() || self.detected.is_some()
    }
}

// ---------------------------------------------------------------------------
// Declarative `[resume]` configuration (`config.toml`)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Debug, Default)]
pub struct ResumeConfig {
    /// Master switch for OSC 7577 and declarative program resume (default: true).
    pub enabled: Option<bool>,
    /// Accept authenticated OSC 7577 reports for programs without an explicit rule (default: true).
    pub trust_osc7577: Option<bool>,
    /// Allow accepting/restoring resume commands when running as root (default: false).
    pub allow_root: Option<bool>,
    /// Named per-program rules (`[resume.rules.<name>]`).
    #[serde(default)]
    pub rules: BTreeMap<String, ResumeRule>,
}

impl ResumeConfig {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub fn trusts_osc7577(&self) -> bool {
        self.trust_osc7577.unwrap_or(true)
    }

    pub fn allows_root(&self) -> bool {
        self.allow_root.unwrap_or(false)
    }

    pub fn validate(&self) -> Result<(), RpcError> {
        for (name, rule) in &self.rules {
            rule.validate(name).map_err(|msg| {
                let hint = if cfg!(windows) {
                    r"fix %APPDATA%\herdr2\config.toml"
                } else {
                    "fix ~/.config/herdr2/config.toml"
                };
                RpcError::new("config", format!("resume.rules.{name}: {msg}"), hint)
            })?;
        }
        Ok(())
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct ResumeRule {
    pub enabled: Option<bool>,
    #[serde(default)]
    pub detect: bool,
    #[serde(default)]
    pub command: Vec<CommandToken>,
    #[serde(default)]
    pub flags: Option<BTreeMap<String, FlagSpec>>,
    #[serde(default, alias = "dir")]
    pub dirs: Option<DirSpec>,
    #[serde(default)]
    pub except: Option<ExceptSpec>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum CommandToken {
    One(String),
    AnyOf(Vec<String>),
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum DirSpec {
    Disabled(bool),
    One(String),
    Many(Vec<String>),
}

impl DirSpec {
    fn list(&self) -> Vec<&str> {
        match self {
            DirSpec::Disabled(_) => Vec::new(),
            DirSpec::One(s) => vec![s.as_str()],
            DirSpec::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum ExceptSpec {
    Disabled(bool),
    One(String),
    Many(Vec<String>),
}

impl ExceptSpec {
    fn list(&self) -> Vec<&str> {
        match self {
            ExceptSpec::Disabled(_) => Vec::new(),
            ExceptSpec::One(s) => vec![s.as_str()],
            ExceptSpec::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FlagAction {
    Keep,
    Drop,
    Refuse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlagValues {
    #[default]
    None,
    One,
    Optional,
    Many,
}

impl<'de> Deserialize<'de> for FlagValues {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Int(u64),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Int(0) => Ok(FlagValues::None),
            Raw::Int(1) => Ok(FlagValues::One),
            Raw::Int(n) => Err(serde::de::Error::custom(format!("unsupported flag values count {n} (use 0 or 1)"))),
            Raw::Word(w) => match w.as_str() {
                "none" => Ok(FlagValues::None),
                "optional" => Ok(FlagValues::Optional),
                "many" => Ok(FlagValues::Many),
                _ => Err(serde::de::Error::custom(format!(
                    "unknown flag values {w:?} (use \"none\", 1, \"optional\", or \"many\")"
                ))),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlagRule {
    pub action: FlagAction,
    pub values: FlagValues,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum FlagSpec {
    Bool(bool),
    Action(FlagAction),
    Detailed {
        action: FlagAction,
        #[serde(default)]
        values: FlagValues,
    },
}

impl FlagSpec {
    pub fn to_rule(&self) -> FlagRule {
        match self {
            FlagSpec::Bool(false) => FlagRule { action: FlagAction::Refuse, values: FlagValues::None },
            FlagSpec::Bool(true) => FlagRule { action: FlagAction::Keep, values: FlagValues::None },
            FlagSpec::Action(a) => FlagRule { action: *a, values: FlagValues::None },
            FlagSpec::Detailed { action, values } => FlagRule { action: *action, values: *values },
        }
    }
}

impl ResumeRule {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    fn validate(&self, rule_name: &str) -> Result<(), String> {
        if self.detect && self.command.is_empty() && self.is_enabled() {
            return Err("detect = true requires a non-empty `command` pattern".into());
        }
        if let Some(first) = self.command.first() {
            let names: Vec<&str> = match first {
                CommandToken::One(s) => vec![s.as_str()],
                CommandToken::AnyOf(v) => v.iter().map(String::as_str).collect(),
            };
            if names.is_empty() || names.iter().any(|n| n.is_empty() || n.starts_with('-') || n.starts_with(':')) {
                return Err("first element of `command` must be a program name or absolute path".into());
            }
        }
        for tok in self.command.iter().skip(1) {
            if let CommandToken::One(s) = tok
                && (s == "*" || s == ":any")
                && !self.detect
            {
                return Err("wildcard \"*\" / \":any\" is only allowed when `detect = true`".into());
            }
        }
        if let Some(except) = &self.except {
            let words = except.list();
            if !words.is_empty() && self.flags.is_none() {
                return Err("`except` requires `flags` (use `flags = {}` if none)".into());
            }
            for w in words {
                if w.is_empty() || w.starts_with('-') || w.contains(' ') {
                    return Err(format!("invalid `except` word {w:?} in rule {rule_name}"));
                }
            }
        }
        Ok(())
    }

    fn matches_program_name(&self, rule_key: &str, prog: &str) -> bool {
        let stem = exe_stem(prog);
        if let Some(first) = self.command.first() {
            let names: Vec<&str> = match first {
                CommandToken::One(s) => vec![s.as_str()],
                CommandToken::AnyOf(v) => v.iter().map(String::as_str).collect(),
            };
            names.iter().any(|cand| program_token_matches(cand, prog, &stem))
        } else {
            rule_key.eq_ignore_ascii_case(&stem)
        }
    }
}

fn exe_stem(prog: &str) -> String {
    let base = prog.rsplit(['/', '\\']).next().unwrap_or(prog);
    let base = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base);
    base.to_string()
}

fn program_token_matches(pattern: &str, actual: &str, actual_stem: &str) -> bool {
    if pattern.contains('/') || pattern.contains('\\') {
        if cfg!(windows) {
            pattern.replace('/', "\\").eq_ignore_ascii_case(&actual.replace('/', "\\"))
        } else {
            pattern == actual
        }
    } else if cfg!(windows) {
        pattern.eq_ignore_ascii_case(actual_stem)
    } else {
        pattern == actual || (Path::new(actual).is_absolute() && pattern == actual_stem)
    }
}

// ---------------------------------------------------------------------------
// OSC 7577 Parsing & Verification
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum ReportOutcome {
    Ignore,
    Reject { owner_pid: Option<u32> },
    Clear { pid: u32, time: u64 },
    Accept { pid: u32, time: u64, argv: Vec<String>, cwd: Option<String> },
}

fn parse_positive_u64(s: &str) -> Option<u64> {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn parse_positive_u32(s: &str) -> Option<u32> {
    let v = parse_positive_u64(s)?;
    u32::try_from(v).ok()
}

fn is_valid_key(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_valid_value(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-'))
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| c <= '\u{001F}' || ('\u{007F}'..='\u{009F}').contains(&c))
}

fn decode_strict_base64_utf8(elem: &str) -> Option<String> {
    if elem.is_empty() {
        return Some(String::new());
    }
    let bytes = if elem.contains('=') {
        if !elem.len().is_multiple_of(4) {
            return None;
        }
        base64::engine::general_purpose::STANDARD.decode(elem).ok()?
    } else {
        base64::engine::general_purpose::STANDARD_NO_PAD.decode(elem).ok()?
    };
    let s = String::from_utf8(bytes).ok()?;
    (!has_control_chars(&s)).then_some(s)
}

fn has_parent_dir_traversal(p: &str) -> bool {
    Path::new(p).components().any(|c| matches!(c, Component::ParentDir))
}

fn is_valid_osc7577_arg0(arg0: &str) -> bool {
    if arg0.is_empty() || arg0.starts_with('-') {
        return false;
    }
    if arg0.contains('/') || arg0.contains('\\') { is_abs_path(arg0) && !has_parent_dir_traversal(arg0) } else { true }
}

fn is_abs_path(p: &str) -> bool {
    if Path::new(p).is_absolute() {
        return true;
    }
    // Windows drive path when running cross-platform unit tests on Unix, or POSIX `/` on Windows.
    let bytes = p.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Computes the exact OSC 7577 `mac` hex digest for `body_without_mac` and `token`.
pub fn compute_osc7577_mac(body_without_mac: &[u8], token: &str) -> String {
    let mut material = Vec::with_capacity(body_without_mac.len() + 1 + token.len());
    material.extend_from_slice(body_without_mac);
    material.push(b':');
    material.extend_from_slice(token.as_bytes());
    sha256_hex(&material)
}

pub fn verify_and_parse_osc7577(
    body: &[u8],
    token: &str,
    now_secs: u64,
    last_times: &BTreeMap<u32, u64>,
) -> ReportOutcome {
    if body.is_empty() || body == b"?" || body.len() > MAX_OSC7577_BODY || token.is_empty() {
        return ReportOutcome::Ignore;
    }
    let Ok(text) = std::str::from_utf8(body) else {
        return ReportOutcome::Ignore;
    };
    // Must end with `:mac=<64 lowercase hex>`.
    let Some((prefix, mac_hex)) = text.rsplit_once(":mac=") else {
        return ReportOutcome::Ignore;
    };
    if prefix.is_empty()
        || mac_hex.len() != 64
        || !mac_hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return ReportOutcome::Ignore;
    }

    // 1. Verify MAC before touching any other key.
    let expected_mac = compute_osc7577_mac(prefix.as_bytes(), token);
    if !secure_eq(mac_hex, &expected_mac) {
        return ReportOutcome::Ignore;
    }

    // Scan raw pairs to extract `time` and `pid` for the replay check before any rejection can mutate state.
    let mut raw_time_str: Option<&str> = None;
    let mut raw_pid_str: Option<&str> = None;
    let mut time_dup = false;
    let mut pid_dup = false;
    for part in prefix.split(':') {
        if let Some((k, v)) = part.split_once('=') {
            if k == "time" {
                if raw_time_str.is_some() {
                    time_dup = true;
                }
                raw_time_str = Some(v);
            } else if k == "pid" {
                if raw_pid_str.is_some() {
                    pid_dup = true;
                }
                raw_pid_str = Some(v);
            }
        }
    }

    // 2. Verify `time` window (`±60s`) — ignore on failure without side effects.
    let Some(report_time) = raw_time_str.filter(|_| !time_dup).and_then(parse_positive_u64) else {
        return ReportOutcome::Ignore;
    };
    if now_secs.abs_diff(report_time) > TIME_WINDOW_SECS {
        return ReportOutcome::Ignore;
    }
    let parsed_owner_pid = raw_pid_str.filter(|_| !pid_dup).and_then(parse_positive_u32);
    if let Some(pid) = parsed_owner_pid
        && last_times.get(&pid).is_some_and(|&prev_t| report_time < prev_t)
    {
        return ReportOutcome::Ignore;
    }

    // 3. Strict body validation: any failure from here rejects the report and clears `owner_pid`'s record.
    let reject = || ReportOutcome::Reject { owner_pid: parsed_owner_pid };
    let mut seen_keys = std::collections::BTreeSet::new();
    seen_keys.insert("mac");
    let mut argv_raw: Option<&str> = None;
    let mut cwd_raw: Option<&str> = None;
    let mut clear_raw: Option<&str> = None;
    let mut need_raw: Option<&str> = None;

    for part in prefix.split(':') {
        let Some((k, v)) = part.split_once('=') else {
            return reject();
        };
        if !is_valid_key(k) || !is_valid_value(v) || !seen_keys.insert(k) {
            return reject();
        }
        match k {
            "pid" | "time" => {}
            "argv" => argv_raw = Some(v),
            "cwd" => cwd_raw = Some(v),
            "clear" => clear_raw = Some(v),
            "need" => need_raw = Some(v),
            _ => {}
        }
    }

    let Some(pid) = parsed_owner_pid else {
        return ReportOutcome::Reject { owner_pid: None };
    };

    if let Some(need) = need_raw {
        if need.is_empty() {
            return reject();
        }
        for req_key in need.split(',') {
            if !is_valid_key(req_key) || !SUPPORTED_KEYS.contains(&req_key) {
                return reject();
            }
        }
    }

    match (argv_raw, clear_raw) {
        (None, Some(c)) => {
            if c != "1" || cwd_raw.is_some() {
                return reject();
            }
            ReportOutcome::Clear { pid, time: report_time }
        }
        (Some(raw_list), None) => {
            if raw_list.is_empty() {
                return reject();
            }
            let parts: Vec<&str> = raw_list.split(',').collect();
            if parts.is_empty() || parts.len() > MAX_ARGV_ITEMS || parts[0].is_empty() {
                return reject();
            }
            let mut argv = Vec::with_capacity(parts.len());
            for (idx, elem) in parts.into_iter().enumerate() {
                let Some(decoded) = decode_strict_base64_utf8(elem) else {
                    return reject();
                };
                if idx == 0 && !is_valid_osc7577_arg0(&decoded) {
                    return reject();
                }
                argv.push(decoded);
            }
            let cwd = match cwd_raw {
                Some(raw_cwd) => {
                    if raw_cwd.is_empty() {
                        return reject();
                    }
                    let Some(decoded_cwd) = decode_strict_base64_utf8(raw_cwd) else {
                        return reject();
                    };
                    if !is_abs_path(&decoded_cwd) || has_parent_dir_traversal(&decoded_cwd) {
                        return reject();
                    }
                    Some(decoded_cwd)
                }
                None => None,
            };
            ReportOutcome::Accept { pid, time: report_time, argv, cwd }
        }
        _ => reject(),
    }
}

// ---------------------------------------------------------------------------
// Rule Matching & Command Filtering
// ---------------------------------------------------------------------------

fn expand_home(dir: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    if (dir == "~" || dir.starts_with("~/") || dir.starts_with("~\\"))
        && let Some(h) = home
    {
        if dir.len() == 1 {
            return h;
        }
        return h.join(&dir[2..]);
    }
    PathBuf::from(dir)
}

fn path_is_within(candidate: &Path, allowed_root: &Path, equal_ok: bool) -> bool {
    if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    if cfg!(windows) {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
        let c = norm(candidate);
        let r = norm(allowed_root);
        if equal_ok && c == r {
            return true;
        }
        c.starts_with(&format!("{r}\\"))
    } else {
        if equal_ok && candidate == allowed_root {
            return true;
        }
        candidate.starts_with(allowed_root) && candidate != allowed_root
    }
}

fn dir_allowed(spec: Option<&DirSpec>, cwd: &str) -> bool {
    let Some(spec) = spec else { return true };
    if matches!(spec, DirSpec::Disabled(false)) {
        return true;
    }
    if matches!(spec, DirSpec::Disabled(true)) {
        return false;
    }
    let dirs = spec.list();
    if dirs.is_empty() {
        return true;
    }
    if cwd.is_empty() {
        return false;
    }
    let cand = Path::new(cwd);
    let cand_canon = std::fs::canonicalize(cand).ok();
    dirs.into_iter().any(|d| {
        let root = expand_home(d);
        if path_is_within(cand, &root, true) {
            return true;
        }
        if let (Some(cc), Ok(rc)) = (&cand_canon, std::fs::canonicalize(&root)) {
            return path_is_within(cc, &rc, true);
        }
        false
    })
}

fn is_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    for (i, b) in s.bytes().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn is_id(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_name(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && !s.starts_with('-')
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
}

fn match_special_token(pattern: &str, arg: &str, cwd: &str, detect_mode: bool) -> Option<bool> {
    if pattern == "*" || pattern == ":any" {
        return Some(detect_mode && !arg.is_empty() && !arg.starts_with('-'));
    }
    let rest = pattern.strip_prefix(':')?;
    if let Some(dir_spec) = rest.strip_prefix("under:") {
        if has_parent_dir_traversal(arg) || arg.is_empty() {
            return Some(false);
        }
        let root = expand_home(dir_spec);
        let resolved = if is_abs_path(arg) {
            PathBuf::from(arg)
        } else if detect_mode && !cwd.is_empty() {
            Path::new(cwd).join(arg)
        } else {
            return Some(false);
        };
        if !path_is_within(&resolved, &root, false) {
            return Some(false);
        }
        if let (Ok(rc), Ok(ac)) = (std::fs::canonicalize(&root), std::fs::canonicalize(&resolved))
            && !path_is_within(&ac, &rc, false)
        {
            return Some(false);
        }
        return Some(true);
    }
    let (kind, prefix) = match rest.split_once(":prefix=") {
        Some((k, p)) => (k, p),
        None => (rest, ""),
    };
    let check: fn(&str) -> bool = match kind {
        "uuid" => is_uuid,
        "id" => is_id,
        "name" => is_name,
        _ => return None,
    };
    Some(arg.strip_prefix(prefix).is_some_and(check))
}

fn token_matches(tok: &CommandToken, idx: usize, arg: &str, cwd: &str, detect_mode: bool) -> bool {
    match tok {
        CommandToken::One(pat) => {
            if idx == 0 {
                program_token_matches(pat, arg, &exe_stem(arg))
            } else if let Some(ok) = match_special_token(pat, arg, cwd, detect_mode) {
                ok
            } else {
                pat == arg
            }
        }
        CommandToken::AnyOf(alts) => {
            if idx == 0 {
                let stem = exe_stem(arg);
                alts.iter().any(|pat| program_token_matches(pat, arg, &stem))
            } else {
                alts.iter().any(|pat| pat == arg)
            }
        }
    }
}

/// Evaluates an OSC 7577 `(argv, cwd)` against `ResumeConfig`, returning the filtered `argv` when allowed.
pub fn filter_osc7577_by_config(cfg: &ResumeConfig, argv: &[String], cwd: &str) -> Option<Vec<String>> {
    if !cfg.is_enabled() || argv.is_empty() {
        return None;
    }
    if crate::platform::is_elevated_root() && !cfg.allows_root() {
        return None;
    }
    let matched_rule = cfg
        .rules
        .iter()
        .find(|(k, r)| !r.detect && r.matches_program_name(k, &argv[0]))
        .or_else(|| cfg.rules.iter().find(|(k, r)| r.matches_program_name(k, &argv[0])));
    let Some((_, rule)) = matched_rule else {
        return cfg.trusts_osc7577().then(|| argv.to_vec());
    };
    if !rule.is_enabled() || !dir_allowed(rule.dirs.as_ref(), cwd) {
        return None;
    }
    if rule.detect || rule.command.is_empty() {
        return Some(argv.to_vec());
    }
    // Check command prefix match.
    if argv.len() < rule.command.len() {
        return None;
    }
    for (idx, tok) in rule.command.iter().enumerate() {
        if !token_matches(tok, idx, &argv[idx], cwd, false) {
            return None;
        }
    }
    let Some(flags_map) = &rule.flags else {
        return (argv.len() == rule.command.len()).then(|| argv[..rule.command.len()].to_vec());
    };
    let mut out = argv[..rule.command.len()].to_vec();
    let mut rest_out = filter_tail_flags(&argv[rule.command.len()..], flags_map, rule.except.as_ref(), false)?;
    out.append(&mut rest_out);
    Some(out)
}

/// Matches a live foreground `(argv, cwd)` against `detect = true` rules in `ResumeConfig`.
pub fn match_detect_rule(cfg: &ResumeConfig, argv: &[String], cwd: &str) -> Option<Vec<String>> {
    if !cfg.is_enabled() || argv.is_empty() {
        return None;
    }
    if crate::platform::is_elevated_root() && !cfg.allows_root() {
        return None;
    }
    for (key, rule) in &cfg.rules {
        if !rule.detect || !rule.is_enabled() || rule.command.is_empty() {
            continue;
        }
        if !rule.matches_program_name(key, &argv[0]) || !dir_allowed(rule.dirs.as_ref(), cwd) {
            continue;
        }
        if let Some(matched) = match_detect_argv(rule, argv, cwd) {
            return Some(matched);
        }
    }
    None
}

fn match_detect_argv(rule: &ResumeRule, argv: &[String], cwd: &str) -> Option<Vec<String>> {
    if !token_matches(&rule.command[0], 0, &argv[0], cwd, true) {
        return None;
    }
    let empty_flags = BTreeMap::new();
    let flags_map = rule.flags.as_ref().unwrap_or(&empty_flags);
    let except_words = rule.except.as_ref().map(ExceptSpec::list).unwrap_or_default();
    let mut out = vec![argv[0].clone()];
    let mut pat_idx = 1usize;
    let mut i = 1usize;
    let mut first_plain_checked = false;

    while i < argv.len() {
        let arg = &argv[i];
        if pat_idx < rule.command.len() && token_matches(&rule.command[pat_idx], pat_idx, arg, cwd, true) {
            if !first_plain_checked && !arg.starts_with('-') {
                first_plain_checked = true;
                if except_words.contains(&arg.as_str()) {
                    return None;
                }
            }
            out.push(arg.clone());
            pat_idx += 1;
            i += 1;
            continue;
        }
        if arg.starts_with('-') && arg != "--" {
            let (consumed, mut kept) = consume_one_flag(&argv[i..], flags_map)?;
            out.append(&mut kept);
            i += consumed;
            continue;
        }
        return None;
    }
    (pat_idx == rule.command.len()).then_some(out)
}

fn filter_tail_flags(
    tail: &[String],
    flags_map: &BTreeMap<String, FlagSpec>,
    except: Option<&ExceptSpec>,
    require_no_plain: bool,
) -> Option<Vec<String>> {
    let except_words = except.map(ExceptSpec::list).unwrap_or_default();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut first_plain_checked = false;
    while i < tail.len() {
        let arg = &tail[i];
        if arg == "--" {
            break;
        }
        if arg.starts_with('-') {
            let (consumed, mut kept) = consume_one_flag(&tail[i..], flags_map)?;
            out.append(&mut kept);
            i += consumed;
        } else {
            if require_no_plain {
                return None;
            }
            if !first_plain_checked {
                first_plain_checked = true;
                if except_words.contains(&arg.as_str()) {
                    return None;
                }
            }
            // Plain arguments (such as prompts) never come back in non-detect rules.
            i += 1;
        }
    }
    Some(out)
}

fn consume_one_flag(slice: &[String], flags_map: &BTreeMap<String, FlagSpec>) -> Option<(usize, Vec<String>)> {
    let arg = &slice[0];
    if arg.starts_with("--")
        && let Some((flag_name, eq_val)) = arg.split_once('=')
    {
        let spec = flags_map.get(flag_name)?.to_rule();
        if spec.values == FlagValues::None || spec.action == FlagAction::Refuse {
            return None;
        }
        let kept = if spec.action == FlagAction::Keep { vec![format!("{flag_name}={eq_val}")] } else { Vec::new() };
        return Some((1, kept));
    }
    let spec = flags_map.get(arg.as_str())?.to_rule();
    if spec.action == FlagAction::Refuse {
        return None;
    }
    match spec.values {
        FlagValues::None => {
            let kept = if spec.action == FlagAction::Keep { vec![arg.clone()] } else { Vec::new() };
            Some((1, kept))
        }
        FlagValues::One => {
            let val = slice.get(1)?;
            let kept = if spec.action == FlagAction::Keep { vec![arg.clone(), val.clone()] } else { Vec::new() };
            Some((2, kept))
        }
        FlagValues::Optional => {
            if let Some(val) = slice.get(1).filter(|v| !v.starts_with('-')) {
                let kept = if spec.action == FlagAction::Keep { vec![arg.clone(), val.clone()] } else { Vec::new() };
                Some((2, kept))
            } else {
                let kept = if spec.action == FlagAction::Keep { vec![arg.clone()] } else { Vec::new() };
                Some((1, kept))
            }
        }
        FlagValues::Many => {
            let mut n = 1usize;
            while slice.get(n).is_some_and(|v| !v.starts_with('-')) {
                n += 1;
            }
            let kept = if spec.action == FlagAction::Keep { slice[..n].to_vec() } else { Vec::new() };
            Some((n, kept))
        }
    }
}

// ---------------------------------------------------------------------------
// Terminal Runtime Hooks (`viewers`, `foreground`, `kept`)
// ---------------------------------------------------------------------------

pub fn apply_terminal_osc7577(t: &mut Terminal, cfg: &ResumeConfig, bodies: &[Vec<u8>], now_ms: u64) -> bool {
    let Some(token) = t.osc7577_token.clone() else {
        return false;
    };
    if !cfg.is_enabled() {
        return false;
    }
    let now_secs = now_ms / 1000;
    let wrapper_shell = crate::pty_adapters::terminal_shell_executable(&t.argv);
    let state = t.saved_resume.get_or_insert_with(SavedResumeState::default);
    let mut changed = false;

    for body in bodies {
        match verify_and_parse_osc7577(body, &token, now_secs, &state.last_times) {
            ReportOutcome::Ignore => {}
            ReportOutcome::Reject { owner_pid } => {
                if let Some(pid) = owner_pid
                    && state.records.remove(&pid).is_some()
                {
                    changed = true;
                }
            }
            ReportOutcome::Clear { pid, time } => {
                state.last_times.insert(pid, time);
                if state.records.remove(&pid).is_some() {
                    changed = true;
                }
            }
            ReportOutcome::Accept { pid, time, argv, cwd } => {
                // Optional PID validation: when lookable on this OS, require `pid` to exist.
                if !crate::platform::pid_alive(pid) {
                    if state.records.remove(&pid).is_some() {
                        changed = true;
                    }
                    continue;
                }
                let eff_cwd = cwd
                    .as_deref()
                    .unwrap_or_else(|| t.last_cwd.as_deref().filter(|s| !s.is_empty()).unwrap_or(t.cwd.as_str()));
                if let Some(filtered_argv) = filter_osc7577_by_config(cfg, &argv, eff_cwd) {
                    state.last_times.insert(pid, time);
                    let rec = Osc7577Record {
                        pid,
                        time,
                        argv: filtered_argv,
                        cwd,
                        wrapper_shell: wrapper_shell.clone(),
                        exited_ms: None,
                    };
                    if state.records.get(&pid) != Some(&rec) {
                        state.records.insert(pid, rec);
                        changed = true;
                    }
                } else if state.records.remove(&pid).is_some() {
                    changed = true;
                }
            }
        }
    }
    if t.saved_resume.as_ref().is_some_and(SavedResumeState::is_empty) {
        t.saved_resume = None;
    }
    changed
}

/// Polls owner PID lifetimes (with a 2s shutdown grace window) and updates `detect = true` rules.
pub fn on_foreground_poll(
    t: &mut Terminal,
    cfg: &ResumeConfig,
    now: Option<&Foreground>,
    now_is_shell_root: bool,
    respawning: bool,
    now_ms: u64,
) -> bool {
    if respawning {
        return false;
    }
    let mut changed = false;

    // 1. Reconcile exited owner PIDs while the terminal itself remains alive.
    if let Some(state) = t.saved_resume.as_mut() {
        let mut stale_pids = Vec::new();
        for (&pid, rec) in state.records.iter_mut() {
            if crate::platform::pid_alive(pid) {
                if rec.exited_ms.take().is_some() {
                    changed = true;
                }
            } else {
                match rec.exited_ms {
                    None => {
                        rec.exited_ms = Some(now_ms);
                        changed = true;
                    }
                    Some(since) if now_ms.saturating_sub(since) >= EXIT_GRACE_MS => {
                        stale_pids.push(pid);
                    }
                    Some(_) => {}
                }
            }
        }
        for pid in stale_pids {
            state.records.remove(&pid);
            state.last_times.remove(&pid);
            changed = true;
        }

        if let Some(det) = state.detected.as_mut() {
            let fg_same = now.is_some_and(|f| !now_is_shell_root && f.pid as u32 == det.pid);
            if fg_same || (!now_is_shell_root && crate::platform::pid_alive(det.pid)) {
                if det.exited_ms.take().is_some() {
                    changed = true;
                }
            } else {
                match det.exited_ms {
                    None => {
                        det.exited_ms = Some(now_ms);
                        changed = true;
                    }
                    Some(since) if now_ms.saturating_sub(since) >= EXIT_GRACE_MS => {
                        state.detected = None;
                        changed = true;
                    }
                    Some(_) => {}
                }
            }
        }
    }

    // 2. Match declarative `detect = true` rules against non-shell foreground processes.
    if !now_is_shell_root
        && let Some(f) = now
        && f.pid > 0
        && cfg.is_enabled()
    {
        if let Some(matched_argv) = match_detect_rule(cfg, &f.argv, &f.cwd) {
            let wrapper_shell = crate::pty_adapters::terminal_shell_executable(&t.argv);
            let next = DetectedResumeRecord {
                pid: f.pid as u32,
                argv: matched_argv,
                cwd: f.cwd.clone(),
                wrapper_shell,
                exited_ms: None,
            };
            let state = t.saved_resume.get_or_insert_with(SavedResumeState::default);
            if state.detected.as_ref() != Some(&next) {
                state.detected = Some(next);
                changed = true;
            }
        } else if let Some(state) = t.saved_resume.as_mut()
            && state.detected.as_ref().is_some_and(|d| d.pid == f.pid as u32)
        {
            state.detected = None;
            changed = true;
        }
    }

    if t.saved_resume.as_ref().is_some_and(SavedResumeState::is_empty) {
        t.saved_resume = None;
    }
    changed
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredProgramPlan {
    pub argv: Vec<String>,
    pub program_argv: Vec<String>,
    pub cwd: String,
    pub wrapper_shell: String,
}

/// Builds a shell-wrapped recovery plan from `t.saved_resume` (OSC 7577 preferred over `detect`).
pub fn plan_program_recovery(
    t: &Terminal,
    cfg: &ResumeConfig,
    fallback_cwd: &str,
    default_shell: &[String],
) -> Option<RecoveredProgramPlan> {
    if !cfg.is_enabled() {
        return None;
    }
    if crate::platform::is_elevated_root() && !cfg.allows_root() {
        return None;
    }
    let state = t.saved_resume.as_ref()?;

    // Prefer OSC 7577 records (lowest/earliest ancestor PID first) before `detect` fallback.
    let chosen: Option<(Vec<String>, Option<&str>, Option<&str>)> = state
        .records
        .values()
        .find_map(|rec| {
            let cand_cwd = rec.cwd.as_deref().unwrap_or(fallback_cwd);
            let filtered = filter_osc7577_by_config(cfg, &rec.argv, cand_cwd)?;
            Some((filtered, rec.cwd.as_deref(), rec.wrapper_shell.as_deref()))
        })
        .or_else(|| {
            let det = state.detected.as_ref()?;
            let cand_cwd = if !det.cwd.is_empty() { det.cwd.as_str() } else { fallback_cwd };
            let filtered = match_detect_rule(cfg, &det.argv, cand_cwd)?;
            Some((filtered, Some(cand_cwd), det.wrapper_shell.as_deref()))
        });

    let (program_argv, rec_cwd, rec_shell) = chosen?;
    let cwd = rec_cwd.filter(|p| Path::new(p).is_dir()).unwrap_or(fallback_cwd).to_string();
    let wrapper_shell = rec_shell
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "sh")
        .or_else(|| default_shell.first().map(String::as_str).map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| rec_shell.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("/bin/sh")
        .to_string();
    let login = crate::pty_adapters::shell_flags_use_login(default_shell) || std::env::consts::OS == "macos";
    let argv = crate::pty_adapters::wrap_cli_in_shell_with_login(&wrapper_shell, program_argv.clone(), login);
    Some(RecoveredProgramPlan { argv, program_argv, cwd, wrapper_shell })
}

/// Applies a `RecoveredProgramPlan` onto `Terminal` right before spawning its replacement holder PTY.
pub fn apply_recovered_program(t: &mut Terminal, plan: RecoveredProgramPlan) {
    t.argv = plan.argv;
    t.cwd = plan.cwd;
    t.saved_cli = None;
    // Clear stale PID-bound OSC 7577 records from the dead process; preserve `detected` (with pid 0)
    // so back-to-back daemon restarts before the next foreground poll still remember `detect` programs.
    if let Some(mut state) = t.saved_resume.take() {
        state.records.clear();
        state.last_times.clear();
        if let Some(det) = state.detected.as_mut() {
            det.pid = 0;
            det.exited_ms = None;
        }
        if !state.is_empty() {
            t.saved_resume = Some(state);
        }
    }
}

/// Prepares `t.argv` and `env` for non-`saved_cli` PTY recovery, returning `(spawn_cwd, resumed_prog)`.
pub fn prepare_fallback_spawn(
    t: &mut Terminal,
    cfg: &ResumeConfig,
    cwd: String,
    shell: &[String],
    env: &mut BTreeMap<String, String>,
) -> (String, bool) {
    if let Some(plan) = plan_program_recovery(t, cfg, &cwd, shell) {
        let spawn_cwd = plan.cwd.clone();
        env.insert("PWD".into(), spawn_cwd.clone());
        apply_recovered_program(t, plan);
        (spawn_cwd, true)
    } else {
        t.argv = shell.to_vec();
        t.saved_cli = None;
        (cwd, false)
    }
}

/// Returns false when `[resume]` or an explicit `[resume.rules.<kind>]` disables resuming `kind`.
pub fn is_cli_kind_allowed(cfg: &ResumeConfig, kind: &str, cwd: &str) -> bool {
    if !cfg.is_enabled() {
        return false;
    }
    if let Some((_, rule)) = cfg.rules.iter().find(|(k, r)| r.matches_program_name(k, kind)) {
        return rule.is_enabled() && dir_allowed(rule.dirs.as_ref(), cwd);
    }
    true
}

#[cfg(test)]
#[path = "resume_tests.rs"]
mod tests;
