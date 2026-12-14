import { describe, expect, test } from "bun:test";
import { renderMermaidSvg, detectMermaidKind } from "../defaults/shared/mermaid_svg.js";

const DARK_THEME = {
  dark: true,
  background: "#161b22",
  surface: "#1f242c",
  foreground: "#e6edf3",
  muted: "#8b949e",
  border: "#30363d",
  accent: "#58a6ff",
};

const LIGHT_THEME = {
  dark: false,
  background: "#ffffff",
  surface: "#f6f8fa",
  foreground: "#1f2328",
  muted: "#656d76",
  border: "#d0d7de",
  accent: "#0969da",
};

describe("mermaid diagram layout clarity and spacing", () => {
  test("flowchart expands rank gap dynamically for long edge labels in LR mode", () => {
    const plain = renderMermaidSvg("flowchart LR\n  A[Client] --> B[Server]", { theme: DARK_THEME });
    const labeled = renderMermaidSvg(
      "flowchart LR\n  A[Client] -->|Authenticate & Stream Session Events| B[Server]",
      { theme: DARK_THEME },
    );

    expect(plain.ok).toBe(true);
    expect(labeled.ok).toBe(true);
    // Long edge label should widen the diagram significantly so the label never overlaps nodes
    expect(labeled.width).toBeGreaterThan(plain.width + 100);
    expect(labeled.svg).toContain("Authenticate &amp; Stream Session Events");
  });

  test("flowchart separates subgraphs and routes back-edges cleanly without clipping", () => {
    const src = [
      "flowchart TD",
      "  subgraph Frontend[前端交互]",
      "    A[对话视图] --> B[渲染引擎]",
      "  end",
      "  subgraph Backend[核心服务]",
      "    C[ACP 守护进程] --> D[工具执行]",
      "  end",
      "  B -->|请求| C",
      "  D -->|流式回传| A",
    ].join("\n");

    const res = renderMermaidSvg(src, { theme: DARK_THEME });
    expect(res.ok).toBe(true);
    expect(res.width).toBeGreaterThan(240);
    expect(res.height).toBeGreaterThan(360);
    expect(res.svg).toContain("前端交互");
    expect(res.svg).toContain("核心服务");
    expect(res.svg).toContain("流式回传");
  });

  test("sequence diagram widens participant columns for long messages and backs labels", () => {
    const shortMsg = renderMermaidSvg("sequenceDiagram\n  User->>Agent: Hi", { theme: LIGHT_THEME });
    const longMsg = renderMermaidSvg(
      "sequenceDiagram\n  User->>Agent: POST /api/v1/sessions/authorize?scope=workspace.write\n  Agent-->>User: 200 OK (session established)",
      { theme: LIGHT_THEME },
    );

    expect(shortMsg.ok).toBe(true);
    expect(longMsg.ok).toBe(true);
    expect(longMsg.width).toBeGreaterThan(shortMsg.width + 120);
    expect(longMsg.height).toBeGreaterThan(shortMsg.height + 30);
    // Message text backing rect avoids dashed lifeline cutting through text
    expect(longMsg.svg).toContain('fill-opacity="0.88"');
  });

  test("all 11 mermaid diagram types render valid SVGs with comfortable spacing", () => {
    const samples: Array<[string, string]> = [
      ["flowchart", "flowchart TD\n  Start([Start]) --> Check{Valid?}\n  Check -->|Yes| Done[Done]\n  Check -->|No| Start"],
      ["sequence", "sequenceDiagram\n  participant A as Client\n  participant B as Core\n  A->>+B: Request\n  B-->>-A: Response"],
      ["state", "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running: start\n  Running --> [*]"],
      ["class", "classDiagram\n  class Animal {\n    +String name\n    +speak()\n  }\n  class Dog {\n    +bark()\n  }\n  Animal <|-- Dog"],
      ["er", "erDiagram\n  USER ||--o{ ORDER : places\n  USER {\n    int id PK\n    string email\n  }"],
      ["pie", 'pie title Coverage\n  "Pass" : 80\n  "Skip" : 20'],
      ["gantt", "gantt\n  title Roadmap\n  section Core\n  Design :done, d1, 2026-01-01, 5d\n  Build :active, after d1, 7d"],
      ["mindmap", "mindmap\n  root((Herdr2))\n    Core\n      ACP\n      RPC\n    App\n      Peek\n      Files"],
      ["gitgraph", 'gitGraph\n  commit id:"init"\n  branch feat\n  commit id:"ui" tag:"v1"\n  checkout main\n  merge feat'],
      ["timeline", "timeline\n  title Release\n  Q1 : Alpha : Beta\n  Q2 : GA launch with full mermaid layout"],
      ["xychart", 'xychart-beta\n  title Latency\n  x-axis [P50, P90, P99]\n  y-axis "ms" 0 --> 100\n  bar [20, 45, 80]\n  line [18, 40, 72]'],
    ];

    for (const [expectedKind, src] of samples) {
      expect(detectMermaidKind(src)).toBe(expectedKind);
      const res = renderMermaidSvg(src, { theme: DARK_THEME });
      expect(res.ok).toBe(true);
      expect(res.kind).toBe(expectedKind);
      expect(res.svg.startsWith("<svg ")).toBe(true);
      expect(res.svg.endsWith("</svg>")).toBe(true);
      expect(res.width).toBeGreaterThanOrEqual(140);
      expect(res.height).toBeGreaterThanOrEqual(80);
    }
  });
});
