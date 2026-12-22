use super::*;

pub(super) fn decide_worker_permission(
    agent: &crate::agents::Agent,
    parsed: &proto::ParsedPermission,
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
    let _ = (agent, parsed);
    None
}
