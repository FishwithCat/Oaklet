import assert from "node:assert/strict";
import test from "node:test";
import { inlineCodeFile, workspaceFileTarget } from "../src/shared/file-link.ts";

test("workspace file links keep relative paths and normalize them", () => {
  assert.deepEqual(workspaceFileTarget("docs/design.md"), { path: "docs/design.md" });
  assert.deepEqual(workspaceFileTarget("./docs/design.md"), { path: "docs/design.md" });
  assert.deepEqual(workspaceFileTarget("docs/./nested/design.md"), {
    path: "docs/nested/design.md",
  });
  assert.deepEqual(workspaceFileTarget("docs\\nested\\design.md"), {
    path: "docs/nested/design.md",
  });
  assert.deepEqual(workspaceFileTarget("docs/My%20Design.md"), { path: "docs/My Design.md" });
  assert.deepEqual(workspaceFileTarget("docs/design.md#install"), { path: "docs/design.md" });
  assert.deepEqual(workspaceFileTarget("docs/design.md?plain=1"), { path: "docs/design.md" });
  assert.deepEqual(workspaceFileTarget("  docs/design.md  "), { path: "docs/design.md" });
});

test("a line or line range is split off the file path", () => {
  assert.deepEqual(workspaceFileTarget("Sources/Meoshot.swift:117-121"), {
    path: "Sources/Meoshot.swift",
    line: 117,
    endLine: 121,
  });
  assert.deepEqual(workspaceFileTarget("src/main.ts:12"), {
    path: "src/main.ts",
    line: 12,
    endLine: 12,
  });
  assert.deepEqual(workspaceFileTarget("docs/design.md:12-8"), {
    path: "docs/design.md",
    line: 12,
    endLine: 12,
  });
  assert.deepEqual(workspaceFileTarget("docs/design.md:3#install"), {
    path: "docs/design.md",
    line: 3,
    endLine: 3,
  });
  assert.equal(workspaceFileTarget("docs/design.md:0"), null);
});

test("non-file and workspace-escaping links are not opened", () => {
  for (const href of [
    "",
    "   ",
    "#install",
    "/etc/passwd",
    "//example.com/design.md",
    "\\\\server\\share\\design.md",
    "../outside.md",
    "docs/../outside.md",
    "docs/",
    "https://example.com/design.md",
    "http://example.com/design.md",
    "mailto:me@example.com",
    "file:///Users/me/design.md",
    "C:\\work\\design.md",
    "docs/%E0%A4%A.md",
  ]) {
    assert.equal(workspaceFileTarget(href), null, href);
  }
});

test("inline code names a file when it is a path with a known extension", () => {
  assert.deepEqual(inlineCodeFile("TECH_STACK.md"), { path: "TECH_STACK.md" });
  assert.deepEqual(inlineCodeFile("README.md"), { path: "README.md" });
  assert.deepEqual(inlineCodeFile("package.json"), { path: "package.json" });
  assert.deepEqual(inlineCodeFile("Cargo.toml"), { path: "Cargo.toml" });
  assert.deepEqual(inlineCodeFile("src/main.ts"), { path: "src/main.ts" });
  assert.deepEqual(inlineCodeFile("index.html"), { path: "index.html" });
  assert.deepEqual(inlineCodeFile("./docs/My%20Design.md"), { path: "docs/My Design.md" });
  assert.deepEqual(inlineCodeFile("Sources/Meoshot.swift:117-121"), {
    path: "Sources/Meoshot.swift",
    line: 117,
    endLine: 121,
  });
  assert.deepEqual(inlineCodeFile("src/main.ts:12"), {
    path: "src/main.ts",
    line: 12,
    endLine: 12,
  });
});

test("inline code that is not a file path stays plain", () => {
  for (const text of [
    "npm run build",
    "React.Component",
    "v1.2.3",
    "e.g.",
    "process.env.NODE_ENV",
    "foo.bar",
    "Node.js",
    "Node.js:12",
    "App.tsx",
    "App.tsx:12",
    "TECH_STACK.md ",
    "TECH_STACK",
    "docs",
    "docs/",
    "../outside.md",
    "/etc/passwd",
    "https://example.com/a.md",
    "file:///tmp/a.md",
  ]) {
    assert.equal(inlineCodeFile(text), null, text);
  }
});
