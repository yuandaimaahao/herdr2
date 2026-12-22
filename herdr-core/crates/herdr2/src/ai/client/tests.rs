use super::*;

#[test]
fn parses_all_major_provider_cache_token_fields() {
    let openai =
        json!({"usage":{"prompt_tokens":1500,"completion_tokens":40,"prompt_tokens_details":{"cached_tokens":1200}}});
    assert_eq!(parse_usage_tokens(&openai), (1500, 40, 1200));

    let deepseek = json!({"usage":{"prompt_tokens":1500,"completion_tokens":40,"prompt_cache_hit_tokens":1100}});
    assert_eq!(parse_usage_tokens(&deepseek), (1500, 40, 1100));

    let anthropic = json!({"usage":{"input_tokens":1600,"output_tokens":32,"cache_read_input_tokens":1280}});
    assert_eq!(parse_usage_tokens(&anthropic), (1600, 32, 1280));

    // Native Anthropic separated cache accounting (input_tokens excludes cache_creation + cache_read).
    let anthropic_native_create = json!({
        "usage": {
            "input_tokens": 30,
            "cache_creation_input_tokens": 1500,
            "cache_read_input_tokens": 0,
            "output_tokens": 45
        }
    });
    assert_eq!(parse_usage_tokens(&anthropic_native_create), (1530, 45, 0));

    let anthropic_native_hit = json!({
        "usage": {
            "input_tokens": 30,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 1500,
            "output_tokens": 45
        }
    });
    assert_eq!(parse_usage_tokens(&anthropic_native_hit), (1530, 45, 1500));
}

#[test]
fn infers_protocols_endpoints_and_builds_anthropic_payloads() {
    assert_eq!(infer_preferred_protocol("https://api.anthropic.com", None), AiProtocol::Anthropic);
    assert_eq!(infer_preferred_protocol("https://api.deepseek.com/anthropic", None), AiProtocol::Anthropic);
    assert_eq!(infer_preferred_protocol("https://relay.example.com/claude/v1", None), AiProtocol::Anthropic);
    assert_eq!(infer_preferred_protocol("https://relay.example.com/v1/messages", None), AiProtocol::Anthropic);
    assert_eq!(
        infer_preferred_protocol("https://relay.example.com/v1", Some("sk-ant-api03-secret")),
        AiProtocol::Anthropic
    );
    assert_eq!(infer_preferred_protocol("https://api.deepseek.com/v1", Some("sk-123")), AiProtocol::Openai);
    assert_eq!(
        infer_preferred_protocol("https://relay.example.com/v1/chat/completions", Some("sk-ant-123")),
        AiProtocol::Openai
    );

    assert_eq!(
        anthropic_messages_endpoints("https://api.anthropic.com"),
        vec!["https://api.anthropic.com/v1/messages", "https://api.anthropic.com/messages"]
    );
    assert_eq!(
        anthropic_messages_endpoints("https://api.anthropic.com/v1"),
        vec!["https://api.anthropic.com/v1/messages"]
    );
    assert_eq!(
        anthropic_messages_endpoints("https://api.anthropic.com/v1/messages"),
        vec!["https://api.anthropic.com/v1/messages"]
    );
    assert_eq!(models_endpoints("https://api.anthropic.com/v1/messages"), vec!["https://api.anthropic.com/v1/models"]);

    let caps = EndpointCapabilities::default_for_url("https://relay.example.com/v1");
    let msgs = vec![
        ChatMessage::system("sys rule"),
        ChatMessage::user("seed"),
        ChatMessage::assistant("{\"ack\":true}"),
        ChatMessage::user("actual turn"),
    ];
    let cands =
        build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, "auto", 0.1, Some("h2:cp:v1"), caps);
    assert_eq!(cands.len(), 3);
    let first: Value = serde_json::from_str(&cands[0].body).unwrap();
    assert_eq!(first["model"], "claude-sonnet-4-6");
    assert_eq!(first["max_tokens"], 256);
    assert_eq!(first["system"][0]["text"], "sys rule");
    assert_eq!(first["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(first["messages"].as_array().unwrap().len(), 3);
    assert_eq!(first["messages"][1]["role"], "assistant");
    assert_eq!(first["messages"][1]["content"][0]["cache_control"]["type"], "ephemeral");
    assert!(first.get("reasoning_effort").is_none());
    assert!(first.get("response_format").is_none());

    // Fallback strips cache_control and uses plain string system/messages.
    let second: Value = serde_json::from_str(&cands[1].body).unwrap();
    assert_eq!(second["system"], "sys rule");
    assert_eq!(second["messages"][1]["content"], "{\"ack\":true}");
    assert!(second.get("temperature").is_some());

    // Minimal fallback omits temperature as well.
    let third: Value = serde_json::from_str(&cands[2].body).unwrap();
    assert!(third.get("temperature").is_none());

    // Anthropic response parsing ignores thinking blocks and maps stop_reason=max_tokens -> length.
    let resp = json!({
        "type": "message",
        "content": [
            {"type": "thinking", "thinking": "internal"},
            {"type": "text", "text": "{\"ok\":"},
            {"type": "text", "text": "true}"}
        ],
        "stop_reason": "max_tokens"
    });
    assert!(is_valid_protocol_response(&resp, AiProtocol::Anthropic));
    assert!(!is_valid_protocol_response(&resp, AiProtocol::Openai));
    assert_eq!(extract_response_content(&resp, AiProtocol::Anthropic), ("{\"ok\":true}".into(), "length".into()));
}

#[test]
fn anthropic_payload_maps_effort_and_falls_back_when_rejected() {
    let msgs = vec![ChatMessage::system("sys"), ChatMessage::user("hi")];
    let caps = EndpointCapabilities::default_for_url("https://api.anthropic.com");
    for (effort, expected) in [("low", "low"), ("medium", "medium"), ("high", "high")] {
        let cands =
            build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, effort, 0.2, Some("h2:cp:v1"), caps);
        let first: Value = serde_json::from_str(&cands[0].body).unwrap();
        assert_eq!(first["output_config"]["effort"], expected);
        assert!(first.get("thinking").is_none());
        assert!(first.get("reasoning_effort").is_none());
    }

    let cands =
        build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, "none", 0.2, Some("h2:cp:v1"), caps);
    let first: Value = serde_json::from_str(&cands[0].body).unwrap();
    assert_eq!(first["thinking"]["type"], "disabled");
    assert!(first.get("output_config").is_none());

    let cands =
        build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, "auto", 0.2, Some("h2:cp:v1"), caps);
    let first: Value = serde_json::from_str(&cands[0].body).unwrap();
    assert!(first.get("output_config").is_none());
    assert!(first.get("thinking").is_none());

    // Rejecting output_config remembers the capability and stops sending it.
    let mut caps_no_effort = caps;
    let cands =
        build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, "high", 0.2, Some("h2:cp:v1"), caps);
    refine_capabilities_from_error_for_protocol(
        &mut caps_no_effort,
        AiProtocol::Anthropic,
        &cands[0],
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"output_config: Extra inputs are not permitted"}}"#,
    );
    assert!(!caps_no_effort.supports_anthropic_effort);
    assert!(caps_no_effort.supports_anthropic_thinking);
    let cands = build_anthropic_payload_candidates(
        "claude-sonnet-4-6",
        &msgs,
        256,
        "high",
        0.2,
        Some("h2:cp:v1"),
        caps_no_effort,
    );
    let first: Value = serde_json::from_str(&cands[0].body).unwrap();
    assert!(first.get("output_config").is_none());

    // Rejecting `thinking: {type: disabled}` is remembered separately.
    let mut caps_no_thinking = caps;
    let cands =
        build_anthropic_payload_candidates("claude-sonnet-4-6", &msgs, 256, "none", 0.2, Some("h2:cp:v1"), caps);
    refine_capabilities_from_error_for_protocol(
        &mut caps_no_thinking,
        AiProtocol::Anthropic,
        &cands[0],
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"thinking: Extra inputs are not permitted"}}"#,
    );
    assert!(!caps_no_thinking.supports_anthropic_thinking);
    assert!(caps_no_thinking.supports_anthropic_effort);
    let cands = build_anthropic_payload_candidates(
        "claude-sonnet-4-6",
        &msgs,
        256,
        "none",
        0.2,
        Some("h2:cp:v1"),
        caps_no_thinking,
    );
    let first: Value = serde_json::from_str(&cands[0].body).unwrap();
    assert!(first.get("thinking").is_none());
}

