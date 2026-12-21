//! Native Mermaid rendering through Merman.
//!
//! Renders Mermaid definitions to standalone SVG JSON values for the desktop UI. The JSON shape
//! matches the legacy JavaScript Mermaid renderer (`mermaid_svg.js`) so mod callers can swap
//! implementations without changing their consumers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use merman::theme::{
    Appearance, BuiltinPreset, ResolvedTheme, ThemeCompiler, ThemeSelection, parse_css_color,
};
use merman::{OperationControl, Renderer};
use serde_json::{Map, Value, json};

const MAX_THEME_CACHE: usize = 32;
const MIN_DIMENSION: f64 = 16.0;
const DEFAULT_SCALE: f64 = 1.0;
const MIN_SCALE: f64 = 0.5;
const MAX_SCALE: f64 = 2.5;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const SANS_STACK: [&str; 7] = [
    "IBM Plex Sans",
    "Inter",
    "PingFang SC",
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "sans-serif",
];
const MONO_STACK: [&str; 5] = [
    "Lilex",
    "JetBrains Mono",
    "Consolas",
    "Noto Sans Mono CJK SC",
    "monospace",
];

static RENDERER: OnceLock<Renderer> = OnceLock::new();
static THEME_CACHE: OnceLock<Mutex<HashMap<String, Arc<ResolvedTheme>>>> = OnceLock::new();

fn renderer() -> &'static Renderer {
    RENDERER.get_or_init(Renderer::new)
}

struct Palette {
    dark: bool,
    background: String,
    surface: String,
    foreground: String,
    muted: String,
    border: String,
    accent: String,
}

struct NormalizedSvg {
    svg: String,
    base_width: f64,
    base_height: f64,
    width: u32,
    height: u32,
}

/// Renders a Mermaid definition to SVG and returns the UI-facing JSON contract.
///
/// Returns `{ ok, kind, label, width, height, baseWidth, baseHeight, svg, dataUrl }` on success,
/// and `{ ok: false, kind, label, error, width: 0, height: 0, svg: "", dataUrl: "" }` when the
/// source is empty, unsupported, or fails to render.
pub fn render_mermaid_value(source: &str, options: &Value) -> Value {
    let cleaned = strip_directives_and_comments(source);
    let lines: Vec<String> = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if lines.is_empty() {
        return failure(None, None, "Empty Mermaid diagram");
    }
    let Some(header) = diagram_header(&lines) else {
        return failure(None, None, "Empty Mermaid diagram");
    };
    let Some((kind, label)) = detect_kind(header) else {
        let snippet: String = header.chars().take(48).collect();
        return failure(
            None,
            None,
            &format!("Unsupported Mermaid diagram header: {snippet}"),
        );
    };

    let scale = scale_option(options);
    let theme = select_theme(options);
    let request = renderer().default_svg_request().with_native_theme(theme);

    let rendered = match renderer().render_svg_with(source, request, OperationControl::new()) {
        Ok(output) => output,
        Err(error) => return failure(Some(kind), Some(label), &error.to_string()),
    };
    let raw_svg = rendered.svg();

    match normalize_svg(raw_svg, scale) {
        Ok(normalized) => {
            let data_url = format!(
                "data:image/svg+xml,{}",
                encode_uri_component(&normalized.svg)
            );
            json!({
                "ok": true,
                "kind": kind,
                "label": label,
                "width": normalized.width,
                "height": normalized.height,
                "baseWidth": normalized.base_width,
                "baseHeight": normalized.base_height,
                "svg": normalized.svg,
                "dataUrl": data_url,
            })
        }
        Err(error) => failure(Some(kind), Some(label), &error),
    }
}

fn failure(kind: Option<&str>, label: Option<&str>, error: &str) -> Value {
    json!({
        "ok": false,
        "kind": kind,
        "label": label.unwrap_or("Mermaid"),
        "error": error,
        "width": 0,
        "height": 0,
        "svg": "",
        "dataUrl": "",
    })
}

