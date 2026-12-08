import { describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  decodeCheckpointQuery,
  encodeCheckpointQuery,
  extractSnippetFromUnifiedPatch,
  probeGitRepo,
  readGitBlobText,
  restoreSingleFileFromRef,
} from "../src/gitContent";

describe("Git checkpoint blob provider, single-file restore, and diff hunk extraction", () => {
  test("round-trips herdr2-ckpt URI query metadata", () => {
    const q = encodeCheckpointQuery({
      repoRoot: "/work/repo",
      gitRef: "refs/herdr2/checkpoints/default/t1/2",
      relPath: "src/auth/login.ts",
      turn: 2,
      side: "new",
      target: "t1",
    });
    expect(decodeCheckpointQuery(q)).toEqual({
      repoRoot: "/work/repo",
      gitRef: "refs/herdr2/checkpoints/default/t1/2",
      relPath: "src/auth/login.ts",
      turn: 2,
      side: "new",
      target: "t1",
      empty: false,
    });
  });

  test("reads hidden Git ref blobs and surgically restores or deletes single files without touching HEAD", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "herdr2-vscode-git-"));
    try {
      execFileSync("git", ["init"], { cwd: tmp });
      execFileSync("git", ["config", "user.name", "Test"], { cwd: tmp });
      execFileSync("git", ["config", "user.email", "test@local"], { cwd: tmp });

      const fileA = path.join(tmp, "src", "calc.ts");
      fs.mkdirSync(path.dirname(fileA), { recursive: true });
      fs.writeFileSync(fileA, "export const tax = 0.1;\n");
      execFileSync("git", ["add", "."], { cwd: tmp });
      execFileSync("git", ["commit", "-m", "init"], { cwd: tmp });
      const headBefore = execFileSync("git", ["rev-parse", "HEAD"], { cwd: tmp }).toString().trim();

      // Create a hidden checkpoint ref with updated calc.ts
      fs.writeFileSync(fileA, "export const tax = 0.2;\n");
      execFileSync("git", ["add", "."], { cwd: tmp });
      const treeOid = execFileSync("git", ["write-tree"], { cwd: tmp }).toString().trim();
      const ckptCommit = execFileSync("git", ["commit-tree", treeOid, "-m", "ckpt-1"], { cwd: tmp }).toString().trim();
      const hiddenRef = "refs/herdr2/checkpoints/test/t1/1";
      execFileSync("git", ["update-ref", hiddenRef, ckptCommit], { cwd: tmp });
      execFileSync("git", ["reset", "HEAD"], { cwd: tmp });

      const probe = await probeGitRepo(tmp);
      expect(probe).not.toBeNull();
      expect(probe!.isWorktree).toBe(false);

      // Read blob from hidden ref even after working tree diverges
      fs.writeFileSync(fileA, "export const tax = 999;\n");
      const extraFile = path.join(tmp, "src", "extra.ts");
      fs.writeFileSync(extraFile, "temporary\n");

      const blobText = await readGitBlobText(tmp, hiddenRef, "src/calc.ts");
      expect(blobText).toBe("export const tax = 0.2;\n");
      expect(await readGitBlobText(tmp, hiddenRef, "src/extra.ts")).toBe("");

      // Restore calc.ts from hiddenRef -> content becomes 0.2, HEAD unchanged
      const res1 = await restoreSingleFileFromRef(tmp, hiddenRef, "src/calc.ts");
      expect(res1.action).toBe("restored");
      expect(fs.readFileSync(fileA, "utf8")).toBe("export const tax = 0.2;\n");

      // Restore extra.ts from hiddenRef (did not exist in hiddenRef) -> deleted
      const res2 = await restoreSingleFileFromRef(tmp, hiddenRef, "src/extra.ts");
      expect(res2.action).toBe("deleted");
      expect(fs.existsSync(extraFile)).toBe(false);

      const headAfter = execFileSync("git", ["rev-parse", "HEAD"], { cwd: tmp }).toString().trim();
      expect(headAfter).toBe(headBefore);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });

  test("extracts hunkHeader and surrounding diff snippet for both old and new sides", () => {
    const patch = [
      "diff --git a/src/auth.ts b/src/auth.ts",
      "index 1111111..2222222 100644",
      "--- a/src/auth.ts",
      "+++ b/src/auth.ts",
      "@@ -10,4 +10,5 @@ export function verifyToken(tok: string) {",
      "   const clean = tok.trim();",
      "-  if (!clean) return true;",
      "+  if (!clean) {",
      "+    return false;",
      "+  }",
      "   return checkSig(clean);",
    ].join("\n");

    const newHit = extractSnippetFromUnifiedPatch(patch, "src/auth.ts", "new", 12, 13);
    expect(newHit.hunkHeader).toBe("@@ -10,4 +10,5 @@ export function verifyToken(tok: string) {");
    expect(newHit.snippet).toContain("+  if (!clean) {");
    expect(newHit.snippet).toContain("+    return false;");

    const oldHit = extractSnippetFromUnifiedPatch(patch, "src/auth.ts", "old", 11, 11);
    expect(oldHit.hunkHeader).toContain("@@ -10,4 +10,5 @@");
    expect(oldHit.snippet).toContain("-  if (!clean) return true;");
  });
});
