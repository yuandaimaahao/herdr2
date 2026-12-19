use super::*;

#[gpui::test]
fn settings_drove_renders_policies_codex_fast_and_english_drove_label(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    let en_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.droveData = { config: { roles: { reviewer: { label: 'Reviewer', access: 'readonly', primary: { agent: 'codex', model: 'gpt-6.1-sol', effort: 'high', fast: true }, fallbacks: [] } }, ai: { enabled: true, verifyDigest: true, handoverCompact: false, autoTitle: true, taskEnrich: true, conflictPolicy: 'warn', questionMode: 'draft', loopDetect: 'steer_once' } }, aiStatus: { switches: { verifyDigest: true, handoverCompact: false, autoTitle: true, taskEnrich: true, conflictPolicy: 'warn', questionMode: 'draft', loopDetect: 'steer_once' } }, agents: { fullProbe: true, agents: [{ id: 'codex', installed: true, models: ['gpt-6.1-sol'] }] } };"),
    )
    .unwrap();
    let default_drove_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
        None,
    )
    .unwrap();
    assert!(
        !default_drove_tree.contains("st-s-drove"),
        "Drove settings nav should stay hidden by default: {default_drove_tree}"
    );
    for expected in [
        "CONTROL-PLANE AI POLICIES",
        "Verify Digest",
        "Handover Compact",
        "Conflict Policy",
        "Loop Detect",
        "⚡ Fast",
        "Open AI Settings →",
        "st-dr-open-ai",
    ] {
        assert!(
            en_tree.contains(expected),
            "EN drove settings missing {expected}: {en_tree}"
        );
    }
    assert!(
        !en_tree.contains("Send feedback"),
        "Send feedback should be suppressed: {en_tree}"
    );

    // Dedicated top-level Settings -> AI tab renders model params, core semantic switches, and cache stats.
    let ai_en_tree = describe(
        cx,
        &staged,
        "frame/settings",
        true,
        json!({ "section": "ai" }),
        updates("current", "current"),
        Some("this.aiStatus = { enabled: true, configured: true, baseUrl: 'https://api.example.com/v1', model: 'gpt-4o-mini', effort: 'low', contextWindow: '64k', maxTokens: 1024, switches: { ptyStatusArbitration: true, notesDigest: true, promptCacheEnabled: true, redactSecrets: true }, usage: { totalCalls: 12, localCacheHits: 5, sessionsReused: 3, activeSessions: 1, inputTokens: 18000, cachedInputTokens: 14000, outputTokens: 900, cacheHitRatio: 0.777, promptCacheAutoDegraded: true, opMetrics: { pty_status: { calls: 6, localCacheHits: 4, failures: 0, parseErrors: 0, lowConfidenceRejects: 1, totalLatencyMs: 2400 } } } };"),
    )
    .unwrap();
    for expected in [
        "CORE AI ASSISTANT",
        "Reasoning Effort",
        "Context Size",
        "Max Output Tokens",
        "st-ai-eff-group",
        "st-drp-core-ai-context",
        "st-drp-core-ai-max-tokens",
        "PTY Terminal State Arbitration",
        "Child Note Error Digest",
        "Prompt KV-Cache Optimization",
        "st-ai-prompt-mode-group",
        "st-ai-pm-shared_prefix",
        "st-ai-pm-compact",
        "st-ai-pm-auto",
        "st-ai-pm-redetect",
        "Shared Prefix",
        "Compact",
        "Re-detect Automatically",
        "Outbound Secret Redaction",
        "st-ai-sw-redact",
        "KV Cache Hit Rate",
        "77.7%",
        "st-ai-cache-degraded",
        "st-ai-op-metrics",
        "pty_status",
    ] {
        assert!(
            ai_en_tree.contains(expected),
            "EN AI settings missing {expected}: {ai_en_tree}"
        );
    }

    let mut zh_values = fixture(
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
    );
    zh_values.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    let zh_tree = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        zh_values,
        Some("this.droveSectionEnabled = true; this.section = 'drove'; this.droveData = { config: { roles: { reviewer: { label: 'Reviewer', access: 'readonly', primary: { agent: 'codex', model: null, effort: 'high', fast: false }, fallbacks: [] } }, ai: { enabled: true } }, aiStatus: { switches: { verifyDigest: true, handoverCompact: true, autoTitle: true, taskEnrich: true, conflictPolicy: 'warn', questionMode: 'draft', loopDetect: 'off' } }, agents: { fullProbe: true, agents: [{ id: 'codex', installed: true, models: ['gpt-6.1-sol'] }] } };"),
    )
    .unwrap();
    for expected in [
        "Drove",
        "控制面 AI 策略开关",
        "Verify 失败摘要",
        "交接上下文压缩",
        "死循环检测",
        "前往 AI 设置 →",
    ] {
        assert!(
            zh_tree.contains(expected),
            "zh-CN drove settings missing {expected}: {zh_tree}"
        );
    }
    assert!(
        !zh_tree.contains("编队"),
        "Settings should show English Drove in zh-CN: {zh_tree}"
    );
    assert!(
        !zh_tree.contains("发送反馈"),
        "Send feedback should be suppressed in zh-CN: {zh_tree}"
    );

    let mut ai_zh_values = fixture(
        true,
        json!({ "section": "ai" }),
        updates("current", "current"),
    );
    ai_zh_values.get_mut("settings").unwrap()["language"] = json!("zh-CN");
    let ai_zh_tree = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        ai_zh_values,
        Some("this.aiStatus = { enabled: true, configured: true, baseUrl: 'https://api.example.com/v1', model: 'gpt-4o-mini', effort: 'low', switches: { ptyStatusArbitration: true, notesDigest: true, promptCacheEnabled: true }, usage: { totalCalls: 4, localCacheHits: 2, sessionsReused: 1, activeSessions: 1, inputTokens: 4000, cachedInputTokens: 3000, outputTokens: 200, cacheHitRatio: 0.75 } };"),
    )
    .unwrap();
    for expected in [
        "核心 AI 助手",
        "获取模型列表",
        "思考强度",
        "上下文大小",
        "最大输出长度",
        "非协议终端语义状态仲裁",
        "父子通知异常智能摘要",
        "长共享前缀",
        "精简提示词",
        "自动",
        "重新自动识别",
        "KV 缓存命中率",
    ] {
        assert!(
            ai_zh_tree.contains(expected),
            "zh-CN AI settings missing {expected}: {ai_zh_tree}"
        );
    }
}


