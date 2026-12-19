use super::{EnvVar, SpawnSpec, StdioMcpServer};

pub(super) fn worker(spec: &SpawnSpec) -> StdioMcpServer {
    let mut env = vec![
        EnvVar { name: "H2_AGENT_ID".into(), value: spec.address.clone() },
        EnvVar { name: "H2_AGENT_SOCKET".into(), value: spec.socket.clone() },
    ];
    for name in ["H2_PAIR_MAIN", "H2_PAIR_ROLE", "H2_PAIR_RECEIPT_KEY", "H2_SESSION"] {
        if let Some(value) = spec.env.get(name) {
            env.push(EnvVar { name: name.into(), value: value.clone() });
        }
    }
    StdioMcpServer {
        name: "herdr2_pair".into(),
        command: spec.mcp_exe.clone(),
        args: vec!["mcp".into(), "--profile".into(), "pair-worker".into()],
        env,
    }
}
