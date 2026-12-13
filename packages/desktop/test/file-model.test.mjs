import test from "node:test";
import assert from "node:assert/strict";
import {
  absolutePath,
  ancestorDirectories,
  breadcrumbParts,
  changeMarkers,
  fileTreeRows,
  isMarkdownPath,
  isWindowsPath,
  lineSeparator,
  editorText,
  pathWithin,
  savedText,
  treeKey,
} from "../src/features/files/file-model.ts";

test("breadcrumbs start at the workspace root and split workspace-relative paths on slashes", () => {
  assert.deepEqual(breadcrumbParts("/Users/me/acorn", "src/styles/theme.css"), [
    "acorn",
    "src",
    "styles",
    "theme.css",
  ]);
  assert.deepEqual(breadcrumbParts("C:\\work\\acorn\\", "src/main.ts"), [
    "acorn",
    "src",
    "main.ts",
  ]);
  assert.deepEqual(breadcrumbParts("/Users/me/a\\b", "c\\d.txt"), ["a\\b", "c\\d.txt"]);
});

test("copied paths join the workspace root with the platform separator", () => {
  assert.equal(absolutePath("/Users/me/acorn", "src/main.ts"), "/Users/me/acorn/src/main.ts");
  assert.equal(absolutePath("/Users/me/acorn/", "src/main.ts"), "/Users/me/acorn/src/main.ts");
  assert.equal(absolutePath("/", "README.md"), "/README.md");
  assert.equal(absolutePath("/Users/me/a\\b", "c\\d.txt"), "/Users/me/a\\b/c\\d.txt");
  assert.equal(absolutePath("C:\\work\\acorn", "src/main.ts"), "C:\\work\\acorn\\src\\main.ts");
  assert.equal(absolutePath("C:\\work\\acorn\\", "README.md"), "C:\\work\\acorn\\README.md");
  assert.equal(absolutePath("/Users/me/acorn", "."), "/Users/me/acorn");
});

test("path mutations affect exactly the entry and its descendants", () => {
  assert.equal(pathWithin("src", "src"), true);
  assert.equal(pathWithin("src/components/App.tsx", "src"), true);
  assert.equal(pathWithin("src-old/App.tsx", "src"), false);
  assert.equal(pathWithin("src\\App.tsx", "src"), false);
});

test("only absolute Windows roots treat a backslash as a separator", () => {
  assert.equal(isWindowsPath("C:\\work\\acorn"), true);
  assert.equal(isWindowsPath("C:/work/acorn"), true);
  assert.equal(isWindowsPath("\\\\server\\share\\acorn"), true);
  assert.equal(isWindowsPath("/Users/me/acorn"), false);
  assert.equal(isWindowsPath("src/main.ts"), false);
});

test("change markers index files and their ancestor folders", () => {
  const markers = changeMarkers([
    { path: "src/styles/theme.css", status: "modified" },
    { path: "src/main.ts", status: "added" },
    { path: "README.md", status: "untracked" },
  ]);
  assert.deepEqual([...markers.folders].sort(), ["src", "src/styles"]);
  assert.equal(markers.files.get(treeKey("src/main.ts")).status, "added");
  assert.equal(markers.files.get("src/styles/theme.css").status, "modified");
  assert.equal(markers.files.get("README.md").status, "untracked");
  assert.equal(markers.files.size, 3);
});

test("a file named with a backslash stays distinct from a nested file", () => {
  assert.equal(treeKey("a\\b.txt"), "a\\b.txt");
  assert.equal(treeKey("a/b.txt"), "a/b.txt");
  assert.notEqual(treeKey("a\\b.txt"), treeKey("a/b.txt"));

  const markers = changeMarkers([
    { path: "a\\b.txt", status: "modified" },
    { path: "a/b.txt", status: "added" },
  ]);
  assert.deepEqual([...markers.folders], ["a"]);
  assert.equal(markers.files.size, 2);
  assert.equal(markers.files.get("a\\b.txt").status, "modified");
  assert.equal(markers.files.get("a/b.txt").status, "added");
});