#[gpui::test]
fn text_view_markdown_renders_local_data_and_http_images(cx: &mut TestAppContext) {
    use base64::Engine as _;
    use gpui::{
        VisualTestContext,
        http_client::{AsyncBody, FakeHttpClient, Response},
    };
    use gpui_shell::HttpRequestGrant;
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
        ops::Deref as _,
        sync::Arc,
        task::{Context, Poll, Wake},
        thread::Thread,
        time::Duration,
    };

    fn block_on<T>(fut: impl std::future::Future<Output = T>) -> T {
        struct ThreadWaker(Thread);
        impl Wake for ThreadWaker {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Arc::new(ThreadWaker(std::thread::current())).into();
        let mut tcx = Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            match fut.as_mut().poll(&mut tcx) {
                Poll::Ready(val) => return val,
                Poll::Pending => std::thread::park_timeout(Duration::from_millis(5)),
            }
        }
    }

    let encode_png = |width: u32, rgba: [u8; 4]| -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let pixels: Vec<u8> = (0..width).flat_map(|_| rgba).collect();
            writer.write_image_data(&pixels).unwrap();
        }
        out
    };

    let png_2 = encode_png(2, [220, 40, 40, 255]);
    let png_3 = encode_png(3, [40, 220, 40, 255]);
    let png_4 = encode_png(4, [40, 40, 220, 255]);
    let png_5 = encode_png(5, [220, 220, 40, 255]);
    let png_6 = encode_png(6, [220, 40, 220, 255]);
    let png_7 = encode_png(7, [40, 220, 220, 255]);

    // 1. Verify production gpui_shell::http_client GET + RedirectPolicy handling.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server_png = png_6.clone();
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            if first_line.starts_with("GET /redirect ") {
                stream
                    .write_all(b"HTTP/1.1 302 Found\r\nLocation: /final.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else {
                let mut reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    server_png.len()
                )
                .into_bytes();
                reply.extend_from_slice(&server_png);
                stream.write_all(&reply).unwrap();
            }
        }
    });

    let real_client = gpui_shell::http_client("herdr2-test");
    let no_follow =
        block_on(real_client.get(&format!("http://{addr}/redirect"), ().into(), false)).unwrap();
    assert_eq!(no_follow.status().as_u16(), 302);
    assert_eq!(
        no_follow
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap(),
        "/final.png"
    );

    let followed =
        block_on(real_client.get(&format!("http://{addr}/redirect"), ().into(), true)).unwrap();
    assert_eq!(followed.status().as_u16(), 200);
    assert_eq!(
        followed
            .headers()
            .get("content-length")
            .unwrap()
            .to_str()
            .unwrap(),
        png_6.len().to_string(),
    );
    server.join().unwrap();

    // 2. Verify end-to-end TextView.markdown image resolution across policy boundaries.
    cx.update(gpui_shell::init);
    let remote_png = png_6.clone();
    let fake_client = FakeHttpClient::create(move |req| {
        let remote_png = remote_png.clone();
        async move {
            if req.uri().to_string() == "https://images.example/remote.png" {
                Ok(Response::builder()
                    .status(200)
                    .header("content-type", "image/png")
                    .body(AsyncBody::from(remote_png))
                    .unwrap())
            } else {
                Ok(Response::builder()
                    .status(404)
                    .body(AsyncBody::from(Vec::new()))
                    .unwrap())
            }
        }
    });
    cx.update(|cx| cx.set_http_client(fake_client));

    let staged = Staged::new();
    let ws = staged.0.join("ws");
    let docs = ws.join("docs");
    let sub = docs.join("sub");
    let assets = ws.join("assets");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(sub.join("rel.png"), &png_2).unwrap();
    std::fs::write(assets.join("root.png"), &png_3).unwrap();
    std::fs::write(sub.join("file.png"), &png_4).unwrap();
    let outside = staged.0.join("outside.png");
    std::fs::write(&outside, &png_7).unwrap();

    let file_uri = format!("file://{}", sub.join("file.png").display());
    let data_uri = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_5)
    );
    let md_doc = format!(
        "![rel](./sub/rel.png)\n\n![root](/assets/root.png)\n\n![file]({file_uri})\n\n<img src=\"{data_uri}\" height=\"24\">\n\n![remote](https://images.example/remote.png)\n\n![outside](../../outside.png)"
    );
    let md_json = serde_json::to_string(&md_doc).unwrap();
    let denied_opts = json!({ "allow_data_images": false });
    let allowed_opts = json!({
        "base_dir": docs.to_string_lossy(),
        "root_dir": ws.to_string_lossy(),
        "allow_data_images": true,
    });

    let denied_dir = staged.0.join("tv-denied");
    std::fs::create_dir_all(&denied_dir).unwrap();
    std::fs::write(
        denied_dir.join("main.js"),
        format!(
            "import {{ View, div }} from 'gpui-kit';\nimport {{ TextView }} from 'gpui-base';\nexport default class Doc extends View {{ render() {{ return div().size_full().child(TextView.markdown('doc-denied', {md_json}, {denied_opts}).scrollable(false)); }} }}\n"
        ),
    )
    .unwrap();

    gpui_shell::policy::set_default(Policy::new().with_capabilities(Capabilities::new()));
    let runtime_denied = staged.runtime();
    let win_denied = cx.add_window(|window, cx| {
        RootedView(runtime_denied.try_load(&denied_dir, window, cx).unwrap())
    });
    let mut visual_denied = VisualTestContext::from_window(*win_denied.deref(), cx);
    for _ in 0..4 {
        visual_denied.update(|window, cx| window.draw(cx).clear(cx));
        visual_denied.run_until_parked();
    }
    let denied_images = visual_denied.update(|window, _| window.displayed_images());
    assert!(
        denied_images.is_empty(),
        "expected no images without grants/opt-in, got {}",
        denied_images.len()
    );
    visual_denied.update(|window, _| window.remove_window());
    cx.run_until_parked();

    let allowed_dir = staged.0.join("tv-allowed");
    std::fs::create_dir_all(&allowed_dir).unwrap();
    std::fs::write(
        allowed_dir.join("main.js"),
        format!(
            "import {{ View, div }} from 'gpui-kit';\nimport {{ TextView }} from 'gpui-base';\nexport default class Doc extends View {{ render() {{ return div().size_full().child(TextView.markdown('doc-allowed', {md_json}, {allowed_opts}).scrollable(false)); }} }}\n"
        ),
    )
    .unwrap();

    gpui_shell::policy::set_default(
        Policy::new().with_capabilities(
            Capabilities::new()
                .read_roots([ws.clone()])
                .http_requests([HttpRequestGrant::new(
                    "images.example",
                    ["GET"],
                    ["/remote.png"],
                    [] as [&str; 0],
                )]),
        ),
    );
    let runtime_allowed = staged.runtime();
    let win_allowed = cx.add_window(|window, cx| {
        RootedView(runtime_allowed.try_load(&allowed_dir, window, cx).unwrap())
    });
    let mut visual_allowed = VisualTestContext::from_window(*win_allowed.deref(), cx);
    for _ in 0..4 {
        visual_allowed.update(|window, cx| window.draw(cx).clear(cx));
        visual_allowed.run_until_parked();
    }
    let allowed_sizes: Vec<_> = visual_allowed
        .update(|window, _| window.displayed_images())
        .into_iter()
        .map(|img| img.size(0))
        .collect();
    for width in [2, 3, 4, 5, 6] {
        let expected = gpui::size(width.into(), 1.into());
        assert!(
            allowed_sizes.contains(&expected),
            "expected rendered image width {width}x1 in {:?}",
            allowed_sizes
        );
    }
    assert!(
        !allowed_sizes.contains(&gpui::size(7.into(), 1.into())),
        "outside read_root image 7x1 must not render: {:?}",
        allowed_sizes
    );

    visual_allowed.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}


