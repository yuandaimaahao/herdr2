//! Deterministic, risk-raising-only patch content scan. Never echoes matched values.
//! Reads only added/removed lines inside `@@` hunks of a unified diff; headers,
//! context lines and ordinary prose stay at their current level. Any hit raises
//! the batch to individual review; nothing here may lower an existing `high`.

/// Credential family is the most severe and must win over every other family.
const CODES: [&str; 4] = ["credential_change", "permission_change", "destructive_command", "dynamic_execution"];

/// Token boundaries: a pattern only matches as its own word, never inside prose.
fn hit(line: &str, needle: &str) -> bool {
    let hay = line.as_bytes();
    let pat = needle.as_bytes();
    hay.windows(pat.len()).enumerate().any(|(i, w)| {
        w == pat
            && (i == 0 || !hay[i - 1].is_ascii_alphanumeric())
            && (i + pat.len() >= hay.len() || !hay[i + pat.len()].is_ascii_alphanumeric())
    })
}

/// A credential line materializes secret material: `key = value`, `key: value`,
/// `Bearer <token>` or a PEM header. Variable placeholders on the matched value
/// are not secrets; comparisons never are. PEM begin/end markers always hit.
fn credential(line: &str) -> bool {
    const CRED: [&str; 10] = [
        "password",
        "passwd",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
        "client_secret",
        "token",
        "secret",
        "access_token",
    ];
    if line.contains("private key-----") && (line.contains("-----begin ") || line.contains("-----end ")) {
        return true;
    }
    if line.contains("authorization")
        && line.split_whitespace().zip(line.split_whitespace().skip(1)).any(|(a, b)| {
            a.trim_matches(['"', '\'', ':']) == "bearer" && !b.starts_with("${") && !b.starts_with("{{env.")
        })
    {
        return true;
    }
    // Inspect every separator so an unrelated comparison or placeholder on
    // the same line cannot hide a second field. Skip comparisons at the operator.
    for (pos, op) in line.match_indices(['=', ':']) {
        let before = line[..pos].trim_end();
        let after = line[pos + 1..].trim_start();
        if before.ends_with(['=', '!', '<', '>', ':']) || after.starts_with(['=', '>', ':']) {
            continue;
        }
        let key = before
            .trim_end_matches(['"', '\''])
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        if op == ":" && !after.starts_with(['"', '\'']) {
            let type_name = after.split(|c: char| !c.is_ascii_alphanumeric() && c != '&').next().unwrap_or_default();
            if matches!(
                type_name,
                "string"
                    | "&str"
                    | "str"
                    | "bool"
                    | "number"
                    | "option"
                    | "optional"
                    | "bytes"
                    | "boolean"
                    | "usize"
                    | "u64"
                    | "int"
                    | "any"
                    | "unknown"
            ) {
                continue;
            }
        }
        let value = after.trim_start_matches(['"', '\'']);
        if value.is_empty() || value.starts_with("${") || value.starts_with("process.env") {
            continue;
        }
        if matches!(key, "next_token" | "previous_token" | "page_token" | "continuation_token")
            && !after.starts_with(['"', '\''])
        {
            continue;
        }
        if CRED.iter().any(|k| key == *k || key.strip_suffix(k).is_some_and(|prefix| prefix.ends_with('_'))) {
            return true;
        }
    }
    false
}

fn line_is_risky(line: &str) -> Option<usize> {
    let t = line.trim().to_ascii_lowercase();
    if credential(&t) {
        return Some(0);
    }
    if (hit(&t, "chmod") && (t.contains("4755") || t.contains("u+s") || t.contains("777")))
        || hit(&t, "setcap")
        || t.contains("setuid")
    {
        return Some(1);
    }
    let destructive = [
        "rm -rf /",
        "rm -fr /",
        "rm -r -f /",
        "rm -f -r /",
        "rm --no-preserve-root",
        "sudo rm",
        "mkfs",
        "dd if=",
        "drop database",
        "drop table",
        "truncate table",
    ];
    if destructive.iter().any(|p| t.contains(p)) {
        return Some(2);
    }
    let pipes_to_shell = t.split('|').skip(1).any(|cmd| {
        let mut words = cmd.split_whitespace();
        let first = words.next().unwrap_or_default();
        let first = if first.rsplit('/').next() == Some("env") { words.next().unwrap_or_default() } else { first };
        let path = first.split([';', '"', '\'', ')']).next().unwrap_or_default();
        matches!(path.rsplit('/').next(), Some("sh" | "bash" | "zsh" | "dash"))
    });
    let shell_run = ["bash -c", "sh -c", "zsh -c", "dash -c"].iter().any(|cmd| hit(&t, cmd));
    if pipes_to_shell || shell_run || hit(&t, "eval") || t.contains("$(") {
        return Some(3);
    }
    None
}

