//! Accurate CLI token, prompt-cache, context-window, and USD cost ledger for Pair Mode.
//!
//! Keeps provider-reported USD cost (`cost_usd`) strictly separate from deterministic catalog-rate
//! estimates (`estimated_cost_usd`), never fabricates prices for unknown/`fake` models, and parses
//! Claude Code, Codex, Gemini CLI, Pi/OpenCode, CodeBuddy, Qwen, and `agent-host` usage logs.

use super::types::PairTokenUsage;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, Seek, SeekFrom};
use std::path::Path;

/// Per-1M-token USD rate card: `(uncached_input, cache_read, cache_write, output)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelPricing {
    pub input_per_m: f64,
    pub cache_read_per_m: f64,
    pub cache_write_per_m: f64,
    pub output_per_m: f64,
    pub default_context_window: u64,
}

fn strip_routing_and_window(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_bracket = match trimmed.find('[') {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    let without_at = match without_bracket.find('@') {
        Some(idx) => &without_bracket[..idx],
        None => without_bracket,
    };
    let tail = without_at.rsplit('/').next().unwrap_or(without_at);
    tail.trim().to_ascii_lowercase()
}

pub(crate) fn parse_explicit_window_suffix(raw: &str) -> Option<u64> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("[1m]") || lower.contains("@1m") {
        return Some(1_000_000);
    }
    if lower.contains("[500k]") || lower.contains("@500k") {
        return Some(500_000);
    }
    if lower.contains("[200k]") || lower.contains("@200k") {
        return Some(200_000);
    }
    None
}