#[gpui::test]
fn drove_strength_picker_popup_and_trigger_stay_stationary_across_multi_select(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, VisualTestContext, point, px};
    use std::ops::Deref;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));

    let mut values = fixture(
        true,
        json!({ "section": "drove" }),
        updates("current", "current"),
    );
    values.insert(
        "settings".into(),
        json!({ "language": "zh-CN" }),
    );
    let mut host = module(values, calls.clone());
    // Stub async hc calls so init/saveDrovePatch resolve cleanly without touching real daemon.
    host = host.async_function("hc", |_| {
        Ok(async { Ok(to_host(&json!({ "code": 0, "stdout": "{}", "stderr": "" }))) })
    });

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-drove-str-pos.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(host)
            .unwrap(),
    );

    let runtime = staged.runtime();
    let dir = staged.0.clone();
    std::fs::write(
        dir.join("main.js"),
        r#"import { div } from "gpui-kit";
import { setShared } from "herdr";
import Real from "./frame/settings/main.js";
export default class Scenario extends Real {
  async loadDrove() {}
  maybeAutoProbeDrove() {}
  init(props, cx) {
    super.init(props, cx);
    this.droveSectionEnabled = true;
    this.section = 'drove';
    this.droveData = {
      config: {
        roles: {
          coder: {
            label: "程序员",
            access: "writable",
            primary: { agent: "claude", model: "claude-opus-4-6", effort: "high", strengths: [] },
            fallbacks: [],
          },
        },
        ai: { enabled: true, baseUrl: "https://api.example.com/v1", model: "m1" },
      },
      aiStatus: { configured: true, switches: {} },
      agents: {
        fullProbe: true,
        agents: [{ id: "claude", installed: true, models: ["claude-opus-4-6"] }],
      },
    };
    this.droveCallWithJsonFile = async (_args, patch) => ({
      ...this.droveData,
      config: { ...this.droveData.config, ...patch },
    });
  }
  droveStrengthPicker(t, id, roleId, idx, currentStrengths, onChange, cx) {
    setShared("test.strengths", currentStrengths);
    return div()
      .id(`test-str-wrap-${id}`)
      .flex()
      .flex_none()
      .on_mouse_move((e) => setShared("test.trigger_bounds", e.bounds))
      .child(super.droveStrengthPicker(t, id, roleId, idx, currentStrengths, onChange, cx));
  }
}
"#,
    )
    .unwrap();

    let win = cx.add_window(|window, cx| RootedView(runtime.try_load(&dir, window, cx).unwrap()));
    let view: gpui::Entity<gpui_shell::ScriptView> = win
        .read_with(cx, |root, cx| {
            root.0.read(cx).content().clone().downcast().unwrap()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    let draw_twice = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
    };
    visual.update(|window, _| window.activate_window());
    draw_twice(&mut visual);

    // 1. Locate the strength trigger button (`st-dr-str-add-coder-c0`) via pointer hover.
    let mut found_trigger: Option<Value> = None;
    'scan: for y in (180..480).step_by(8) {
        for x in (260..520).step_by(16) {
            visual.simulate_mouse_move(point(px(x as f32), px(y as f32)), None, Modifiers::default());
            if let Some(b) = calls.borrow().shared.get("test.trigger_bounds").cloned() {
                found_trigger = Some(b);
                break 'scan;
            }
        }
    }
    let initial_bounds = found_trigger.expect("should hit st-dr-strpp-coder-c0 trigger");
    let trig_x = initial_bounds["x"].as_f64().unwrap() as f32;
    let trig_y = initial_bounds["y"].as_f64().unwrap() as f32;
    let trig_w = initial_bounds["width"].as_f64().unwrap() as f32;
    let trig_h = initial_bounds["height"].as_f64().unwrap() as f32;
    let trig_center = point(px(trig_x + trig_w * 0.5), px(trig_y + trig_h * 0.5));

    // 2. Click trigger to open the floating popup directly below the trigger.
    visual.simulate_click(trig_center, Modifiers::default());
    draw_twice(&mut visual);
    let open_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        open_tree.contains("st-dr-str-menu-coder-c0"),
        "clicking trigger should open strength popup: {open_tree}"
    );

    // 3. Click 5 distinct task pills inside the open popup (below trigger.bottom) to force multi-line chip wrapping in strengthsRow.
    let popup_left = trig_x;
    let popup_top = trig_y + trig_h;
    let mut first_preset_pt: Option<gpui::Point<gpui::Pixels>> = None;
    let mut first_preset_name: Option<String> = None;

    for row_dy in [126.0_f32, 156.0, 186.0] {
        for col_dx in [36.0_f32, 130.0, 225.0, 305.0] {
            let cur_len = calls
                .borrow()
                .shared
                .get("test.strengths")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if cur_len >= 5 {
                break;
            }
            let pt = point(px(popup_left + col_dx), px(popup_top + row_dy));
            visual.simulate_click(pt, Modifiers::default());
            draw_twice(&mut visual);
            let next_list = calls
                .borrow()
                .shared
                .get("test.strengths")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if next_list.len() > cur_len && first_preset_pt.is_none() {
                first_preset_pt = Some(pt);
                first_preset_name = next_list[0].as_str().map(str::to_owned);
            }
        }
    }

    let selected_after_five = calls
        .borrow()
        .shared
        .get("test.strengths")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(
        selected_after_five.len() >= 4,
        "clicking inside popup below trigger must select multiple task strengths without popup drifting away, got: {selected_after_five:?}"
    );

    // 4. Re-click the EXACT same window coordinate of the 1st preset: if neither the popup nor the task pill inside it moved,
    //    the popup stays open and toggles that exact 1st preset off!
    let first_pt = first_preset_pt.expect("first preset click point");
    let first_name = first_preset_name.expect("first preset name");
    visual.simulate_click(first_pt, Modifiers::default());
    draw_twice(&mut visual);

    let after_toggle_tree = visual.update(|_, cx| {
        view.read(cx)
            .snapshot()
            .map(gpui_shell::RenderSnapshot::debug_tree)
            .unwrap_or_default()
    });
    assert!(
        after_toggle_tree.contains("st-dr-str-menu-coder-c0"),
        "popup must stay open at the exact same position on subsequent clicks: {after_toggle_tree}"
    );
    let selected_after_toggle: Vec<String> = calls
        .borrow()
        .shared
        .get("test.strengths")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    assert!(
        !selected_after_toggle.contains(&first_name),
        "clicking original preset #0 coordinate after multi-line chip wrap must still hit preset #0 ({first_name}), got: {selected_after_toggle:?}"
    );

    // 5. Dismiss popup and verify trigger bounds itself stayed pixel-identical (`0px` shift).
    calls.borrow_mut().shared.remove("test.trigger_bounds");
    visual.simulate_click(point(px(20.), px(20.)), Modifiers::default());
    draw_twice(&mut visual);
    visual.simulate_mouse_move(trig_center, None, Modifiers::default());
    let final_bounds = calls
        .borrow()
        .shared
        .get("test.trigger_bounds")
        .cloned()
        .expect("trigger must still be at its original center coordinate");
    assert_eq!(
        final_bounds, initial_bounds,
        "trigger bounds must remain 100% identical after adding wrapped strength chips"
    );

    visual.update(|window, _| window.remove_window());
    gpui_shell::policy::set_default(Policy::new());
    cx.run_until_parked();
}


