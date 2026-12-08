import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { element, findById, textOf } from "./test_harness";

const menuSource = await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8");

function makeMenu(opts: {
  menuProps: Record<string, unknown>;
  language?: string;
  editor?: string;
}) {
  const ran: unknown[][] = [];
  const closed: unknown[] = [];
  const values = {
    View: class {},
    div: element,
    svg: element,
    v_flex: element,
    h_flex: element,
    run: (cmd: string, args: unknown) => ran.push([cmd, args]),
    props: () => opts.menuProps,
    closeOverlay: (id: unknown) => closed.push(id),
    openOverlay: () => "ov-1",
    theme: () => ({}),
    keys: () => [],
    terminals: () => [],
    spaces: () => [{ id: "sp-1", folder: "/work/herdr2", tabs: [] }],
    panes: () => [],
    exec: async () => ({ code: 1, stdout: "", stderr: "" }),
    settings: () => ({ language: opts.language ?? "zh-CN", editor: opts.editor ?? "code" }),
    h2: async () => ({ code: 0, stdout: "{}", stderr: "" }),
    notify: () => "n-1",
  };
  const Menu = new Function(
    ...Object.keys(values),
    menuSource
      .replace(/^import .*;\n/gm, "")
      .replace("export default class Menu", "return class Menu"),
  )(...Object.values(values));
  const view = new Menu();
  view.init({}, {
    focus_handle: () => ({ focus: () => {} }),
    spawn: () => {},
    notify: () => {},
  });
  return { view, ran, closed };
}

describe("VS Code workspace and file jump menus", () => {
  test("space context menu dispatches space.open_vscode and reflects configured editor name", () => {
    const { view, ran } = makeMenu({
      menuProps: { tab: "space", target: { id: "sp-1" }, overlay: "ov-sp" },
      language: "zh-CN",
      editor: "code",
    });
    const tree = view.render({ notify: () => {} }).node;
    const item1 = findById(tree, "mi-1");
    expect(item1).not.toBeNull();
    expect(textOf(item1)).toContain("在 VS Code 中打开");
    item1.click({}, { notify: () => {} });
    expect(ran).toEqual([["space.open_vscode", { id: "sp-1" }]]);

    const cursorMenu = makeMenu({
      menuProps: { tab: "space", target: { id: "sp-1" }, overlay: "ov-sp" },
      language: "en",
      editor: "cursor",
    });
    const cursorTree = cursorMenu.view.render({ notify: () => {} }).node;
    expect(textOf(findById(cursorTree, "mi-1"))).toContain("Open in Cursor");
  });

  test("file context menu offers files.open_vscode for both local and remote SSH/WSL files with line numbers", () => {
    const { view, ran } = makeMenu({
      menuProps: {
        tab: "file",
        overlay: "ov-file",
        target: {
          path: "src/main.rs",
          absolutePath: "/home/dev/repo/src/main.rs",
          line: 42,
          on: "devbox",
          cwd: "/home/dev/repo",
        },
      },
      language: "zh-CN",
    });
    const tree = view.render({ notify: () => {} }).node;
    const item0 = findById(tree, "mi-0");
    expect(item0).not.toBeNull();
    expect(textOf(item0)).toContain("在 VS Code 中打开");
    item0.click({}, { notify: () => {} });
    expect(ran).toEqual([
      [
        "files.open_vscode",
        {
          path: "/home/dev/repo/src/main.rs",
          line: 42,
          on: "devbox",
          cwd: "/home/dev/repo",
        },
      ],
    ]);
  });
});