/// Looks up deterministic per-1M-token pricing for known commercial CLI models.
/// Returns `None` for unknown, custom, local, or `fake`/`mock` test models.
pub fn lookup_model_pricing(raw_model: &str) -> Option<ModelPricing> {
    let m = strip_routing_and_window(raw_model);
    if m.is_empty() || m.contains("fake") || m.contains("mock") || m.contains("test") {
        return None;
    }

    // Anthropic Claude family
    if m.contains("claude") || m.starts_with("opus") || m.starts_with("sonnet") || m.starts_with("haiku") {
        if m.contains("opus-4-5") || m.contains("opus-4-6") || m.contains("opus-4.5") || m.contains("opus-4.6") {
            return Some(ModelPricing {
                input_per_m: 5.0,
                cache_read_per_m: 0.50,
                cache_write_per_m: 6.25,
                output_per_m: 25.0,
                default_context_window: 200_000,
            });
        }
        if m.contains("opus") {
            return Some(ModelPricing {
                input_per_m: 15.0,
                cache_read_per_m: 1.50,
                cache_write_per_m: 18.75,
                output_per_m: 75.0,
                default_context_window: 200_000,
            });
        }
        if m.contains("haiku-4") || m.contains("haiku-4.5") {
            return Some(ModelPricing {
                input_per_m: 1.0,
                cache_read_per_m: 0.10,
                cache_write_per_m: 1.25,
                output_per_m: 5.0,
                default_context_window: 200_000,
            });
        }
        if m.contains("haiku") {
            return Some(ModelPricing {
                input_per_m: 0.80,
                cache_read_per_m: 0.08,
                cache_write_per_m: 1.00,
                output_per_m: 4.0,
                default_context_window: 200_000,
            });
        }
        // Sonnet 3.5 / 3.7 / 4 / 4.5 / 4.6
        if m.contains("sonnet") {
            return Some(ModelPricing {
                input_per_m: 3.0,
                cache_read_per_m: 0.30,
                cache_write_per_m: 3.75,
                output_per_m: 15.0,
                default_context_window: 200_000,
            });
        }
    }

    // OpenAI / Codex family
    if m.starts_with("gpt-5") || m.starts_with("gpt-6") || m.contains("codex") {
        if m.contains("nano") {
            return Some(ModelPricing {
                input_per_m: 0.05,
                cache_read_per_m: 0.005,
                cache_write_per_m: 0.05,
                output_per_m: 0.40,
                default_context_window: 272_000,
            });
        }
        if m.contains("mini") {
            return Some(ModelPricing {
                input_per_m: 0.25,
                cache_read_per_m: 0.025,
                cache_write_per_m: 0.25,
                output_per_m: 2.00,
                default_context_window: 272_000,
            });
        }
        return Some(ModelPricing {
            input_per_m: 1.25,
            cache_read_per_m: 0.125,
            cache_write_per_m: 1.25,
            output_per_m: 10.0,
            default_context_window: 272_000,
        });
    }
    if m.starts_with("gpt-4.1") {
        if m.contains("nano") {
            return Some(ModelPricing {
                input_per_m: 0.10,
                cache_read_per_m: 0.025,
                cache_write_per_m: 0.10,
                output_per_m: 0.40,
                default_context_window: 1_000_000,
            });
        }
        if m.contains("mini") {
            return Some(ModelPricing {
                input_per_m: 0.40,
                cache_read_per_m: 0.10,
                cache_write_per_m: 0.40,
                output_per_m: 1.60,
                default_context_window: 1_000_000,
            });
        }
        return Some(ModelPricing {
            input_per_m: 2.00,
            cache_read_per_m: 0.50,
            cache_write_per_m: 2.00,
            output_per_m: 8.00,
            default_context_window: 1_000_000,
        });
    }
    if m == "o3" || m.starts_with("o3-20") {
        return Some(ModelPricing {
            input_per_m: 2.00,
            cache_read_per_m: 0.50,
            cache_write_per_m: 2.00,
            output_per_m: 8.00,
            default_context_window: 200_000,
        });
    }
    if m.starts_with("o4-mini") || m.starts_with("o3-mini") {
        return Some(ModelPricing {
            input_per_m: 1.10,
            cache_read_per_m: 0.275,
            cache_write_per_m: 1.10,
            output_per_m: 4.40,
            default_context_window: 200_000,
        });
    }

    // Google Gemini family
    if m.contains("gemini") {
        if m.contains("flash") {
            return Some(ModelPricing {
                input_per_m: 0.30,
                cache_read_per_m: 0.03,
                cache_write_per_m: 0.30,
                output_per_m: 2.50,
                default_context_window: 1_000_000,
            });
        }
        if m.contains("pro") {
            return Some(ModelPricing {
                input_per_m: 1.25,
                cache_read_per_m: 0.125,
                cache_write_per_m: 1.25,
                output_per_m: 10.0,
                default_context_window: 1_000_000,
            });
        }
    }

    // DeepSeek / Grok / Qwen / GLM
    if m.contains("deepseek") {
        if m.contains("reasoner") || m.contains("r1") {
            return Some(ModelPricing {
                input_per_m: 0.55,
                cache_read_per_m: 0.14,
                cache_write_per_m: 0.55,
                output_per_m: 2.19,
                default_context_window: 128_000,
            });
        }
        return Some(ModelPricing {
            input_per_m: 0.27,
            cache_read_per_m: 0.07,
            cache_write_per_m: 0.27,
            output_per_m: 1.10,
            default_context_window: 128_000,
        });
    }
    if m.contains("grok") {
        if m.contains("fast") || m.contains("mini") || m.contains("code") {
            return Some(ModelPricing {
                input_per_m: 0.20,
                cache_read_per_m: 0.02,
                cache_write_per_m: 0.20,
                output_per_m: 1.50,
                default_context_window: 256_000,
            });
        }
        return Some(ModelPricing {
            input_per_m: 3.00,
            cache_read_per_m: 0.75,
            cache_write_per_m: 3.00,
            output_per_m: 15.0,
            default_context_window: 256_000,
        });
    }
    if m.contains("qwen") && (m.contains("coder") || m.contains("max") || m.contains("plus")) {
        return Some(ModelPricing {
            input_per_m: 1.00,
            cache_read_per_m: 0.20,
            cache_write_per_m: 1.00,
            output_per_m: 4.00,
            default_context_window: 128_000,
        });
    }
    if m.starts_with("glm-4") || m.starts_with("glm-5") {
        return Some(ModelPricing {
            input_per_m: 0.60,
            cache_read_per_m: 0.11,
            cache_write_per_m: 0.60,
            output_per_m: 2.20,
            default_context_window: 128_000,
        });
    }

    None
}

/// Computes deterministic USD cost from exact token components and a known model identifier.
/// Note: `cached_read_tokens` in [`PairTokenUsage`] stores `cache_read + cache_write` for backward
/// compatibility; `cache_write_tokens` records the `cache_write` subset so we price each accurately.
pub fn estimate_usage_cost_usd(usage: &PairTokenUsage, model_override: Option<&str>) -> Option<f64> {
    let model = usage.model.as_deref().or(model_override)?;
    let rates = lookup_model_pricing(model)?;
    if usage.input_tokens == 0 && usage.cached_read_tokens == 0 && usage.output_tokens == 0 {
        return None;
    }
    let cache_write = usage.cache_write_tokens.min(usage.cached_read_tokens);
    let cache_read_only = usage.cached_read_tokens.saturating_sub(cache_write);
    let usd = (usage.input_tokens as f64 * rates.input_per_m
        + cache_read_only as f64 * rates.cache_read_per_m
        + cache_write as f64 * rates.cache_write_per_m
        + usage.output_tokens as f64 * rates.output_per_m)
        / 1_000_000.0;
    (usd.is_finite() && usd > 0.0).then_some((usd * 1_000_000.0).round() / 1_000_000.0)
}