#[gpui::test]
fn markdown_cjk_punctuation_bold_and_emphasis_render_cleanly(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    cx.update(gpui_shell::init);

    let cases = [
        (
            "图里这三个公式，合起来就是**“每个圆点怎么按时间走完一生，并在每一帧决定自己画多大、多透明”**的完整数学表达",
            "图里这三个公式，合起来就是“每个圆点怎么按时间走完一生，并在每一帧决定自己画多大、多透明”的完整数学表达\n",
            Some("“每个圆点怎么按时间走完一生，并在每一帧决定自己画多大、多透明”"),
        ),
        (
            "**注意：**请先保存，**另一重点**也要看",
            "注意：请先保存，另一重点也要看\n",
            Some("注意："),
        ),
        (
            "**“A”**和**B**以及**重点**，然后",
            "“A”和B以及重点，然后\n",
            Some("“A”"),
        ),
        (
            "调用API**“send”**方法，支持**C++**语言和**100%**兼容",
            "调用API“send”方法，支持C++语言和100%兼容\n",
            Some("“send”"),
        ),
        (
            "这是**（重要）**、**《书名》**、**「核心」**和**(ASCII)**说明",
            "这是（重要）、《书名》、「核心」和(ASCII)说明\n",
            Some("（重要）"),
        ),
        (
            "查看**`foo.rs`**文件和**[文档](https://example.com)**说明",
            "查看foo.rs文件和文档说明\n",
            Some("foo.rs"),
        ),
        (
            "就是*“斜体”*、***“粗斜体”***和~~“删除线”~~的表达",
            "就是“斜体”、“粗斜体”和“删除线”的表达\n",
            Some("“粗斜体”"),
        ),
        (
            "当 a<b 且合起来就是**“每个圆点”**的表达，且 c>d",
            "当 a<b 且合起来就是“每个圆点”的表达，且 c>d\n",
            Some("“每个圆点”"),
        ),
        (
            "这是**✅ 已完成**的状态，[1](见 **“重点”** 说明)",
            "这是✅ 已完成的状态，[1](见 “重点” 说明)\n",
            Some("“重点”"),
        ),
        (
            "合起来就是\\*\\*“不是粗体”\\*\\*的表达",
            "合起来就是**“不是粗体”**的表达\n",
            None,
        ),
        (
            "```\n就是**“代码”**的\n```",
            "就是**“代码”**的\n",
            None,
        ),
        (
            "纯英文公式 x*(y+1)*z 不受影响，代码 `就是**“代码”**的` 也不受影响",
            "纯英文公式 x*(y+1)*z 不受影响，代码 就是**“代码”**的 也不受影响\n",
            None,
        ),
    ];

    for (source, expected_rendered, expected_mapped_slice) in cases {
        let state = cx.new(|cx| gpui_base::TextViewState::markdown(source, cx));
        cx.run_until_parked();
        state.read_with(cx, |tv, _| {
            let rendered = tv.rendered_text();
            assert_eq!(rendered.as_str(), expected_rendered, "source: {source}");
            assert_eq!(rendered.source(), source);
            if let Some(needle) = expected_mapped_slice {
                let start = source.find(needle).unwrap();
                let end = start + needle.len();
                let mapped = rendered
                    .range_for_source(start..end)
                    .expect("source range inside CJK bold must map cleanly");
                assert_eq!(&rendered.as_str()[mapped], needle, "source: {source}");
            }
        });
    }

    // Verify nested containers: blockquote, list, and table cells.
    let container_md = concat!(
        "- 合起来就是**“列表加粗”**的表达\n\n",
        "> **注意：**引用里的加粗\n\n",
        "| 列一 | 列二 |\n",
        "| --- | --- |\n",
        "| 就是**“表格加粗”**的 | **提示：**说明 |\n",
    );
    let container_state = cx.new(|cx| gpui_base::TextViewState::markdown(container_md, cx));
    cx.run_until_parked();
    container_state.read_with(cx, |tv, _| {
        let rendered = tv.rendered_text();
        assert!(
            !rendered.as_str().contains("**"),
            "rendered CJK bold containers must not leave literal **: {:?}",
            rendered.as_str()
        );
        assert!(rendered.as_str().contains("合起来就是“列表加粗”的表达"));
        assert!(rendered.as_str().contains("注意：引用里的加粗"));
        assert!(rendered.as_str().contains("就是“表格加粗”的"));
        assert!(rendered.as_str().contains("提示：说明"));
    });
}


