//! Circuit-breaker reset when AI settings change model or re-enable the assistant.

use super::*;
use crate::paths::Paths;

fn scratch() -> (std::path::PathBuf, Paths) {
    let tmp = crate::test_tmp().join(format!("ai-circuit-settings-{}", crate::platform::random_hex()));
    let paths = Paths {
        socket: tmp.join("core.sock"),
        holder_socket: tmp.join("holder.sock"),
        state: tmp.join("state"),
        config: tmp.join("config/config.toml"),
    };
    paths.create_dirs().unwrap();
    (tmp, paths)
}

fn trip(rt: &AiRuntime) {
    for _ in 0..3 {
        rt.record_failure("HTTP 404 model not found");
    }
    let st = rt.status();
    assert!(st.circuit_open);
    assert!(st.consecutive_failures >= 3);
    assert!(st.cooldown_until.is_some());
    assert!(st.last_error.is_some());
}

#[tokio::test]
async fn model_switch_and_reenable_reset_circuit_without_wiping_models() {
    let (tmp, paths) = scratch();
    let rt = AiRuntime::open(&paths).unwrap();
    let url = "http://127.0.0.1:9/v1";
    let models = vec!["alpha".to_string(), "beta".to_string()];
    rt.update_settings(AiSettingsSetParams {
        enabled: Some(true),
        base_url: Some(url.into()),
        model: Some("alpha".into()),
        api_key: Some("sk-test".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    // URL/key changes still drop the catalog; restore it so a later model switch must keep it.
    rt.update_models(url, models.clone());

    trip(&rt);
    let switched =
        rt.update_settings(AiSettingsSetParams { model: Some("beta".into()), ..Default::default() }).await.unwrap();
    assert_eq!(switched.model, "beta");
    assert!(!switched.circuit_open);
    assert_eq!(switched.consecutive_failures, 0);
    assert!(switched.cooldown_until.is_none());
    assert!(switched.last_error.is_none());
    assert_eq!(switched.available_models, models);

    trip(&rt);
    let off = rt.update_settings(AiSettingsSetParams { enabled: Some(false), ..Default::default() }).await.unwrap();
    assert!(off.circuit_open, "disabling must not clear an open breaker");
    assert_eq!(off.available_models, models);
    let on = rt.update_settings(AiSettingsSetParams { enabled: Some(true), ..Default::default() }).await.unwrap();
    assert!(on.enabled);
    assert!(!on.circuit_open);
    assert_eq!(on.consecutive_failures, 0);
    assert!(on.cooldown_until.is_none());
    assert!(on.last_error.is_none());
    assert_eq!(on.available_models, models);

    let _ = std::fs::remove_dir_all(tmp);
}