/// Attaches `model` (when missing) and fills `estimated_cost_usd` from [`estimate_usage_cost_usd`]
/// whenever `usage` has tokens and no `estimated_cost_usd` yet. Never mutates `cost_usd`.
pub fn populate_estimated_cost(usage: &mut PairTokenUsage, fallback_model: Option<&str>) {
    if usage.model.is_none()
        && let Some(m) = fallback_model.map(str::trim).filter(|s| !s.is_empty())
    {
        usage.model = Some(m.to_string());
    }
    if usage.estimated_cost_usd.is_none() {
        usage.estimated_cost_usd = estimate_usage_cost_usd(usage, fallback_model);
    }
}

fn positive_f64(v: Option<&Value>) -> Option<f64> {
    let n = v?.as_f64()?;
    (n.is_finite() && n > 0.0).then_some(n)
}

fn extract_explicit_cost_usd(v: &Value, msg: Option<&Value>, usage: Option<&Value>) -> Option<f64> {
    positive_f64(v.get("costUSD"))
        .or_else(|| positive_f64(v.get("costUsd")))
        .or_else(|| positive_f64(v.get("cost_usd")))
        .or_else(|| positive_f64(v.get("total_cost_usd")))
        .or_else(|| msg.and_then(|m| positive_f64(m.get("costUSD")).or_else(|| positive_f64(m.get("costUsd")))))
        .or_else(|| {
            usage.and_then(|u| {
                positive_f64(u.get("costUSD"))
                    .or_else(|| positive_f64(u.get("costUsd")))
                    .or_else(|| positive_f64(u.get("cost_usd")))
                    .or_else(|| positive_f64(u.get("cost")))
                    .or_else(|| positive_f64(u.pointer("/cost/total")))
            })
        })
}

/// Parses Gemini CLI multi-line session JSON (`~/.gemini/tmp/.../chats/session-*.json`) scoped
/// strictly to messages at/after `skip_entries` or `created_floor_ms`.
pub(crate) fn parse_gemini_session_usage(
    path: &Path,
    skip_entries: usize,
    created_floor_ms: u64,
) -> Option<PairTokenUsage> {
    let raw = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let msgs = v.get("messages")?.as_array()?;

    let mut input_sum = 0u64;
    let mut cached_sum = 0u64;
    let mut output_sum = 0u64;
    let mut last_ctx = 0u64;
    let mut last_model: Option<String> = None;
    let mut cost_sum = 0.0f64;
    let mut has_cost = false;

    for (idx, m) in msgs.iter().enumerate() {
        if let Some(model) = m.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            last_model = Some(model.to_string());
        }
        if skip_entries > 0 {
            if idx < skip_entries {
                continue;
            }
        } else if created_floor_ms > 0 {
            let ts = m.get("timestamp").and_then(Value::as_str).map(crate::pty_transcript::parse_ts_ms).unwrap_or(0);
            if ts > 0 && ts < created_floor_ms {
                continue;
            }
        }
        let Some(toks) = m.get("tokens").or_else(|| m.get("usage")) else {
            continue;
        };
        let raw_in = toks.get("input").or_else(|| toks.get("input_tokens")).and_then(Value::as_u64).unwrap_or(0);
        let cached = toks.get("cached").or_else(|| toks.get("cached_read_tokens")).and_then(Value::as_u64).unwrap_or(0);
        let out = toks.get("output").or_else(|| toks.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0)
            + toks.get("thoughts").and_then(Value::as_u64).unwrap_or(0);
        // Gemini `tokens.input` includes `tokens.cached`; store uncached input in `input_tokens`.
        let uncached = raw_in.saturating_sub(cached);
        if uncached == 0 && cached == 0 && out == 0 {
            continue;
        }
        input_sum = input_sum.saturating_add(uncached);
        cached_sum = cached_sum.saturating_add(cached);
        output_sum = output_sum.saturating_add(out);
        if raw_in > 0 {
            last_ctx = raw_in;
        }
        if let Some(c) = extract_explicit_cost_usd(m, None, Some(toks)) {
            cost_sum += c;
            has_cost = true;
        }
    }

    if input_sum == 0 && cached_sum == 0 && output_sum == 0 {
        return None;
    }
    let ctx_size = last_model
        .as_deref()
        .and_then(|m| {
            parse_explicit_window_suffix(m).or_else(|| lookup_model_pricing(m).map(|r| r.default_context_window))
        })
        .unwrap_or(0);
    let mut out = PairTokenUsage {
        input_tokens: input_sum,
        cached_read_tokens: cached_sum,
        cache_write_tokens: 0,
        output_tokens: output_sum,
        context_used: last_ctx,
        context_size: if last_ctx > 0 { ctx_size } else { 0 },
        delta_context_tokens: 0,
        cost_usd: has_cost.then_some(cost_sum),
        estimated_cost_usd: None,
        model: last_model,
    };
    populate_estimated_cost(&mut out, None);
    Some(out)
}