#[gpui::test]
fn inline_svg_data_url_qr_renders_without_http(cx: &mut TestAppContext) {
    use base64::Engine as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 21 21" width="188" height="188"><rect width="21" height="21" fill="#ffffff"/><rect x="2" y="2" width="7" height="7" fill="#111111"/></svg>"##;
    let data_url = format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg.as_bytes())
    );
    let script = format!(
        r#"import {{ View, div, image }} from "gpui-kit";
export default class QrPreview extends View {{
  render() {{
    return div().w(200).h(200).child(image("{data_url}").w(188).h(188));
  }}
}}
"#
    );
    let qr_dir = staged.0.join("qr_preview");
    std::fs::create_dir_all(&qr_dir).unwrap();
    let script_path = qr_dir.join("main.js");
    std::fs::write(&script_path, script).unwrap();

    // `runtime.check` evaluates the QuickJS view and materializes the GPUI element tree
    // through `materialize::resolve_image_source`.
    let runtime = staged.runtime();
    let w = cx.add_window(|_, _| Empty);
    let tree = w
        .update(cx, |_, window, cx| runtime.check(&qr_dir, window, cx))
        .unwrap()
        .unwrap();
    gpui::AnyWindowHandle::from(w)
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    assert!(
        tree.contains("data:image/svg+xml;base64,"),
        "QR preview should materialize inline SVG data URL image: {tree}"
    );
}