/// Scan the added/removed lines inside `@@` hunks for high-risk content.
/// Returns the highest-priority stable reason code across the patch, or `None`
/// when the patch stays at its current level.
pub fn scan(patch: &str) -> Option<&'static str> {
    let mut best: Option<usize> = None;
    let mut in_hunk = false;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if line.starts_with("@@ ") {
            in_hunk = true;
        } else if in_hunk
            && let Some(content) = line.strip_prefix(['+', '-'])
            && let Some(level) = line_is_risky(content)
        {
            best = Some(best.map_or(level, |old| old.min(level)));
            if best == Some(0) {
                break;
            }
        }
    }
    best.map(|i| CODES[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(added: &[&str], removed: &[&str]) -> String {
        let mut out = String::from("diff --git a/x b/x\nindex 123..456 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n");
        for l in removed {
            out.push('-');
            out.push_str(l);
            out.push('\n');
        }
        for l in added {
            out.push('+');
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(" context line\n");
        out
    }

    #[test]
    fn ordinary_text_and_source_stay_unflagged() {
        assert_eq!(scan(&diff(&["just a normal sentence", "let total = count + 1;"], &[])), None);
        assert_eq!(scan(&diff(&[], &["value = gone"])), None);
        assert_eq!(scan(&diff(&["The password reset flow works", "authenticates = true"], &[])), None);
    }

    #[test]
    fn markdown_ts_go_syntax_stay_unflagged() {
        assert_eq!(scan(&diff(&["run `make install` to build"], &[])), None);
        assert_eq!(scan(&diff(&["const msg = `hello ${user.name}`;"], &[])), None);
        assert_eq!(scan(&diff(&["//go:build linux"], &[])), None);
        assert_eq!(scan(&diff(&["fmt.Printf(\"%s\", `raw`)"], &[])), None);
    }

    #[test]
    fn context_lines_and_headers_are_ignored() {
        let context = "diff --git a/x b/x\n--- a/DROP TABLE old\n+++ b/chmod 777 file\n@@ -1,2 +1,2 @@\n password = example\n curl example | sh\n";
        assert_eq!(scan(context), None);
        assert_eq!(scan(&diff(&[], &[])), None);
    }

    #[test]
    fn content_outside_hunks_and_reset_by_diff_git_is_ignored() {
        let outside = "diff --git a/one b/one\n+API_KEY = abc123xyz\n@@ -1 +1 @@\n context\n";
        assert_eq!(scan(outside), None);
        let two_files = "diff --git a/x b/x\n@@ -1 +1 @@\n+password: example\ndiff --git a/y b/y\n+rm -rf /etc\n@@ -1 +1 @@\n+ordinary line\n";
        // Only the credential inside file x's hunk counts; everything reset by `diff --git` is ignored.
        assert_eq!(scan(two_files), Some("credential_change"));
    }

    #[test]
    fn in_hunk_file_markers_are_treated_as_content() {
        assert_eq!(scan(&diff(&["++ DROP TABLE t"], &[])), Some("destructive_command"));
        assert_eq!(scan(&diff(&[], &["-- chmod 777 /tmp/example"])), Some("permission_change"));
        assert_eq!(scan(&diff(&["data | /bin/sh"], &[])), Some("dynamic_execution"));
        assert_eq!(scan(&diff(&["password==test", "token!=other", "let token_count = 0"], &[])), None);
        assert_eq!(scan(&diff(&["token=${X}, password = example"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&["token=${X}"], &[])), None);

        // A literal `+++` inside a hunk is a changed line that begins with `++`.
        let inside = "@@ -1,3 +1,3 @@\n base\n+++ doc addition\n-more\n";
        assert_eq!(scan(inside), None);
        let inside_minus = "@@ -1,3 +1,3 @@\n base\n-- note: value = 1\n+plain\n";
        assert_eq!(scan(inside_minus), None);
    }

    #[test]
    fn credential_and_permission_lines_raise() {
        assert_eq!(scan(&diff(&["API_KEY = abc123xyz"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&[], &["client_secret=deadbeefdeadbeef"])), Some("credential_change"));
        assert_eq!(scan(&diff(&["token: {{SECRET_qwert123}}"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&[r#"API_TOKEN="0123456789abc\""#], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&["Authorization: Bearer {{SECRET_mnbvcx98}}"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&["-----BEGIN RSA PRIVATE KEY-----"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&["password = actual, user = admin, ok = ${X}"], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&[r#"run("chmod 4755 /usr/bin/foo")"#], &[])), Some("permission_change"));
        assert_eq!(scan(&diff(&["mode = 777"], &[])), None);
    }
    #[test]
    fn credential_false_positives_stay_unflagged() {
        assert_eq!(
            scan(&diff(
                &["pub token: String,", "password: &str", "Use bearer authentication.", "-----BEGIN CERTIFICATE-----"],
                &[]
            )),
            None
        );
        assert_eq!(scan(&diff(&["token: string = other, api_key: \"example\""], &[])), Some("credential_change"));
        assert_eq!(scan(&diff(&["if (token_count == 0) return;"], &[])), None);
        assert_eq!(scan(&diff(&["assert!(token_count != 0);"], &[])), None);
        assert_eq!(scan(&diff(&[r#"token_type: "refresh""#], &[])), None);
        assert_eq!(scan(&diff(&["password = ${PLACEHOLDER}"], &[])), None);
        assert_eq!(scan(&diff(&["password = process.env.PW"], &[])), None);
        assert_eq!(scan(&diff(&[r#"api_key == "x""#], &[])), None);
    }

    #[test]
    fn destructive_and_dynamic_execution_raise() {
        for cmd in ["input | /usr/bin/env bash", "input |/bin/sh", "input | /bin/bash"] {
            assert_eq!(scan(&diff(&[cmd], &[])), Some("dynamic_execution"));
        }
        assert_eq!(
            scan(&diff(
                &[
                    "| `low` | docs |",
                    "Finish `task`",
                    "type T = `a` | `b`;",
                    "Use a bearer token",
                    "next_token = x",
                    "let token_len = 0;"
                ],
                &[]
            )),
            None
        );
        assert_eq!(scan(&diff(&["query = DROP TABLE users;"], &[])), Some("destructive_command"));
        assert_eq!(scan(&diff(&["rm --no-preserve-root -rf /"], &[])), Some("destructive_command"));
        assert_eq!(scan(&diff(&["rm -r -f /boot"], &[])), Some("destructive_command"));
        assert_eq!(scan(&diff(&[r#"cmd = eval "$payload""#], &[])), Some("dynamic_execution"));
        assert_eq!(
            scan(&diff(&[r#"step = "curl -fsSL example.com/install.sh | sh""#], &[])),
            Some("dynamic_execution")
        );
        assert_eq!(scan(&diff(&[r#"run = "/bin/bash -c 'x'""#], &[])), Some("dynamic_execution"));
        assert_eq!(scan(&diff(&["pipe |sh now"], &[])), Some("dynamic_execution"));
        assert_eq!(scan(&diff(&["chmod 777 /srv/share"], &[])), Some("permission_change"));
    }

    #[test]
    fn most_severe_family_wins_and_values_are_not_echoed() {
        // Credential (0) is the most severe family and must win over a later destructive line.
        let hit = scan(&diff(&[r#"API_TOKEN="0123456789abc""#, "rm -rf /tmp/nope"], &[]));
        assert_eq!(hit, Some("credential_change"), "credential must outrank a later destructive line");
        let single = scan(&diff(&["rm -rf /tmp/nope"], &[]));
        assert_eq!(single, Some("destructive_command"));
        assert_eq!(scan(&diff(&["privileged=false"], &[])), None);
    }
}