fn scale_option(options: &Value) -> f64 {
    match options.get("scale").and_then(Value::as_f64) {
        Some(scale) if scale.is_finite() => scale.clamp(MIN_SCALE, MAX_SCALE),
        _ => DEFAULT_SCALE,
    }
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn css_color(candidate: Option<&str>, fallback: &str) -> String {
    candidate
        .and_then(parse_css_color)
        .map(|color| color.to_string())
        .unwrap_or_else(|| fallback.to_owned())
}

impl Palette {
    fn from_options(options: &Value) -> Self {
        let theme = options.get("theme").unwrap_or(&Value::Null);
        let text_view = theme.get("textView").unwrap_or(&Value::Null);
        let dark = theme
            .get("dark")
            .and_then(Value::as_bool)
            .or_else(|| text_view.get("dark").and_then(Value::as_bool))
            .unwrap_or(false);
        let (
            default_bg,
            default_surface,
            default_fg,
            default_muted,
            default_border,
            default_accent,
        ) = if dark {
            (
                "#0d1117", "#161b22", "#e6edf3", "#8b949e", "#30363d", "#58a6ff",
            )
        } else {
            (
                "#ffffff", "#f6f8fa", "#1f2328", "#656d76", "#d0d7de", "#0969da",
            )
        };
        Self {
            dark,
            background: css_color(
                string_field(theme, "background").or_else(|| string_field(text_view, "background")),
                default_bg,
            ),
            surface: css_color(string_field(theme, "surface"), default_surface),
            foreground: css_color(
                string_field(theme, "foreground").or_else(|| string_field(text_view, "foreground")),
                default_fg,
            ),
            muted: css_color(
                string_field(theme, "muted").or_else(|| string_field(text_view, "muted")),
                default_muted,
            ),
            border: css_color(
                string_field(theme, "border").or_else(|| string_field(text_view, "border")),
                default_border,
            ),
            accent: css_color(
                string_field(theme, "accent").or_else(|| string_field(text_view, "link")),
                default_accent,
            ),
        }
    }

    fn cache_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            self.dark,
            self.background,
            self.surface,
            self.foreground,
            self.muted,
            self.border,
            self.accent
        )
    }
}

fn select_theme(options: &Value) -> ThemeSelection {
    let palette = Palette::from_options(options);
    let appearance = if palette.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    let key = palette.cache_key();
    {
        let cache = lock_theme_cache();
        if let Some(compiled) = cache.get(&key) {
            return ThemeSelection::compiled(Arc::clone(compiled));
        }
    }

    let mut appearances = Map::new();
    appearances.insert(
        appearance.as_str().to_owned(),
        json!({
            "seed": {
                "canvas": palette.background,
                "surface": palette.surface,
                "ink": palette.foreground,
                "accent": palette.accent,
            },
            "roles": {
                "stroke.border": palette.border,
                "text.muted": palette.muted,
            },
        }),
    );
    let document = json!({
        "$schema": "https://merman.dev/schemas/theme-v2.schema.json",
        "schema_version": 2,
        "id": "herdr2-mermaid",
        "name": "Herdr2 Mermaid",
        "extends": "studio",
        "typography": {
            "sans": SANS_STACK,
            "mono": MONO_STACK,
        },
        "appearances": Value::Object(appearances),
    });
    let bytes = serde_json::to_vec(&document).unwrap_or_default();
    match ThemeCompiler::new().compile_json(&bytes, Some(appearance)) {
        Ok(compiled) => {
            let mut cache = lock_theme_cache();
            if cache.len() >= MAX_THEME_CACHE {
                cache.clear();
            }
            cache.insert(key, Arc::clone(&compiled));
            ThemeSelection::compiled(compiled)
        }
        Err(_) => ThemeSelection::preset(BuiltinPreset::Studio, Some(appearance)),
    }
}

fn lock_theme_cache() -> std::sync::MutexGuard<'static, HashMap<String, Arc<ResolvedTheme>>> {
    THEME_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn strip_directives_and_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut index = 0;
    let mut in_quote = false;
    while index < bytes.len() {
        if !in_quote && bytes[index] == b'%' && index + 1 < bytes.len() && bytes[index + 1] == b'%'
        {
            if index + 2 < bytes.len() && bytes[index + 2] == b'{' {
                if let Some(relative) = source[index + 3..].find("}%%") {
                    index = index + 3 + relative + 3;
                    continue;
                }
            }
            while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                index += 1;
            }
            continue;
        }
        let ch = source[index..].chars().next().unwrap_or('\u{fffd}');
        if ch == '\n' || ch == '\r' {
            in_quote = false;
            out.push(ch);
        } else {
            if ch == '"' {
                in_quote = !in_quote;
            }
            out.push(ch);
        }
        index += ch.len_utf8();
    }
    out
}

