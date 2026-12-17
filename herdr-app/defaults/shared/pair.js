// Used by the Pair dialog, /pair commands, and lazy starts from the Agents sidebar.
export function manualPairHint(tr) {
  return tr(
    "This agent was started manually in a shell and cannot add or start a worker. To load Pair hooks, click + (New agent or terminal) in Herdr2, choose an agent, then add a worker in the new session.",
    "当前主智能体由终端命令手动启动，无法添加或启动副手。请点击 Herdr2 标签栏的「+」（新建智能体或终端），选择智能体以加载 Pair 钩子，再到新会话中添加副手。",
  );
}
