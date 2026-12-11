import assert from "node:assert/strict";
import test from "node:test";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { Window } from "happy-dom";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { createServer } from "vite";

test("Queue separates the task board, card chat, and card detail into tabs", async (t) => {
  const window = new Window();
  const { document } = window;
  Object.assign(globalThis, {
    window,
    document,
    IS_REACT_ACT_ENVIRONMENT: true,
  });

  const vite = await createServer({
    configFile: false,
    server: { middlewareMode: true },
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

  const step = {
    number: 1,
    title: "Add a file",
    outcome: "The file is committed.",
    files: [],
    components: [],
    dependsOn: [],
    verification: "pnpm test",
    status: "done",
    note: null,
    commitSha: null,
    sessionId: null,
    attempt: 0,
    summary: null,
  };
  const task = {
    id: "task-1",
    title: "Implement the queue",
    status: "done",
    priority: "normal",
    objective: "Add the queue view.",
    changes: "Split the detail into tabs.",
    steps: [step],
    risks: [],
    questions: [],
    sourceSessionId: null,
    sourceSessionTitle: "",
    currentStep: null,
    branch: null,
    worktreePath: null,
    error: null,
    createdAt: 1,
    updatedAt: 2,
  };

  mockWindows("main");
  mockIPC(
    (command) => {
      switch (command) {
        case "task_list":
          return [task];
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );

  const { Queue } = await vite.ssrLoadModule("/src/features/queue/Queue.tsx");
  await act(() =>
    root.render(
      createElement(Queue, {
        active: true,
        workspace: "/project",
        onOpenSession: () => {},
        sessions: {},
        loadSession: async () => true,
        sendToSession: async () => true,
        onCardApproval: () => {},
      }),
    ),
  );
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));

  const tabs = [...container.querySelectorAll('[role="tab"]')];
  assert.deepEqual(
    tabs.map((tab) => tab.textContent),
    ["Tasks", "Chat", "Detail"],
  );
  const panel = (id) => container.querySelector(`#queue-panel-${id}`);
  assert.equal(tabs[0].getAttribute("aria-selected"), "true");
  assert.equal(panel("tasks").hidden, false);
  assert.equal(panel("chat").hidden, true);
  assert.equal(panel("detail").hidden, true);
  assert.match(panel("tasks").textContent, /In Progress/);

  await act(() => container.querySelector(".queue-step-main").click());
  assert.equal(tabs[0].getAttribute("aria-selected"), "false");
  assert.equal(tabs[1].getAttribute("aria-selected"), "true");
  assert.equal(panel("tasks").hidden, true);
  assert.equal(panel("chat").hidden, false);
  assert.match(panel("chat").textContent, /Add a file/);
  assert.match(
    panel("chat").textContent,
    /No transcript was recorded for this card\./,
  );

  await act(() => tabs[0].click());
  assert.equal(tabs[0].getAttribute("aria-selected"), "true");
  assert.equal(panel("tasks").hidden, false);
  assert.equal(panel("chat").hidden, true);

  await act(() => tabs[2].click());
  assert.equal(tabs[2].getAttribute("aria-selected"), "true");
  assert.equal(panel("chat").hidden, true);
  assert.equal(panel("detail").hidden, false);
  assert.match(panel("detail").textContent, /Add the queue view\./);
  assert.match(panel("detail").textContent, /The file is committed\./);
});