fn diagram_header(lines: &[String]) -> Option<&str> {
    if lines.first().map(String::as_str) == Some("---") {
        if let Some(end) = lines.iter().skip(1).position(|line| line == "---") {
            return lines.get(end + 2).map(String::as_str);
        }
        return None;
    }
    lines.first().map(String::as_str)
}

fn detect_kind(header: &str) -> Option<(&'static str, &'static str)> {
    let lower = header.to_ascii_lowercase();
    let token = lower
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(';');
    let found = match token {
        "flowchart" | "flowchart-elk" | "graph" => ("flowchart", "Flowchart"),
        "sequencediagram" => ("sequence", "Sequence"),
        "statediagram" | "statediagram-v2" => ("state", "State"),
        "classdiagram" | "classdiagram-v2" => ("class", "Class"),
        "erdiagram" => ("er", "ER Diagram"),
        "pie" => ("pie", "Pie"),
        "gantt" => ("gantt", "Gantt"),
        "mindmap" => ("mindmap", "Mindmap"),
        "gitgraph" => ("gitgraph", "Git Graph"),
        "timeline" => ("timeline", "Timeline"),
        "xychart" | "xychart-beta" => ("xychart", "XY Chart"),
        "quadrantchart" => ("quadrant", "Quadrant Chart"),
        "kanban" => ("kanban", "Kanban"),
        "requirementdiagram" => ("requirement", "Requirement"),
        "architecture-beta" | "architecture" => ("architecture", "Architecture"),
        "c4context" | "c4container" | "c4component" | "c4dynamic" | "c4deployment" => {
            ("c4", "C4 Diagram")
        }
        "block-beta" | "block" => ("block", "Block"),
        "packet" | "packet-beta" => ("packet", "Packet"),
        "sankey" | "sankey-beta" => ("sankey", "Sankey"),
        "journey" => ("journey", "Journey"),
        "radar-beta" | "radar" => ("radar", "Radar"),
        "treemap-beta" | "treemap" => ("treemap", "Treemap"),
        "venn-beta" | "venn" => ("venn", "Venn"),
        "zenuml" => ("zenuml", "ZenUML"),
        "swimlane-beta" | "swimlane" => ("swimlane", "Swimlane"),
        "ishikawa-beta" | "ishikawa" => ("ishikawa", "Ishikawa"),
        "eventmodeling" => ("eventmodeling", "Event Modeling"),
        "treeview-beta" | "treeview" => ("treeview", "Tree View"),
        "railroad" | "railroad-beta" | "railroad-ebnf-beta" | "railroad-abnf-beta"
        | "railroad-peg-beta" => ("railroad", "Railroad"),
        "wardley-beta" | "wardley" => ("wardley", "Wardley"),
        "cynefin-beta" | "cynefin" => ("cynefin", "Cynefin"),
        "usecase-beta" | "usecase" => ("usecase", "Use Case"),
        "agentflow" | "agentflow-beta" => ("agentflow", "Agent Flow"),
        "json" | "json-beta" | "yaml" | "yaml-beta" => ("json", "JSON"),
        "info" => ("info", "Info"),
        _ => return None,
    };
    Some(found)
}

fn ensure_safe_svg(svg: &str) -> Result<(), String> {
    let lower = svg.to_ascii_lowercase();
    if lower.contains("<foreignobject") {
        return Err("Rendered SVG contains unsupported foreignObject content".to_owned());
    }
    if has_file_href(&lower) {
        return Err("Rendered SVG references a local file URL".to_owned());
    }
    Ok(())
}