#[gpui::test]
fn settings_im_page_renders_agent_machine_model_effort_cwd_within_bounds(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = fixture(true, props(), updates("current", "current"));
    let inject = r#"
      this.section = "im";
      this.machineList = [
        { name: "ubuntu-wsl", state: "connected", temporary: false },
      ];
      this.imAgentCatalogs = {
        "ubuntu-wsl": [
          { id: "claude", installed: true, models: ["claude-opus-4-6", "claude-sonnet-4-6"] },
          { id: "codex", installed: true, models: ["gpt-5.4"] },
        ],
      };
      this.imStatus = {
        diagnosticsPath: "D:\\Users\\tester\\AppData\\Local\\herdr2\\default\\im\\diagnostics.log",
        workspaces: [],
        accounts: [
          {
            id: "feishu",
            platform: "feishu",
            name: "飞书主力助手",
            enabled: true,
            configured: true,
            status: "online",
            hasSecret: true,
            secretPreview: "sec_••••9999",
            login: { phase: "idle" },
            config: {
              appId: "cli_test_1234",
              domain: "feishu",
              defaultMachine: "ubuntu-wsl",
              defaultPreset: "claude",
              defaultModel: "claude-opus-4-6",
              defaultEffort: "high",
              defaultCwd: "/home/tester/work/herdr2",
              allowFrom: ["ou_very_long_open_id_1234567890abcdef"],
              streamReply: true,
              changesDigest: true,
            },
          },
        ],
      };
      this.imSelectedId = "feishu";
      this.imShowLogs = true;
      this.imLogs = ["[info] [feishu] connected to msg-frontier.feishu.cn with very long diagnostic details"];
      this.syncImInputs(this.imStatus.accounts[0]);
    "#;
    let tree = describe_with_values(cx, &staged, "frame/settings", values, Some(inject)).unwrap();

    // Verify Agent execution controls exist cleanly in the rendered tree.
    assert!(tree.contains("im-agent-config"), "missing Agent Execution Defaults card: {tree}");
    assert!(tree.contains("im-mode-acp"), "missing ACP mode option: {tree}");
    assert!(tree.contains("im-mode-cli"), "missing CLI mode option: {tree}");
    assert!(tree.contains("im-machine-local"), "missing local machine chip: {tree}");
    assert!(tree.contains("im-machine-ubuntu-wsl"), "missing remote machine chip: {tree}");
    assert!(tree.contains("st-drp-im-agent"), "missing Agent Type picker: {tree}");
    assert!(tree.contains("st-drp-im-model"), "missing Model picker: {tree}");
    assert!(tree.contains("im-effort-auto"), "missing default effort chip: {tree}");
    assert!(tree.contains("im-effort-high"), "missing high effort chip: {tree}");
    assert!(tree.contains("im-cwd-save"), "missing working directory save button: {tree}");
    assert!(tree.contains("claude-opus-4-6"), "missing selected model label: {tree}");

    // Verify parked non-Feishu channels are not rendered.
    assert!(!tree.contains("im-plat-wechat"), "wechat tab should stay hidden: {tree}");
    assert!(!tree.contains("im-plat-qq"), "qq tab should stay hidden: {tree}");
    assert!(!tree.contains("im-plat-telegram"), "telegram tab should stay hidden: {tree}");
}