test("tree reveals only expanded branches and preserves nested expansion", () => {
  const folder = (path) => ({ path, name: path.split("/").pop(), directory: true });
  const file = (path) => ({ path, name: path.split("/").pop(), directory: false });
  const directories = {
    ".": [folder("src"), file("README.md")],
    src: [folder("src/features"), file("src/main.ts")],
    "src/features": [file("src/features/chat.ts")],
  };
  const expanded = new Set([".", "src", "src/features"]);
  assert.deepEqual(
    fileTreeRows(directories, expanded).map(({ entry, depth, parent }) => [
      entry.path,
      depth,
      parent,
    ]),
    [
      ["src", 0, "."],
      ["src/features", 1, "src"],
      ["src/features/chat.ts", 2, "src/features"],
      ["src/main.ts", 1, "src"],
      ["README.md", 0, "."],
    ],
  );
  assert.equal(fileTreeRows(directories, expanded)[3].position, 2);
  assert.equal(fileTreeRows(directories, expanded)[3].siblings, 2);
  expanded.delete(".");
  assert.deepEqual(fileTreeRows(directories, expanded), []);
  expanded.add(".");
  assert.equal(fileTreeRows(directories, expanded).length, 5);
  expanded.delete("src");
  assert.deepEqual(
    fileTreeRows(directories, expanded).map(({ entry }) => entry.path),
    ["src", "README.md"],
  );
  expanded.add("src");
  assert.equal(fileTreeRows(directories, expanded)[2].entry.path, "src/features/chat.ts");
  assert.equal(fileTreeRows({ ...directories, ".": [] }, expanded).length, 0);
  assert.equal(fileTreeRows({ ".": [folder("new")] }, new Set([".", "new"])).length, 1);
  assert.deepEqual(fileTreeRows({}, expanded), []);
});

test("revealing a file expands every folder from the root to its parent", () => {
  assert.deepEqual(ancestorDirectories("packages/core/src/agent/refactor.rs"), [
    ".",
    "packages",
    "packages/core",
    "packages/core/src",
    "packages/core/src/agent",
  ]);
  assert.deepEqual(ancestorDirectories("README.md"), ["."]);
  assert.deepEqual(ancestorDirectories("src\\main.ts"), ["."]);

  const folder = (path) => ({ path, name: path.split("/").pop(), directory: true });
  const file = (path) => ({ path, name: path.split("/").pop(), directory: false });
  const directories = {
    ".": [folder("src")],
    src: [folder("src/features")],
    "src/features": [file("src/features/chat.ts")],
  };
  const expanded = new Set(ancestorDirectories("src/features/chat.ts"));
  assert.deepEqual(
    fileTreeRows(directories, expanded).map(({ entry }) => entry.path),
    ["src", "src/features", "src/features/chat.ts"],
  );
});

test("markdown preview applies to md and mdx paths only", () => {
  assert.equal(isMarkdownPath("README.md"), true);
  assert.equal(isMarkdownPath("docs/Guide.MDX"), true);
  assert.equal(isMarkdownPath("C:\\docs\\Guide.Md"), true);
  assert.equal(isMarkdownPath("docs/design.markdown"), false);
  assert.equal(isMarkdownPath("docs/design.md.txt"), false);
  assert.equal(isMarkdownPath("docs/mdx"), false);
});

test("preserves CRLF and keeps mixed endings literal", () => {
  assert.equal(lineSeparator("a\r\nb\r\n"), "\r\n");
  assert.equal(lineSeparator("a\nb\n"), "\n");
  assert.equal(lineSeparator("a\r\nb\n"), "\n");
  assert.equal(lineSeparator(""), "\n");
});

// Exercise the editor's actual text representation, including mixed line endings.
test("editing preserves existing line endings and Unicode", async () => {
  const { EditorState } = await import("@codemirror/state");
  for (const original of ["one\r\ntwo\r\n", "one\ntwo\n", "one\r\ntwo\n", "one\rtwo", ""]) {
    const state = EditorState.create({
      doc: editorText(original),
      extensions: EditorState.lineSeparator.of("\n"),
    });
    assert.equal(savedText(state.doc.toString(), original), original);
    const edited = state.update({ changes: { from: 0, to: 0, insert: "你好" } }).state;
    assert.equal(savedText(edited.doc.toString(), original), "你好" + original);
  }
});