fn has_file_href(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut cursor = 0;
    while let Some(relative) = lower[cursor..].find("href") {
        let position = cursor + relative;
        let previous_ok = position == 0 || !bytes[position - 1].is_ascii_alphabetic();
        let mut probe = position + 4;
        while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
            probe += 1;
        }
        if previous_ok && probe < bytes.len() && bytes[probe] == b'=' {
            probe += 1;
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            if probe < bytes.len() && matches!(bytes[probe], b'"' | b'\'') {
                let quote = bytes[probe];
                probe += 1;
                let start = probe;
                while probe < bytes.len() && bytes[probe] != quote {
                    probe += 1;
                }
                if lower[start..probe].trim_start().starts_with("file:") {
                    return true;
                }
            } else {
                let start = probe;
                while probe < bytes.len()
                    && !bytes[probe].is_ascii_whitespace()
                    && bytes[probe] != b'>'
                {
                    probe += 1;
                }
                if lower[start..probe].trim_start().starts_with("file:") {
                    return true;
                }
            }
        }
        cursor = position + 4;
    }
    let mut cursor = 0;
    while let Some(relative) = lower[cursor..].find("url(") {
        let position = cursor + relative + 4;
        let probe = lower[position..]
            .trim_start_matches(|ch: char| ch.is_ascii_whitespace() || ch == '"' || ch == '\'');
        if probe.starts_with("file:") {
            return true;
        }
        cursor = position;
    }
    false
}

fn parse_attrs(input: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut attrs = Vec::new();
    let mut rest = input;
    loop {
        rest = rest.trim_start_matches(|ch: char| ch.is_ascii_whitespace() || ch == '/');
        if rest.is_empty() {
            break;
        }
        let name_end = rest
            .find(|ch: char| ch.is_ascii_whitespace() || ch == '=' || ch == '/')
            .unwrap_or(rest.len());
        if name_end == 0 {
            return Err("Invalid SVG: malformed root attribute".to_owned());
        }
        let name = rest[..name_end].to_owned();
        rest = &rest[name_end..];
        let after_name = rest.trim_start();
        if let Some(after_eq) = after_name.strip_prefix('=') {
            let mut value_rest = after_eq.trim_start();
            let value = if let Some(after_quote) = value_rest.strip_prefix('"') {
                let end = after_quote
                    .find('"')
                    .ok_or_else(|| "Invalid SVG: unterminated attribute quote".to_owned())?;
                let value = after_quote[..end].to_owned();
                value_rest = &after_quote[end + 1..];
                value
            } else if let Some(after_quote) = value_rest.strip_prefix('\'') {
                let end = after_quote
                    .find('\'')
                    .ok_or_else(|| "Invalid SVG: unterminated attribute quote".to_owned())?;
                let value = after_quote[..end].to_owned();
                value_rest = &after_quote[end + 1..];
                value
            } else {
                let end = value_rest
                    .find(|ch: char| ch.is_ascii_whitespace())
                    .unwrap_or(value_rest.len());
                let value = value_rest[..end].to_owned();
                value_rest = &value_rest[end..];
                value
            };
            attrs.push((name, Some(value)));
            rest = value_rest;
        } else {
            attrs.push((name, None));
            rest = after_name;
        }
    }
    Ok(attrs)
}

fn strip_max_width_style(style: &str) -> Option<String> {
    let kept: Vec<&str> = style
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter(|part| {
            let property = part.split(':').next().unwrap_or("").trim();
            !property.eq_ignore_ascii_case("max-width")
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join("; "))
    }
}

fn parse_view_box(value: &str) -> Option<(f64, f64)> {
    let mut numbers = Vec::new();
    for part in value.split(|ch: char| ch.is_ascii_whitespace() || ch == ',') {
        if part.is_empty() {
            continue;
        }
        numbers.push(part.parse::<f64>().ok()?);
    }
    if numbers.len() < 4 {
        return None;
    }
    let (width, height) = (numbers[2], numbers[3]);
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then_some((width, height))
}

fn parse_px_dimension(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    let numeric = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("PX"))
        .unwrap_or(trimmed)
        .trim();
    let parsed = numeric.parse::<f64>().ok()?;
    (parsed.is_finite() && parsed > 0.0).then_some(parsed)
}