#[gpui::test]
fn settings_ai_and_agents_scroll_independently(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext, point, px};
    use std::ops::Deref as _;

    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));

    let wrapper_dir = staged.0.clone();
    std::fs::write(
        wrapper_dir.join("main.js"),
        r#"import Real from './frame/settings/main.js';
import { div } from 'gpui-kit';
import { setShared } from 'herdr';
export default class SettingsScrollProbe extends Real {
  init(p, cx) {
    super.init(p, cx);
    this.aiStatus = {
      enabled: true,
      configured: true,
      baseUrl: 'https://api.example.com/v1',
      model: 'gpt-4o-mini',
      effort: 'low',
      contextWindow: '64k',
      maxTokens: 1024,
      switches: {
        ptyStatusArbitration: true,
        notesDigest: true,
        promptCacheEnabled: true,
        redactSecrets: true,
      },
      usage: {
        totalCalls: 12,
        localCacheHits: 5,
        sessionsReused: 3,
        activeSessions: 1,
        inputTokens: 18000,
        cachedInputTokens: 14000,
        outputTokens: 900,
        cacheHitRatio: 0.777,
        promptCacheAutoDegraded: true,
        opMetrics: {
          pty_status: { calls: 6, localCacheHits: 4, failures: 0, parseErrors: 0, lowConfidenceRejects: 1, totalLatencyMs: 2400 },
          notes_digest: { calls: 4, localCacheHits: 1, failures: 0, parseErrors: 0, lowConfidenceRejects: 0, totalLatencyMs: 1100 },
          drove_review: { calls: 2, localCacheHits: 0, failures: 0, parseErrors: 0, lowConfidenceRejects: 0, totalLatencyMs: 900 },
        },
      },
    };
    this.droveData = {
      config: { roles: {}, ai: { enabled: true } },
      aiStatus: this.aiStatus,
      agents: {
        fullProbe: true,
        agents: [
          { id: 'claude', installed: true, models: ['claude-sonnet-4-6'] },
          { id: 'codex', installed: true, models: ['gpt-5.4'] },
          { id: 'agy', installed: true, models: ['gemini-4-neon-high'] },
          { id: 'opencode', installed: true, models: ['opencode-default'] },
          { id: 'kimi', installed: false, models: [] },
          { id: 'qwen', installed: false, models: [] },
          { id: 'grok', installed: false, models: [] },
          { id: 'copilot', installed: false, models: [] },
        ],
      },
    };
  }
  render(cx) {
    const base = super.render(cx);
    return div().size_full().relative().child(base).child(
      div()
        .id("test-st-probe")
        .absolute()
        .top(0)
        .left(0)
        .w(8)
        .h(8)
        .on_click(() => {
          setShared("test.settingsScroll", {
            section: this.section,
            aiOff: this.sectionScrollHandles?.ai?.offset?.() ?? null,
            aiMax: this.sectionScrollHandles?.ai?.max_offset?.() ?? null,
            agentsOff: this.sectionScrollHandles?.agents?.offset?.() ?? null,
            agentsMax: this.sectionScrollHandles?.agents?.max_offset?.() ?? null,
          });
        })
    ).child(
      div()
        .id("test-st-goto-agents")
        .absolute()
        .top(0)
        .left(10)
        .w(8)
        .h(8)
        .on_click((_e, cx) => {
          this.section = "agents";
          cx.notify();
        })
    ).child(
      div()
        .id("test-st-goto-ai")
        .absolute()
        .top(0)
        .left(20)
        .w(8)
        .h(8)
        .on_click((_e, cx) => {
          this.section = "ai";
          cx.notify();
        })
    );
  }
}
"#,
    )
    .unwrap();

    let mut values = fixture(
        true,
        json!({ "section": "ai" }),
        updates("current", "current"),
    );
    values.get_mut("settings").unwrap()["language"] = json!("zh-CN");

    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("store-settings-scroll.json"))
            .with_capabilities(
                Capabilities::new()
                    .storage(true)
                    .read_roots([staged.0.clone()]),
            )
            .with_host_module(module(values, calls.clone()))
            .unwrap(),
    );

    let runtime = staged.runtime();
    let win = cx.add_window(|window, cx| {
        RootedView(runtime.try_load(&wrapper_dir, window, cx).unwrap())
    });
    let mut visual = VisualTestContext::from_window(*win.deref(), cx);
    let pump = |visual: &mut VisualTestContext| {
        for _ in 0..4 {
            visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
        }
    };
    let read_probe = |visual: &mut VisualTestContext| -> serde_json::Value {
        visual.simulate_click(point(px(4.), px(4.)), Modifiers::default());
        visual.run_until_parked();
        calls
            .borrow()
            .shared
            .get("test.settingsScroll")
            .cloned()
            .expect("probe button should populate test.settingsScroll")
    };

    pump(&mut visual);
    let before = read_probe(&mut visual);
    assert_eq!(before["section"], "ai");
    assert!(
        before["aiMax"]["y"].as_f64().unwrap_or(0.0) > 50.0,
        "AI section must overflow vertically to test scrolling: {before}"
    );
    assert_eq!(before["aiOff"]["y"].as_f64().unwrap_or(99.0), 0.0);
    assert_eq!(before["agentsOff"]["y"].as_f64().unwrap_or(99.0), 0.0);

    // 1. Scroll down inside AI Assistant ("AI 助手") body area (x > 190px sidebar).
    let body_pt = point(px(420.), px(300.));
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: body_pt,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-240.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    pump(&mut visual);
    let after_ai_scroll = read_probe(&mut visual);
    let ai_y = after_ai_scroll["aiOff"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        ai_y < -50.0,
        "AI section should have scrolled down: {after_ai_scroll}"
    );
    assert_eq!(
        after_ai_scroll["agentsOff"]["y"].as_f64().unwrap_or(99.0),
        0.0,
        "scrolling AI section must not affect Agents & ACP scroll handle: {after_ai_scroll}"
    );

    // 2. Switch to Agents & ACP ("智能体与 ACP") and verify it starts at top (y = 0).
    visual.simulate_click(point(px(14.), px(4.)), Modifiers::default());
    pump(&mut visual);
    let on_agents = read_probe(&mut visual);
    assert_eq!(on_agents["section"], "agents");
    assert!(
        on_agents["agentsMax"]["y"].as_f64().unwrap_or(0.0) > 50.0,
        "Agents & ACP section must overflow vertically to test scrolling: {on_agents}"
    );
    assert_eq!(
        on_agents["agentsOff"]["y"].as_f64().unwrap_or(99.0),
        0.0,
        "Agents & ACP must remain at y=0 after AI section scrolled: {on_agents}"
    );
    assert_eq!(
        on_agents["aiOff"]["y"].as_f64().unwrap_or(0.0),
        ai_y,
        "AI section scroll position must be preserved when switching away: {on_agents}"
    );

    // 3. Scroll down inside Agents & ACP to a different position and verify AI is unchanged.
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: body_pt,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-120.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    pump(&mut visual);
    let after_agents_scroll = read_probe(&mut visual);
    let agents_y = after_agents_scroll["agentsOff"]["y"].as_f64().unwrap_or(0.0);
    assert!(
        agents_y < -40.0,
        "Agents & ACP should have scrolled down independently: {after_agents_scroll}"
    );
    assert_eq!(
        after_agents_scroll["aiOff"]["y"].as_f64().unwrap_or(0.0),
        ai_y,
        "scrolling Agents & ACP must not affect AI section offset: {after_agents_scroll}"
    );

    // 4. Switch back to AI Assistant and verify its previous scroll offset is intact.
    visual.simulate_click(point(px(24.), px(4.)), Modifiers::default());
    pump(&mut visual);
    let back_on_ai = read_probe(&mut visual);
    assert_eq!(back_on_ai["section"], "ai");
    assert_eq!(
        back_on_ai["aiOff"]["y"].as_f64().unwrap_or(0.0),
        ai_y,
        "switching back to AI must keep AI's own scroll offset: {back_on_ai}"
    );
    assert_eq!(
        back_on_ai["agentsOff"]["y"].as_f64().unwrap_or(0.0),
        agents_y,
        "switching back to AI must keep Agents & ACP's own scroll offset: {back_on_ai}"
    );
}