#[derive(Default, Clone, Copy)]
struct MsgSample {
    input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    cost: f64,
}

fn parse_usage_quad(u: &Value) -> (u64, u64, u64, u64) {
    // 1. Anthropic / Claude / CodeBuddy shape (`input_tokens` is already uncached).
    let claude_in = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let claude_cr = u.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let claude_cw = u.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let claude_out = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
    if claude_in > 0 || claude_cr > 0 || claude_cw > 0 || claude_out > 0 {
        return (claude_in, claude_cr, claude_cw, claude_out);
    }

    // 2. Pi / OpenCode shape (`input`, `output`, `cacheRead`, `cacheWrite`).
    let pi_in = u.get("input").and_then(Value::as_u64).unwrap_or(0);
    let pi_cr = u.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let pi_cw = u.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
    let pi_out = u.get("output").and_then(Value::as_u64).unwrap_or(0);
    if pi_in > 0 || pi_cr > 0 || pi_cw > 0 || pi_out > 0 {
        return (pi_in, pi_cr, pi_cw, pi_out);
    }

    // 3. OpenAI Chat Completions shape (`prompt_tokens` includes `prompt_tokens_details.cached_tokens`).
    let oai_prompt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
    let oai_cached = u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0);
    let oai_out = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
    if oai_prompt > 0 || oai_cached > 0 || oai_out > 0 {
        return (oai_prompt.saturating_sub(oai_cached), oai_cached, 0, oai_out);
    }

    (0, 0, 0, 0)
}

