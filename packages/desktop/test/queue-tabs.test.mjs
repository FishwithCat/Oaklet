import assert from "node:assert/strict";
import test from "node:test";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { Window } from "happy-dom";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { createServer } from "vite";

test("Queue opens step results and offers to merge a completed task", async (t) => {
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
    status: "running",
    note: null,
    commitSha: null,
    sessionId: null,
    attempt: 0,
    summary: "The new file was added.",
  };
  let task = {
    id: "task-1",
    title: "Implement the queue",
    status: "running",
    objective: "Add the queue view.",
    changes: "Add a step reader.",
    steps: [
      step,
      {
        ...step,
        number: 2,
        title: "Check the file",
        summary: null,
        status: "pending",
        sessionId: "session-2",
      },
    ],
    risks: [],
    questions: [],
    sourceSessionId: null,
    sourceSessionTitle: "",
    currentStep: 1,
    branch: null,
    mergedInto: [],
    worktreePath: null,
    error: null,
    createdAt: 2,
    updatedAt: 3,
  };
  const olderTask = {
    ...task,
    id: "older-task",
    title: "Older task",
    status: "ready",
    currentStep: null,
    steps: [],
    createdAt: 1,
    updatedAt: 4,
  };

  mockWindows("main");
  mockIPC(
    (command, args) => {
      switch (command) {
        case "task_list":
          return [task, olderTask];
        case "task_merge_targets":
          assert.deepEqual(args, { taskId: task.id });
          return { branches: ["main", "release"], defaultBranch: "main" };
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );

  const { Queue } = await vite.ssrLoadModule("/src/features/queue/Queue.tsx");
  const loadedSessions = [];
  const merges = [];
  await act(() =>
    root.render(
      createElement(Queue, {
        active: true,
        workspace: "/project",
        onOpenSession: () => {},
        sessions: {},
        loadSession: async (id) => {
          loadedSessions.push(id);
          return false;
        },
        sendToSession: async () => true,
        onCardApproval: () => {},
        onMergeTask: async (taskId, target) => {
          merges.push([taskId, target]);
          return { changed: true, updatedProject: false, cleanupWarning: null };
        },
      }),
    ),
  );
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));

  assert.deepEqual(
    [...container.querySelectorAll(".queue-task-title")].map((title) => title.textContent),
    [task.title, olderTask.title],
  );
  assert.equal(container.querySelector(".queue-list-head select, .queue-actions select"), null);

  const tabs = () => [...container.querySelectorAll('[role="tab"]')];
  assert.deepEqual(
    tabs().map((tab) => tab.textContent),
    ["Tasks", "Overview"],
  );
  const panel = (id) => container.querySelector(`#queue-panel-${id}`);
  const board = panel("tasks");
  const firstCard = board.querySelector('[data-step="1"] button');
  assert.equal(tabs()[0].getAttribute("aria-selected"), "true");
  assert.equal(board.hidden, false);
  assert.equal(container.querySelector("dialog"), null);
  assert.deepEqual(loadedSessions, []);
  assert.match(board.textContent, /In Progress/);

  await act(() => firstCard.click());
  const dialog = container.querySelector("dialog");
  const title = dialog.querySelector("h2");
  const button = (label) => [...dialog.querySelectorAll("button")].find(
    (item) => item.textContent.trim() === label,
  );
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, title);
  assert.equal(board.hidden, false);
  assert.equal(title.textContent, "Add a file");
  assert.match(dialog.textContent, /The new file was added\./);
  assert.match(dialog.textContent, /pnpm test/);
  assert.equal(button("View session"), undefined);
  assert.equal(button("Previous step").disabled, true);

  task = {
    ...task,
    currentStep: 2,
    steps: [
      { ...step, status: "done" },
      { ...task.steps[1], status: "running" },
    ],
  };
  await act(() => container.querySelector('[aria-label="Refresh queue"]').click());
  assert.equal(title.textContent, "Add a file");

  await act(() => button("Next step").click());
  assert.equal(title.textContent, "Check the file");
  assert.equal(button("Next step").disabled, true);
  assert.deepEqual(loadedSessions, []);
  await act(() => button("View session").click());
  assert.equal(dialog.querySelector(".queue-card-chat").parentElement.hidden, false);
  assert.match(dialog.textContent, /Could not load this card's transcript/);
  await act(() => button("Try again").click());
  assert.deepEqual(loadedSessions, ["session-2", "session-2"]);

  await act(() => button("Back to details").click());
  assert.equal(dialog.querySelector(".queue-card-chat").parentElement.hidden, true);
  assert.equal(dialog.querySelector(".queue-card-detail").parentElement.hidden, false);
  await act(() => button("Previous step").click());
  assert.equal(title.textContent, "Add a file");
  await act(() => button("Next step").click());
  assert.equal(dialog.querySelector(".queue-card-detail").parentElement.hidden, false);

  await act(() => dialog.dispatchEvent(new window.Event("cancel", { cancelable: true })));
  assert.equal(board.hidden, false);
  assert.equal(board.querySelector('[data-step="2"]').dataset.selected, "true");
  assert.equal(document.activeElement, board.querySelector('[data-step="1"] button'));
  assert.equal(container.querySelector("dialog"), null);

  await act(() => tabs()[1].click());
  assert.equal(panel("overview").hidden, false);
  assert.match(panel("overview").textContent, /Add the queue view\./);

  assert.equal(container.querySelector(".queue-actions [aria-haspopup='dialog']"), null);
  task = {
    ...task,
    status: "done",
    branch: "oaklet-task",
    steps: task.steps.map((entry) => ({ ...entry, status: "done" })),
  };
  await act(() => container.querySelector('[aria-label="Refresh queue"]').click());
  await act(() => container.querySelector(".queue-actions [aria-haspopup='dialog']").click());
  const mergeDialog = container.querySelector("dialog");
  const target = mergeDialog.querySelector("select");
  assert.equal(mergeDialog.open, true);
  assert.equal(document.activeElement, mergeDialog.querySelector("h2"));
  assert.equal(mergeDialog.querySelector("label").htmlFor, target.id);
  assert.equal(target.value, "main");
  assert.deepEqual(merges, []);
  await act(() => {
    target.value = "release";
    target.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  await act(async () => {
    mergeDialog.querySelector("form").dispatchEvent(
      new window.Event("submit", { bubbles: true, cancelable: true }),
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  assert.deepEqual(merges, [[task.id, "release"]]);
  assert.equal(container.querySelector("dialog"), null);
  assert.match(container.querySelector(".queue-merged").textContent, /Merged into release/);
  assert.equal(container.querySelector(".queue-actions [aria-haspopup='dialog']"), null);
  assert.match(
    container.querySelector(".queue-task.active .queue-task-state").textContent,
    /Merged into release/,
  );
});