#[test]
fn capability_memory_strips_rejected_prompt_cache_key_and_json_format() {
    let mut caps = EndpointCapabilities::default_for_url("https://api.deepseek.com");
    assert!(caps.supports_prompt_cache_key);
    assert!(caps.supports_json_object);
    assert!(!caps.supports_num_ctx);
    let cands = build_chat_payload_candidates(
        "deepseek-chat",
        &[ChatMessage::system("sys"), ChatMessage::user("hi")],
        64,
        "none",
        Some(32768),
        0.0,
        Some("h2:cp:v1"),
        true,
        caps,
    );
    assert!(cands[0].used_cache_key);
    assert!(cands[0].used_json_object);
    refine_capabilities_from_error(&mut caps, &cands[0], "unknown field prompt_cache_key");
    assert!(!caps.supports_prompt_cache_key);
    let cands2 = build_chat_payload_candidates(
        "deepseek-chat",
        &[ChatMessage::system("sys"), ChatMessage::user("hi")],
        64,
        "none",
        Some(32768),
        0.0,
        Some("h2:cp:v1"),
        true,
        caps,
    );
    assert!(!cands2[0].used_cache_key);
    assert!(cands2[0].used_json_object);
}

#[test]
fn kv_cache_auto_degrades_after_five_uncached_large_prefix_calls() {
    let mut caps = EndpointCapabilities::default_for_url("https://proxy.example.com/v1");
    assert!(caps.prompt_cache_effective);
    for _ in 0..4 {
        caps.record_shared_prefix_usage(1800, 0);
        assert!(caps.prompt_cache_effective);
    }
    caps.record_shared_prefix_usage(1800, 0);
    assert!(!caps.prompt_cache_effective);
    // Any subsequent cache hit restores effectiveness immediately.
    caps.record_shared_prefix_usage(1800, 1200);
    assert!(caps.prompt_cache_effective);
    assert_eq!(caps.prefix_probes_without_cache, 0);
}

#[test]
fn all_model_ids_parses_openai_and_models_shapes() {
    let openai = r#"{"object":"list","data":[{"id":"gpt-4o-mini"},{"id":"deepseek-chat"},{"id":"gpt-4o-mini"}]}"#;
    assert_eq!(all_model_ids(openai), vec!["gpt-4o-mini", "deepseek-chat"]);

    let alt = r#"{"models":[{"id":"m1"},"m2",{"id":""}]}"#;
    assert_eq!(all_model_ids(alt), vec!["m1", "m2"]);
}
