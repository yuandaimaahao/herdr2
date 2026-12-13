use super::*;

pub(super) fn decide_worker_permission(
    agent: &crate::agents::Agent,
    parsed: &proto::ParsedPermission,
    raw_params: &Value,
) -> Option<(Decision, Option<String>)> {
    if agent.labels.get("pair.access").is_some_and(|v| v == "restricted") {
        let read = matches!(parsed.kind.as_deref(), Some("read" | "search" | "list" | "glob" | "grep" | "think"));
        let option = if read {
            permissions::pick_approve(&parsed.options, None)
        } else {
            permissions::pick_deny(&parsed.options, None)
        };
        return Some((
            option.map_or(Decision::AutoCancel, Decision::AutoSelect),
            (!read).then(|| "Blocked by restricted Pair reviewer policy".into()),
        ));
    }
    let access_raw = agent.labels.get("drove.access")?.as_str();
    let title_low = parsed.title.to_ascii_lowercase();
    let is_drove_mcp = title_low.contains("drove_finish")
        || title_low.contains("drove_ask")
        || title_low.contains("drove_context")
        || title_low.contains("drove worker");
    if is_drove_mcp {
        let dec = permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
        return Some((dec, None));
    }

    let is_ro_tool = permissions::is_read_only_tool(parsed.kind.as_deref(), &parsed.title);
    match access_raw {
        "readonly" => {
            if is_ro_tool {
                let dec =
                    permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
                Some((dec, None))
            } else {
                let dec =
                    permissions::pick_deny(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
                Some((
                    dec,
                    Some(format!("Blocked by Drove readonly guardrail on `{}` ({:?})", parsed.title, parsed.kind)),
                ))
            }
        }
        "scoped_write" => {
            let is_write_kind = parsed.kind.as_deref().is_some_and(|k| {
                matches!(k.trim().to_ascii_lowercase().as_str(), "edit" | "write" | "modify" | "delete")
            });
            let target_paths = crate::drove::roles::extract_tool_target_paths(raw_params);
            if !is_ro_tool && (is_write_kind || !target_paths.is_empty()) {
                let allowed: Vec<String> = agent
                    .labels
                    .get("drove.allowed_paths")
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                    .unwrap_or_default();
                if let Err(reason) = crate::drove::roles::check_pre_tool_paths(
                    &agent.cwd,
                    crate::drove::types::RoleAccessMode::ScopedWrite,
                    &allowed,
                    &target_paths,
                ) {
                    let dec = permissions::pick_deny(&parsed.options, None)
                        .map_or(Decision::AutoCancel, Decision::AutoSelect);
                    return Some((dec, Some(reason)));
                }
            }
            let dec =
                permissions::pick_approve(&parsed.options, None).map_or(Decision::AutoCancel, Decision::AutoSelect);
            Some((dec, None))
        }
        _ => None,
    }
}