#[gpui::test]
fn settings_shortcut_recording_syncs_during_render_without_notify_error(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();

    // 1. Applying a recorded shortcut during Settings.render(cx) must not call cx.notify()
    // synchronously in the Render phase (regression for TypeError during manual shortcut edits).
    let mut p = props();
    p["section"] = json!("keyboard");
    let mut vals = fixture(true, p, updates("current", "current"));
    vals.insert(
        "shared".into(),
        json!({
            "settings.recording_shortcut": false,
            "settings.recorded_shortcut": { "seq": 1, "chord": "ctrl-alt-r" }
        }),
    );
    let tree = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        vals,
        Some("this.recordingTarget = { section: 'global', action: 'prompt.polish', label: 'AI Polish prompt' }; this.lastRecordedSeq = 0;"),
    )
    .expect("recording a shortcut during render must not throw");
    assert!(tree.contains("st-keys-notice"), "expected binding notice: {tree}");
    assert!(tree.contains("Ctrl + Alt + R"), "expected updated shortcut badge: {tree}");
    assert!(!tree.contains("st-keys-error"), "unexpected shortcut error: {tree}");

    // 2. Recording the reserved escape hatch surfaces an error banner cleanly without throwing.
    let mut p2 = props();
    p2["section"] = json!("keyboard");
    let mut vals2 = fixture(true, p2, updates("current", "current"));
    vals2.insert(
        "shared".into(),
        json!({
            "settings.recording_shortcut": false,
            "settings.recorded_shortcut": { "seq": 2, "chord": "ctrl-alt-shift-escape" }
        }),
    );
    let tree2 = describe_with_values(
        cx,
        &staged,
        "frame/settings",
        vals2,
        Some("this.recordingTarget = { section: 'global', action: 'prompt.polish', label: 'AI Polish prompt' }; this.lastRecordedSeq = 1;"),
    )
    .expect("rejecting reserved escape hatch must not throw");
    assert!(tree2.contains("st-keys-error"), "expected reserved key error: {tree2}");
}


