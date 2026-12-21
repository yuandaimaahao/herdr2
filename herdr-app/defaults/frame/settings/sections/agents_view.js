import { div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { I } from "../catalog.js";

// Agent settings has one product path. Processes run through native CLIs and
// Herdr2 capabilities are installed as the two bundled Skills.
export const agentsViewMethods = {
  agents(t, cx) {
    const rows = (typeof this.detectedAgentRows === "function" ? this.detectedAgentRows() : [])
      .filter((row) => row?.anyInstalled || row?.cliInstalled);
    const busy = Boolean(this.skillInstalling || this.agentDetecting);
    const button = (id, label, onClick, primary = false) =>
      h_flex()
        .id(id)
        .px(9)
        .py(4)
        .gap(5)
        .items_center()
        .rounded(6)
        .border_1()
        .border_color(primary ? t.accent : t.border)
        .bg(primary ? t.accent : t.raised)
        .text_color(primary ? t.accent_foreground : t.foreground)
        .text_size(11.5)
        .when(busy, (el) => el.opacity(0.6))
        .when(!busy, (el) => el.cursor_pointer().on_click(onClick))
        .child(label);
    const card = (id, children) =>
      v_flex()
        .id(id)
        .w_full()
        .gap(8)
        .px(14)
        .py(12)
        .rounded(10)
        .border_1()
        .border_color(t.border)
        .bg(t.surface)
        .children(children);
    return v_flex()
      .id("st-agents-page")
      .w_full()
      .gap(12)
      .child(card("st-agents-intro", [
        h_flex().w_full().items_center().justify_between().gap(8)
          .child(v_flex().gap(3)
            .child(this.heading(t, this.tr("CLI Agents", "CLI 智能体")))
            .child(div().text_size(12).text_color(t.dim).child(this.tr(
              "Herdr2 runs each agent through its native CLI. The conversation and terminal views use the same session.",
              "Herdr2 通过智能体原生 CLI 运行。对话视图与终端视图共享同一个会话。",
            ))))
          .child(button("st-ag-detect", busy ? this.tr("Detecting…", "检测中…") : this.tr("Detect CLI", "检测 CLI"), (_e, nextCx) => {
            if (!busy && typeof this.refreshAgentsDetection === "function") this.refreshAgentsDetection(nextCx);
          }, true)),
        div().text_size(11.5).text_color(t.dim).child(this.tr(
          "Install or update the herdr2 and pair Skills below. Skills explain the protocol, while Core validates every request and receipt.",
          "请在下方安装或更新 herdr2 与 pair Skill。Skill 负责说明流程，Core 负责校验请求和回执。",
        )),
      ]))
      .child(card("st-agents-list", [
        h_flex().w_full().items_center().justify_between()
          .child(this.heading(t, this.tr("Detected CLI Agents", "已检测的 CLI 智能体")))
          .child(div().text_size(11.5).text_color(t.dim).child(this.tr(`${rows.length} available`, `${rows.length} 个可用`))),
        rows.length === 0
          ? div().text_size(12).text_color(t.dim).child(this.tr(
            "No supported CLI was detected on this machine.",
            "本机未检测到受支持的 CLI。",
          ))
          : v_flex().gap(5).children(rows.map((row) => h_flex()
            .id(`st-ag-cli-${row.id}`)
            .w_full()
            .px(8)
            .py(6)
            .items_center()
            .justify_between()
            .rounded(6)
            .bg(t.raised)
            .child(h_flex().gap(7).items_center()
              .child(svg(I(row.id)).size(14).text_color(t.accent))
              .child(div().text_size(12).text_color(t.foreground).child(row.name || row.id)))
            .child(div().text_size(11).text_color(row.cliInstalled ? t.ansi2 : t.dim)
              .child(row.cliInstalled ? this.tr("CLI ready", "CLI 就绪") : this.tr("Not installed", "未安装"))))),
      ]))
      .child(card("st-agents-skills", [
        h_flex().w_full().items_center().justify_between().gap(8)
          .child(v_flex().gap(3)
            .child(this.heading(t, this.tr("Herdr2 Skills", "Herdr2 Skills")))
            .child(div().text_size(12).text_color(t.dim).child(this.tr(
              "Install the herdr2 and pair Skills into detected agent directories.",
              "将 herdr2 与 pair Skill 安装到已检测的智能体目录。",
            ))))
          .child(button("st-ag-install-skills", this.skillInstalling ? this.tr("Installing…", "安装中…") : this.tr("Install or update Skills", "安装或更新 Skill"), (_e, nextCx) => {
            if (!this.skillInstalling && typeof this.installSkills === "function") this.installSkills({ all: true }, nextCx);
          }, true)),
        div().text_size(11.5).text_color(t.dim).child(this.tr(
          "Only Herdr2-managed Skill files are changed. Existing agent or third-party configuration stays untouched.",
          "只修改 Herdr2 管理的 Skill 文件，不改动智能体或第三方配置。",
        )),
      ]))
      .child(card("st-agents-pair", [
        div().text_size(12).text_color(t.dim).child(this.tr(
          "Pair workers also use the CLI protocol. Open Pair from the agent toolbar to bind, dispatch, inspect, verify, and merge work.",
          "Pair 副手同样使用 CLI 协议。请从智能体工具栏打开 Pair，完成绑定、派单、审查、验证与合入。",
        )),
      ]))
      .child(this.migrationCard(t, cx));
  },
};
