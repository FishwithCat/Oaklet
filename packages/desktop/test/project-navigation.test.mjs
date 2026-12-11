import assert from "node:assert/strict";
import test from "node:test";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { EditorView } from "@uiw/react-codemirror";
import { Window } from "happy-dom";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { createServer } from "vite";

test("Project preserves state across views and Queue hands failed merges to a new Chat", async (t) => {
  const window = new Window();
  const { document } = window;
  Object.assign(globalThis, {
    window,
    document,
    self: window,
    Node: window.Node,
    CSS: window.CSS,
    MutationObserver: window.MutationObserver,
    ResizeObserver: window.ResizeObserver,
    getComputedStyle: window.getComputedStyle.bind(window),
    requestAnimationFrame: window.requestAnimationFrame.bind(window),
    cancelAnimationFrame: window.cancelAnimationFrame.bind(window),
    IS_REACT_ACT_ENVIRONMENT: true,
  });
  const vite = await createServer({
    configFile: false,
    server: { middlewareMode: true },
    ssr: { noExternal: /^@xterm\// },
    appType: "custom",
    logLevel: "silent",
  });
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  t.after(async () => {
    await act(() => root.unmount());
    await vite.close();
    await window.close();
  });

  const workspace = "/project";
  const worktree = "/project-checkout";
  const files = ["alpha.txt", "beta.txt"].map((path) => ({
    path,
    name: path,
    directory: false,
  }));
  const changes = files.map(({ path }) => ({
    path,
    status: "modified",
    unstaged: true,
  }));
  const commits = ["Latest", "Earlier"].map((subject) => ({
    hash: subject,
    shortHash: subject,
    subject,
    body: "",
    author: "Oaklet",
    email: "",
    date: "2026-01-01T00:00:00Z",
    refs: [],
  }));
  const requests = [];
  const task = {
    id: "task-1",
    title: "Merge task",
    status: "done",
    branch: "oaklet-task",
    mergedInto: [],
    steps: [],
    createdAt: 1,
    updatedAt: 1,
  };
  const mergeError = "Commit or stash the changes on main before merging.";
  const mergeChat = { id: "merge-session", workspace, turns: 0, pending: [], items: [] };
  let sessionCount = 0;
  let newLine = "new";
  mockWindows("main");
  mockIPC(
    (command, args) => {
      requests.push([command, args]);
      switch (command) {
        case "load_config":
          return { apiKey: "test", model: "test", theme: "light" };
        case "window_workspace":
          return workspace;
        case "plugin:path|resolve_directory":
          return "/home";
        case "session_create":
          if (++sessionCount > 1) return mergeChat;
          return {
            id: "session",
            workspace,
            title: "Chat",
            turns: 1,
            pending: [],
            items: [
              {
                kind: "assistant",
                text: "See `./beta.txt:2`.",
                streaming: false,
              },
            ],
          };
        case "session_worktree":
          return { directory: args.sessionId === mergeChat.id ? workspace : worktree };
        case "session_send":
          return { session: mergeChat, queued: false };
        case "session_list":
          return [];
        case "task_list":
          return [task];
        case "task_merge_targets":
          return { branches: ["main"], defaultBranch: "main" };
        case "task_merge":
          throw mergeError;
        case "git_branches":
          return {
            branch: "main",
            branches: ["main"],
            hasTrackedChanges: true,
          };
        case "command_allow_all_active":
          return false;
        case "git_changes":
          return changes;
        case "git_log":
          return commits;
        case "git_commit_files":
          return changes;
        case "git_review_diff": {
          const { path } = args.target;
          return `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+${newLine}\n`;
        }
        case "files_list":
          return files;
        case "files_find":
          return files.map(({ path }) => path);
        case "files_read":
          return "first\nsecond\n";
        case "plugin:dialog|message":
          return "Discard";
      }
    },
    { shouldMockEvents: true },
  );

  const { default: App } = await vite.ssrLoadModule("/src/app/App.tsx");
  const find = (selector) => {
    const element = container.querySelector(selector);
    assert.ok(element, `Missing ${selector}`);
    return element;
  };
  const click = (selector) => act(async () => find(selector).click());
  const tab = (label) =>
    `.view-tabs[aria-label="Project views"] button:nth-child(${["Files", "Changes", "Commits"].indexOf(label) + 1})`;
  const assertTab = (label) => {
    assert.equal(find(tab(label)).getAttribute("aria-pressed"), "true");
    assert.equal(find(`section[aria-label="${label}"]`).hidden, false);
  };

  await act(async () => root.render(createElement(App)));
  await click('.sidebar button[aria-label="Project"]');
  assertTab("Files");
  assert.equal(find(`${tab("Changes")} .sc-tab-count`).textContent, "2");

  await act(async () => {
    window.dispatchEvent(
      new window.KeyboardEvent("keydown", { key: "p", metaKey: true }),
    );
  });
  await click('.files-search-row[title="alpha.txt"]');
  const editor = EditorView.findFromDOM(
    await until(() => container.querySelector(".cm-editor")),
  );
  await act(() =>
    editor.dispatch({ changes: { from: 0, insert: "unsaved " } }),
  );
  await click(tab("Changes"));
  assertTab("Changes");
  await click('section[aria-label="Changes"] .change[title="beta.txt"]');
  const diff = find('section[aria-label="Changes"] .diff-scroll');

  await click(tab("Commits"));
  await click(".sc-commit-trigger");
  await click('.sc-commit-option[title="Earlier"]');
  await click(tab("Files"));
  assert.equal(editor.state.doc.toString(), "unsaved first\nsecond\n");
  assert.ok(find(".files-dirty"));
  await click(tab("Changes"));
  assert.equal(find('section[aria-label="Changes"] .diff-scroll'), diff);
  assert.equal(
    find('section[aria-label="Changes"] .change[aria-current="true"]').title,
    "beta.txt",
  );
  newLine = "updated patch";
  await click('button[aria-label="Refresh project"]');
  assert.match(
    find('section[aria-label="Changes"] .diff-scroll').textContent,
    /updated patch/,
  );

  await click(tab("Commits"));
  await click('.sidebar button[aria-label="Chat"]');
  await click('.sidebar button[aria-label="Project"]');
  assertTab("Commits");
  assert.match(
    find(".sc-commit-trigger").getAttribute("aria-label"),
    /Earlier/,
  );

  await click('.sidebar button[aria-label="Chat"]');
  await click('a.file-link[href="beta.txt"]');
  assertTab("Files");
  const linkedEditor = EditorView.findFromDOM(
    find('[aria-label="File contents: beta.txt"] .cm-editor'),
  );
  assert.equal(
    linkedEditor.state.doc.lineAt(linkedEditor.state.selection.main.from)
      .number,
    2,
  );
  assert.ok(
    requests.some(
      ([command, args]) =>
        command === "files_read" &&
        args.workspace === worktree &&
        args.path === "beta.txt",
    ),
  );
  assert.ok(
    requests.some(
      ([command, args]) =>
        command === "git_review_diff" &&
        args.workspace === worktree &&
        args.target.path === "beta.txt",
    ),
  );

  await click('.sidebar button[aria-label="Queue Task"]');
  await click('.queue-actions [aria-haspopup="dialog"]');
  const dialog = find('.queue-merge-modal');
  const action = dialog.querySelector('button.primary');
  assert.equal(action.textContent, "Merge");
  await act(() => action.click());
  assert.equal(dialog.querySelector('[role="alert"]').textContent, mergeError);
  assert.deepEqual([...dialog.querySelectorAll("button")].map((button) => button.textContent), ["Cancel", "Merge by Agent"]);
  await act(() => action.click());

  assert.equal(container.querySelector('.queue-merge-modal'), null);
  assert.equal(find('.chat-pane').hidden, false);
  assert.equal(sessionCount, 2);
  const [sent] = requests.filter(([command]) => command === "session_send");
  assert.equal(sent[1].sessionId, mergeChat.id);
  assert.equal(sent[1].mode, "normal");
  assert.match(sent[1].text, /refs\/heads\/oaklet-task into refs\/heads\/main/);
  assert.ok(sent[1].text.includes(`> ${mergeError}`));
});

async function until(read) {
  for (let attempt = 0; attempt < 50; attempt++) {
    const result = read();
    if (result) return result;
    await act(() => new Promise((resolve) => setTimeout(resolve, 10)));
  }
  assert.fail("Editor did not load");
}