/// Parses JSONL (or Gemini `.json`) CLI session logs from `byte_offset` / `created_floor_ms` into
/// an exact [`PairTokenUsage`] ledger (tokens, cache read/write, context occupancy, model,
/// provider-reported `cost_usd`, and deterministic `estimated_cost_usd`).
pub(crate) fn parse_cli_turn_ledger(
    path: &Path,
    byte_offset: Option<u64>,
    skip_entries: usize,
    created_floor_ms: u64,
    allow_timeless: bool,
) -> PairTokenUsage {
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"))
        && let Some(gemini) = parse_gemini_session_usage(path, skip_entries, created_floor_ms)
    {
        return gemini;
    }

    let Ok(file) = std::fs::File::open(path) else {
        return PairTokenUsage::default();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut reader = std::io::BufReader::new(file);
    let using_offset = if let Some(off) = byte_offset
        && off <= len
    {
        if off == len {
            return PairTokenUsage::default();
        }
        reader.seek(SeekFrom::Start(off)).is_ok()
    } else {
        if len > 8 * 1024 * 1024 && reader.seek(SeekFrom::Start(len - 8 * 1024 * 1024)).is_ok() {
            let mut sink = String::new();
            let _ = reader.read_line(&mut sink);
        }
        false
    };

    let mut per_msg: BTreeMap<String, MsgSample> = BTreeMap::new();
    let mut anon = MsgSample::default();
    let mut codex_total: Option<u64> = None;
    let mut codex_sum = MsgSample::default();
    let mut result_turn_cost_sum = 0.0f64;
    let mut last_model: Option<String> = None;
    let mut last_ctx_used: u64 = 0;
    let mut explicit_ctx_window: Option<u64> = None;

    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };

        // Model / context-window metadata lines can precede the turn boundary; observe model if in range
        // or when scanning from start.
        if let Some(m) = v
            .pointer("/message/model")
            .or_else(|| v.pointer("/params/model"))
            .or_else(|| v.pointer("/payload/model"))
            .or_else(|| v.get("modelId"))
            .or_else(|| v.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            last_model = Some(m.to_string());
            if let Some(w) = parse_explicit_window_suffix(m) {
                explicit_ctx_window = Some(w);
            }
        }
        if v.pointer("/params/betas").and_then(Value::as_array).is_some_and(|arr| {
            arr.iter().filter_map(Value::as_str).any(|b| b.to_ascii_lowercase().starts_with("context-1m-"))
        }) {
            explicit_ctx_window = Some(1_000_000);
        }

        if !using_offset {
            let ts = match v.get("timestamp").or_else(|| v.get("created_at")) {
                Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
                Some(Value::String(s)) => crate::pty_transcript::parse_ts_ms(s),
                _ => 0,
            };
            if ts == 0 {
                if !allow_timeless {
                    continue;
                }
            } else if ts < created_floor_ms {
                continue;
            }
        }

        match v.get("type").and_then(Value::as_str) {
            Some("assistant" | "function_call" | "message") => {
                let msg = v.get("message");
                let usage_obj = msg.and_then(|m| m.get("usage")).or_else(|| v.get("usage"));
                let Some(u) = usage_obj else { continue };
                let (input, cr, cw, output) = parse_usage_quad(u);
                let explicit_cost = extract_explicit_cost_usd(&v, msg, Some(u)).unwrap_or(0.0);
                if input == 0 && cr == 0 && cw == 0 && output == 0 && explicit_cost == 0.0 {
                    continue;
                }
                let prompt_footprint = input.saturating_add(cr).saturating_add(cw);
                if prompt_footprint > 0 {
                    last_ctx_used = prompt_footprint;
                }
                let id_opt = msg.and_then(|m| m.get("id")).or_else(|| v.get("id")).and_then(Value::as_str);
                match id_opt {
                    Some(id) => {
                        let e = per_msg.entry(id.to_string()).or_default();
                        e.input = e.input.max(input);
                        e.cache_read = e.cache_read.max(cr);
                        e.cache_write = e.cache_write.max(cw);
                        e.output = e.output.max(output);
                        if explicit_cost > e.cost {
                            e.cost = explicit_cost;
                        }
                    }
                    None => {
                        anon.input = anon.input.saturating_add(input);
                        anon.cache_read = anon.cache_read.saturating_add(cr);
                        anon.cache_write = anon.cache_write.saturating_add(cw);
                        anon.output = anon.output.saturating_add(output);
                        anon.cost += explicit_cost;
                    }
                }
            }
            Some("result") => {
                // Claude Code `--output-format stream-json` / hook result record with per-turn `cost_usd` / `total_cost_usd`.
                if let Some(c) = positive_f64(v.get("cost_usd")).or_else(|| positive_f64(v.get("costUSD"))) {
                    result_turn_cost_sum += c;
                }
            }
            Some("event_msg") if v["payload"]["type"] == "token_count" => {
                let info = &v["payload"]["info"];
                let total = info["total_token_usage"]["total_tokens"]
                    .as_u64()
                    .or_else(|| v["payload"]["total_token_usage"]["total_tokens"].as_u64());
                if total.is_some() && total == codex_total {
                    continue;
                }
                codex_total = total;
                let last_u = &info["last_token_usage"];
                let inp = last_u["input_tokens"].as_u64().unwrap_or(0);
                let cr = last_u["cached_input_tokens"].as_u64().unwrap_or(0);
                let out = last_u["output_tokens"].as_u64().unwrap_or(0);
                codex_sum.input = codex_sum.input.saturating_add(inp);
                codex_sum.cache_read = codex_sum.cache_read.saturating_add(cr);
                codex_sum.output = codex_sum.output.saturating_add(out);
                if let Some(tot_turn) = last_u["total_tokens"].as_u64().filter(|&n| n > 0) {
                    last_ctx_used = tot_turn;
                } else if inp + cr > 0 {
                    last_ctx_used = inp + cr;
                }
                if let Some(win) = info["model_context_window"].as_u64().filter(|&n| n > 0) {
                    explicit_ctx_window = Some(win);
                }
                if let Some(c) = extract_explicit_cost_usd(&v["payload"], None, Some(last_u)) {
                    codex_sum.cost += c;
                }
            }
            _ => {}
        }
    }

    let mut sum = anon;
    for e in per_msg.values() {
        sum.input = sum.input.saturating_add(e.input);
        sum.cache_read = sum.cache_read.saturating_add(e.cache_read);
        sum.cache_write = sum.cache_write.saturating_add(e.cache_write);
        sum.output = sum.output.saturating_add(e.output);
        sum.cost += e.cost;
    }
    if sum.input == 0 && sum.cache_read == 0 && sum.cache_write == 0 && sum.output == 0 {
        sum = codex_sum;
    }
    let total_explicit_cost = if sum.cost > 0.0 { sum.cost } else { result_turn_cost_sum };
    let ctx_size = explicit_ctx_window
        .or_else(|| last_model.as_deref().and_then(|m| lookup_model_pricing(m).map(|r| r.default_context_window)))
        .unwrap_or(0);

    let mut usage = PairTokenUsage {
        input_tokens: sum.input,
        cached_read_tokens: sum.cache_read.saturating_add(sum.cache_write),
        cache_write_tokens: sum.cache_write,
        output_tokens: sum.output,
        context_used: last_ctx_used,
        context_size: if last_ctx_used > 0 { ctx_size } else { 0 },
        delta_context_tokens: 0,
        cost_usd: (total_explicit_cost > 0.0).then_some(total_explicit_cost),
        estimated_cost_usd: None,
        model: last_model,
    };
    populate_estimated_cost(&mut usage, None);
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_claude_cache_read_vs_cache_write_and_skips_fake_models() {
        // Claude Sonnet 4.5: $3/M input, $0.30/M cache_read, $3.75/M cache_write, $15/M output.
        // 100k uncached ($0.30) + 200k cache_read ($0.06) + 40k cache_write ($0.15) + 10k output ($0.15) = $0.66.
        let u = PairTokenUsage {
            input_tokens: 100_000,
            cached_read_tokens: 240_000,
            cache_write_tokens: 40_000,
            output_tokens: 10_000,
            model: Some("claude-sonnet-4-5".into()),
            ..Default::default()
        };
        let est = estimate_usage_cost_usd(&u, None).expect("known sonnet model should price");
        assert!((est - 0.66).abs() < 1e-6, "got {est}");

        // Fake/unknown models must never fabricate a price.
        let fake = PairTokenUsage {
            input_tokens: 100_000,
            output_tokens: 10_000,
            model: Some("fake-acp".into()),
            ..Default::default()
        };
        assert_eq!(estimate_usage_cost_usd(&fake, None), None);
    }

    #[test]
    fn parses_pi_opencode_explicit_cost_and_gemini_json_session() {
        let dir = std::env::temp_dir().join(format!("h2-cli-cost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let pi_path = dir.join("pi.jsonl");
        std::fs::write(
            &pi_path,
            concat!(
                r#"{"type":"model_change","modelId":"gpt-5.4"}"#,
                "\n",
                r#"{"type":"message","id":"m1","message":{"role":"assistant","model":"gpt-5.4","usage":{"input":1000,"output":200,"cacheRead":4000,"cacheWrite":0,"cost":{"total":0.00375}}}}"#,
                "\n",
            ),
        )
        .unwrap();
        let pi_u = parse_cli_turn_ledger(&pi_path, None, 0, 0, true);
        assert_eq!((pi_u.input_tokens, pi_u.cached_read_tokens, pi_u.output_tokens), (1000, 4000, 200));
        assert_eq!(pi_u.model.as_deref(), Some("gpt-5.4"));
        assert!((pi_u.cost_usd.unwrap() - 0.00375).abs() < 1e-8);
        assert!(pi_u.estimated_cost_usd.is_some());

        let gem_path = dir.join("session-1.json");
        std::fs::write(
            &gem_path,
            r#"{
                "sessionId": "g1",
                "messages": [
                    {"type":"user","timestamp":"2026-12-26T00:00:00Z","content":"hi"},
                    {"type":"gemini","timestamp":"2026-12-26T00:00:02Z","model":"gemini-2.5-pro","tokens":{"input":10000,"cached":6000,"output":1000,"thoughts":500},"content":"done"}
                ]
            }"#,
        )
        .unwrap();
        let gem_u = parse_cli_turn_ledger(&gem_path, None, 1, 0, true);
        assert_eq!(gem_u.input_tokens, 4000, "Gemini input_tokens should subtract cached");
        assert_eq!(gem_u.cached_read_tokens, 6000);
        assert_eq!(gem_u.output_tokens, 1500, "Gemini output_tokens should include thoughts");
        assert_eq!(gem_u.context_used, 10_000);
        assert_eq!(gem_u.context_size, 1_000_000);
        assert!(gem_u.estimated_cost_usd.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