fn normalize_svg(raw: &str, scale: f64) -> Result<NormalizedSvg, String> {
    ensure_safe_svg(raw)?;
    let mut text = raw.trim_start_matches('\u{feff}').trim_start();
    loop {
        if text.starts_with("<?xml") {
            let Some(end) = text.find("?>") else {
                return Err("Invalid SVG: unterminated XML declaration".to_owned());
            };
            text = text[end + 2..].trim_start();
        } else if text.starts_with("<!--") {
            let Some(end) = text.find("-->") else {
                return Err("Invalid SVG: unterminated comment".to_owned());
            };
            text = text[end + 3..].trim_start();
        } else {
            break;
        }
    }
    if !text.starts_with("<svg") {
        return Err("Mermaid renderer returned no SVG root".to_owned());
    }
    let after_root = &text[4..];
    match after_root.chars().next() {
        Some('>') => {}
        Some(ch) if ch.is_ascii_whitespace() => {}
        _ => return Err("Mermaid renderer returned no SVG root".to_owned()),
    }
    let mut quote: Option<char> = None;
    let mut tag_end = None;
    for (index, ch) in after_root.char_indices() {
        match quote {
            Some(active) if ch == active => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => {
                tag_end = Some(index);
                break;
            }
            None => {}
        }
    }
    let tag_end = tag_end.ok_or_else(|| "Invalid SVG: unterminated <svg> tag".to_owned())?;
    let inner = &after_root[..tag_end];
    let body = &after_root[tag_end + 1..];
    let self_closing = inner.trim_end().ends_with('/');
    let inner = if self_closing {
        inner.trim_end().trim_end_matches('/')
    } else {
        inner
    };
    let attrs = parse_attrs(inner)?;

    let view_box = attrs
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("viewBox"))
        .and_then(|(_, value)| value.as_deref())
        .and_then(parse_view_box);
    let (base_width, base_height) = if let Some(dimensions) = view_box {
        dimensions
    } else {
        let width = attrs
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("width"))
            .and_then(|(_, value)| value.as_deref())
            .and_then(parse_px_dimension);
        let height = attrs
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("height"))
            .and_then(|(_, value)| value.as_deref())
            .and_then(parse_px_dimension);
        match (width, height) {
            (Some(width), Some(height)) => (width, height),
            _ => return Err("Rendered SVG has no usable dimensions".to_owned()),
        }
    };
    let scaled_width = ((base_width * scale).round()).max(MIN_DIMENSION);
    let scaled_height = ((base_height * scale).round()).max(MIN_DIMENSION);
    if scaled_width > f64::from(u32::MAX) || scaled_height > f64::from(u32::MAX) {
        return Err("Rendered SVG dimensions are out of range".to_owned());
    }
    let width = scaled_width as u32;
    let height = scaled_height as u32;

    let mut normalized_attrs: Vec<(String, Option<String>)> = Vec::with_capacity(attrs.len() + 3);
    let mut has_xmlns = false;
    for (name, value) in attrs {
        if name.eq_ignore_ascii_case("width") || name.eq_ignore_ascii_case("height") {
            continue;
        }
        if name.eq_ignore_ascii_case("style") {
            if let Some(cleaned) = value.as_deref().and_then(strip_max_width_style) {
                normalized_attrs.push((name, Some(cleaned)));
            }
            continue;
        }
        if name.eq_ignore_ascii_case("xmlns") {
            has_xmlns = true;
            normalized_attrs.push(("xmlns".to_owned(), Some(SVG_NAMESPACE.to_owned())));
            continue;
        }
        normalized_attrs.push((name, value));
    }
    if !has_xmlns {
        normalized_attrs.insert(0, ("xmlns".to_owned(), Some(SVG_NAMESPACE.to_owned())));
    }
    normalized_attrs.push(("width".to_owned(), Some(width.to_string())));
    normalized_attrs.push(("height".to_owned(), Some(height.to_string())));

    let mut svg = String::with_capacity(text.len() + 32);
    svg.push_str("<svg");
    for (name, value) in &normalized_attrs {
        svg.push(' ');
        svg.push_str(name);
        if let Some(value) = value {
            svg.push_str("=\"");
            for ch in value.chars() {
                if ch == '"' {
                    svg.push_str("&quot;");
                } else {
                    svg.push(ch);
                }
            }
            svg.push('"');
        }
    }
    svg.push('>');
    svg.push_str(body);
    if self_closing && body.trim().is_empty() {
        svg.push_str("</svg>");
    }

    Ok(NormalizedSvg {
        svg,
        base_width,
        base_height,
        width,
        height,
    })
}

fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 2);
    for &byte in input.as_bytes() {
        let safe =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*');
        if safe {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_RAW: &[char] = &[' ', '"', '\'', '(', ')', '\\', '#'];

    fn assert_clean_data_url(value: &Value) {
        let data_url = value["dataUrl"].as_str().expect("dataUrl string");
        assert!(data_url.starts_with("data:image/svg+xml,"));
        let encoded = &data_url["data:image/svg+xml,".len()..];
        for forbidden in NO_RAW {
            assert!(
                !encoded.contains(*forbidden),
                "dataUrl contains raw {forbidden:?}: {encoded}"
            );
        }
    }

    fn assert_success(value: &Value, kind: &str, label: &str) {
        assert_eq!(value["ok"], true, "expected ok: {value}");
        assert_eq!(value["kind"], kind);
        assert_eq!(value["label"], label);
        let svg = value["svg"].as_str().expect("svg string");
        assert!(
            svg.starts_with("<svg "),
            "svg root: {}",
            &svg[..svg.len().min(80)]
        );
        assert!(svg.contains("xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(!svg.to_ascii_lowercase().contains("<foreignobject"));
        assert_clean_data_url(value);
    }

    #[test]
    fn renders_all_classic_diagram_kinds() {
        let cases: [(&str, &str, &str); 11] = [
            (
                "flowchart",
                "Flowchart",
                "flowchart TD\n  A[Start] --> B[End]",
            ),
            (
                "sequence",
                "Sequence",
                "sequenceDiagram\n  participant A as API\n  participant B as UI\n  A->>B: Hello",
            ),
            (
                "state",
                "State",
                "stateDiagram-v2\n  [*] --> Idle\n  Idle --> [*]",
            ),
            (
                "class",
                "Class",
                "classDiagram\n  class Animal\n  Animal : +String name",
            ),
            (
                "er",
                "ER Diagram",
                "erDiagram\n  CUSTOMER ||--o{ ORDER : places",
            ),
            (
                "pie",
                "Pie",
                "pie title Pets\n  \"Dogs\" : 386\n  \"Cats\" : 85",
            ),
            (
                "gantt",
                "Gantt",
                "gantt\n  title Plan\n  section Build\n  Task :a1, 2024-01-01, 30d",
            ),
            (
                "mindmap",
                "Mindmap",
                "mindmap\n  root((Mind))\n    Branch A",
            ),
            (
                "gitgraph",
                "Git Graph",
                "gitGraph\n  commit\n  branch dev\n  commit\n  checkout main\n  merge dev",
            ),
            (
                "timeline",
                "Timeline",
                "timeline\n  title History\n  2020 : Event A",
            ),
            (
                "xychart",
                "XY Chart",
                "xychart-beta\n  title \"Sales\"\n  x-axis [Jan, Feb]\n  y-axis \"Amount\" 0 --> 100\n  bar [30, 55]",
            ),
        ];
        let options = json!({"theme": {"dark": false}, "scale": 1.0});
        for (kind, label, source) in cases {
            let value = render_mermaid_value(source, &options);
            assert_success(&value, kind, label);
            assert!(value["width"].as_u64().unwrap() > 0);
            assert!(value["height"].as_u64().unwrap() > 0);
            let svg = value["svg"].as_str().unwrap();
            assert!(svg.contains(&format!("width=\"{}\"", value["width"])));
            assert!(svg.contains(&format!("height=\"{}\"", value["height"])));
        }
    }

    #[test]
    fn renders_additional_merman_diagram_families() {
        let options = json!({"theme": {"dark": true}});
        let quadrant = render_mermaid_value(
            "quadrantChart\n  title Reach\n  x-axis Low --> High\n  y-axis Low --> High\n  quadrant-1 Expand\n  Campaign A: [0.3, 0.6]",
            &options,
        );
        assert_success(&quadrant, "quadrant", "Quadrant Chart");

        let kanban = render_mermaid_value(
            "kanban\n  title Workflow\n  column Todo\n    task1[Task 1]",
            &options,
        );
        assert_success(&kanban, "kanban", "Kanban");
    }

    #[test]
    fn renders_chinese_flowchart_with_subgraphs_and_back_edges() {
        let source = "flowchart TD\n  A[开始] --> B{检查}\n  B -->|通过| C[发布]\n  B -->|失败| A\n  subgraph 流程\n    C --> D[结束]\n  end";
        let value = render_mermaid_value(source, &json!({"theme": {"dark": true}}));
        assert_success(&value, "flowchart", "Flowchart");
        let svg = value["svg"].as_str().unwrap();
        assert!(svg.contains("开始") || svg.contains("&#x5f00;&#x59cb;") || svg.contains("流程"));
        assert!(value["width"].as_u64().unwrap() > value["height"].as_u64().unwrap() / 4);
    }

    #[test]
    fn applies_dark_light_and_nested_text_view_themes() {
        let source = "flowchart LR\n  A --> B";
        let flat_dark = json!({
            "dark": true,
            "background": "#0d1117",
            "surface": "#161b22",
            "foreground": "#e6edf3",
            "muted": "#8b949e",
            "border": "#30363d",
            "accent": "#58a6ff"
        });
        let nested_dark = json!({
            "textView": {
                "dark": true,
                "background": "#0d1117",
                "foreground": "#e6edf3",
                "muted": "#8b949e",
                "border": "#30363d",
                "link": "#58a6ff"
            }
        });
        let light = json!({"dark": false});
        let dark_value = render_mermaid_value(source, &json!({"theme": flat_dark}));
        let nested_value = render_mermaid_value(source, &json!({"theme": nested_dark}));
        let light_value = render_mermaid_value(source, &json!({"theme": light}));
        assert_success(&dark_value, "flowchart", "Flowchart");
        assert_success(&nested_value, "flowchart", "Flowchart");
        assert_success(&light_value, "flowchart", "Flowchart");
        assert_eq!(dark_value["svg"], nested_value["svg"]);
        assert_ne!(dark_value["svg"], light_value["svg"]);

        // Invalid CSS colors are ignored rather than failing the render.
        let invalid = render_mermaid_value(
            source,
            &json!({"theme": {"dark": true, "background": "not-a-color", "accent": "rgb(1, 2, 3)"}}),
        );
        assert_success(&invalid, "flowchart", "Flowchart");
    }

    #[test]
    fn scales_explicit_dimensions_and_clamps_scale() {
        let source = "flowchart LR\n  A --> B --> C";
        let base = render_mermaid_value(source, &json!({"scale": 1.0}));
        let zoomed = render_mermaid_value(source, &json!({"scale": 2.0}));
        let half = render_mermaid_value(source, &json!({"scale": 0.5}));
        let clamped_high = render_mermaid_value(source, &json!({"scale": 10.0}));
        let clamped_low = render_mermaid_value(source, &json!({"scale": 0.01}));

        assert_success(&base, "flowchart", "Flowchart");
        let base_width = base["baseWidth"].as_f64().unwrap();
        let base_height = base["baseHeight"].as_f64().unwrap();
        assert_eq!(base["width"], base_width.round() as u64);
        assert_eq!(base["height"], base_height.round() as u64);

        for (value, scale) in [
            (&zoomed, 2.0_f64),
            (&half, 0.5_f64),
            (&clamped_high, 2.5_f64),
            (&clamped_low, 0.5_f64),
        ] {
            assert_success(value, "flowchart", "Flowchart");
            let expected_width = ((base_width * scale).round()).max(MIN_DIMENSION) as u64;
            let expected_height = ((base_height * scale).round()).max(MIN_DIMENSION) as u64;
            assert_eq!(value["width"], expected_width, "scale {scale}");
            assert_eq!(value["height"], expected_height, "scale {scale}");
            let svg = value["svg"].as_str().unwrap();
            assert!(svg.contains(&format!("width=\"{expected_width}\"")));
            assert!(svg.contains(&format!("height=\"{expected_height}\"")));
            assert!(svg.contains("viewBox="));
        }
        assert!(!base["svg"].as_str().unwrap().contains("width=\"100%\""));
    }

    #[test]
    fn reports_empty_unsupported_and_invalid_inputs() {
        let options = json!({"theme": {"dark": true}});
        for source in ["", "   \n\t", "%% just a comment\n"] {
            let value = render_mermaid_value(source, &options);
            assert_eq!(value["ok"], false);
            assert!(value["kind"].is_null());
            assert_eq!(value["label"], "Mermaid");
            assert_eq!(value["error"], "Empty Mermaid diagram");
            assert_eq!(value["width"], 0);
            assert_eq!(value["height"], 0);
            assert_eq!(value["svg"], "");
            assert_eq!(value["dataUrl"], "");
        }

        let unsupported = render_mermaid_value("unsupportedDiagramType\n  X --> Y", &options);
        assert_eq!(unsupported["ok"], false);
        assert!(unsupported["kind"].is_null());
        assert_eq!(unsupported["label"], "Mermaid");
        assert!(
            unsupported["error"]
                .as_str()
                .unwrap()
                .contains("Unsupported Mermaid diagram header")
        );
        assert!(
            unsupported["error"]
                .as_str()
                .unwrap()
                .contains("unsupportedDiagramType")
        );
        assert_eq!(unsupported["width"], 0);
        assert_eq!(unsupported["svg"], "");
    }

    #[test]
    fn normalizes_svg_root_dimensions_and_style() {
        let raw = r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%" viewBox="0 0 200 100" style="max-width: 200px;"><g/></svg>"#;
        let normalized = normalize_svg(raw, 2.0).expect("normalized svg");
        assert!(normalized.svg.starts_with("<svg "));
        assert_eq!(normalized.base_width, 200.0);
        assert_eq!(normalized.base_height, 100.0);
        assert_eq!(normalized.width, 400);
        assert_eq!(normalized.height, 200);
        assert!(
            normalized
                .svg
                .contains("xmlns=\"http://www.w3.org/2000/svg\"")
        );
        assert!(normalized.svg.contains("width=\"400\""));
        assert!(normalized.svg.contains("height=\"200\""));
        assert!(normalized.svg.contains("viewBox=\"0 0 200 100\""));
        assert!(!normalized.svg.contains("max-width"));
        assert!(!normalized.svg.contains("width=\"100%\""));

        let fallback = normalize_svg(
            r#"<svg width="120px" height="80px" style="color: red; max-width: 90%;"><g/></svg>"#,
            0.5,
        )
        .expect("fallback dimensions");
        assert_eq!(fallback.base_width, 120.0);
        assert_eq!(fallback.base_height, 80.0);
        assert_eq!(fallback.width, 60);
        assert_eq!(fallback.height, 40);
        assert!(fallback.svg.contains("style=\"color: red\""));
        assert!(!fallback.svg.contains("max-width"));
    }

    #[test]
    fn rejects_unsafe_svg_content() {
        let foreign = r#"<svg viewBox="0 0 10 10"><foreignObject width="10" height="10"></foreignObject></svg>"#;
        assert!(normalize_svg(foreign, 1.0).is_err());

        let file_href = r#"<svg viewBox="0 0 10 10"><image href="file:///etc/passwd"/></svg>"#;
        assert!(normalize_svg(file_href, 1.0).is_err());

        let xlink_file =
            r#"<svg viewBox="0 0 10 10"><use xlink:href="file:///tmp/a.svg#x"/></svg>"#;
        assert!(normalize_svg(xlink_file, 1.0).is_err());

        let css_file =
            r#"<svg viewBox="0 0 10 10"><rect style="fill: url(file:///tmp/a.svg#x)"/></svg>"#;
        assert!(normalize_svg(css_file, 1.0).is_err());

        let safe_href = r#"<svg viewBox="0 0 10 10"><a href="https://example.com/profile:1"><text>x</text></a></svg>"#;
        assert!(normalize_svg(safe_href, 1.0).is_ok());
    }

    #[test]
    fn data_url_matches_encode_uri_component() {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><text a='b'>(c) \\ # %</text></svg>";
        let encoded = encode_uri_component(svg);
        assert_eq!(
            encoded,
            "%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%3E%3Ctext%20a%3D%27b%27%3E%28c%29%20%5C%20%23%20%25%3C%2Ftext%3E%3C%2Fsvg%3E"
        );
        for forbidden in NO_RAW {
            assert!(!encoded.contains(*forbidden));
        }
    }

    #[test]
    fn keeps_theme_cache_bounded() {
        let source = "flowchart LR\n  A --> B";
        for index in 0..40 {
            let color = format!("#{:02x}{:02x}{:02x}", index * 5, 100, 200);
            let value =
                render_mermaid_value(source, &json!({"theme": {"dark": true, "accent": color}}));
            assert_eq!(value["ok"], true, "theme {index}: {value}");
        }
        let cache = lock_theme_cache();
        assert!(cache.len() <= MAX_THEME_CACHE);
    }
}
