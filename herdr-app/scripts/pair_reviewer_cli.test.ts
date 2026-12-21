import { test, expect } from "bun:test";
import { element, findById, textOf, loadStrippedMod } from "./test_harness.ts";
import { DEFAULT_ACP_ALIAS, filterCatalogModels } from "../defaults/shared/agent_catalog.js";

const modelPicker = (await loadStrippedMod(
  "../defaults/shared/model_picker.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "filterCatalogModels"],
  [element, element, element, element, { new: () => element() }, filterCatalogModels],
  ["formatModelCountBadge", "renderModelDropdownPanel"],
)) as any;

const reviewerUi = (await loadStrippedMod(
  "../defaults/mods/pair/reviewer_ui.js",
  ["div", "svg", "v_flex", "h_flex", "Input", "settings", "DEFAULT_ACP_ALIAS", "filterCatalogModels", "formatModelCountBadge", "renderModelDropdownPanel"],
  [element, element, element, element, { new: () => element() }, () => ({ language: "en" }), DEFAULT_ACP_ALIAS, filterCatalogModels, modelPicker.formatModelCountBadge, modelPicker.renderModelDropdownPanel],
  ["CLI_PRESETS", "EFFORT_LABELS", "hydrateReviewerState", "buildReviewerBindArgs", "renderReviewerConfigCard"],
)) as any;

const formUi = (await loadStrippedMod(
  "../defaults/mods/pair/form_ui.js",
  ["div", "v_flex", "h_flex", "Input", "settings", "CLI_PRESETS", "EFFORT_LABELS"],
  [element, element, element, { new: () => element() }, () => ({ language: "en" }), reviewerUi.CLI_PRESETS, reviewerUi.EFFORT_LABELS],
  ["buildSubBindArgs", "renderSubConfigFields", "renderEffortAndFastRow"],
)) as any;

Object.assign(reviewerUi, formUi);

test("Pair dialog form and reviewer card expose only CLI presets and no ACP options or text", () => {
  const theme = () => new Proxy({}, { get: () => "#111111" });
  const d: any = {
    kind: "acp",
    agent: "trae",
    permissions: "approve-all",
    catalog: {},
    effort: "",
    sandbox: true,
    autoCheckpoint: true,
    autoSyncContext: true,
    autoBindNew: false,
    reviewerEnabled: true,
    reviewerKind: "acp",
    reviewerAccess: "restricted",
    reviewerAgent: "trae",
    reviewerModel: "",
    reviewerEffort: "",
    reviewerFast: true,
    reviewerMaxRounds: 2,
    reviewerModelPickerOpen: false,
    customArgsInput: { value: () => "" },
    reviewerCustomModelInput: { set_value() {} },
    reviewerCustomArgsInput: { value: () => "" },
    pill(id: string, label: any) {
      const el: any = element();
      el.id(id);
      el.child(label);
      return el;
    },
    toggleRow(id: string, title: any) {
      const el: any = element();
      el.id(id);
      el.child(title);
      return el;
    },
    renderModelDropdown() { return element(); },
    selectAgent(preset: string) { this.agent = preset; },
    selectReviewerAgent(preset: string) { this.reviewerAgent = preset; },
    toggleAutoBindNew() {},
    toggleReviewer() {},
  };
  const subTree = reviewerUi.renderSubConfigFields(d, theme(), {
    disableEffort: true, disableFast: true, efforts: [], disabledEffortTip: "", disabledFastTip: "", fastEmbedded: false,
  }).node;
  expect(findById(subTree, "pair-kind-acp")).toBeNull();
  expect(findById(subTree, "pair-kind-cli")).toBeNull();
  expect(findById(subTree, "pair-ag-trae")).toBeNull();
  expect(findById(subTree, "pair-ag-claude")).toBeTruthy();
  expect(findById(subTree, "pair-pm-approve-reads")).toBeNull();
  expect(textOf(subTree)).not.toContain("ACP");

  const hydrated = reviewerUi.hydrateReviewerState({ reviewer: { agent: "trae", kind: "acp", access: "restricted" } });
  expect(hydrated.reviewerKind).toBe("cli");
  expect(hydrated.reviewerAccess).toBe("prompt");
  expect(hydrated.reviewerAgent).toBe("claude");
  Object.assign(d, hydrated);
  const revTree = reviewerUi.renderReviewerConfigCard(d, theme()).node;
  expect(findById(revTree, "pair-review-restricted")).toBeNull();
  expect(findById(revTree, "pair-rev-kind-acp")).toBeNull();
  expect(findById(revTree, "pair-rev-kind-cli")).toBeNull();
  expect(findById(revTree, "pair-rev-fast-toggle")).toBeNull();
  expect(findById(revTree, "pair-rev-ag-claude")).toBeTruthy();
  expect(findById(revTree, "pair-rev-ag-trae")).toBeNull();
  expect(textOf(revTree)).not.toContain("ACP");
  expect(textOf(revTree)).not.toContain("Fast");
  const args = reviewerUi.buildReviewerBindArgs(d, {}, "");
  expect(args[args.indexOf("--reviewer-kind") + 1]).toBe("cli");
  expect(args[args.indexOf("--reviewer-access") + 1]).toBe("prompt");
  expect(args).not.toContain("--reviewer-fast");
});
