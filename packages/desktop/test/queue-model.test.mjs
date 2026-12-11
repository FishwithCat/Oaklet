import assert from "node:assert/strict";
import test from "node:test";
import {
  blockedBy,
  boardColumns,
  currentStepNumber,
  filterTasks,
  followedStepNumber,
  initialStepNumber,
  priorityLabel,
  relativeTime,
  removeTaskMessage,
  shortSha,
  sortTasks,
  stepColumn,
  stepFileLabel,
  stepStatusLabel,
  taskActions,
  taskCounts,
  taskProgress,
  taskStatusLabel,
} from "../src/features/queue/queue-model.ts";

function makeStep(number, status = "pending", extra = {}) {
  return {
    number,
    title: `Step ${number}`,
    outcome: `Outcome ${number}`,
    files: [],
    components: [],
    dependsOn: [],
    verification: "pnpm test",
    status,
    note: null,
    commitSha: null,
    sessionId: null,
    attempt: 0,
    summary: null,
    ...extra,
  };
}

function makeTask(overrides = {}) {
  return {
    id: "t1",
    title: "Implement the queue",
    status: "ready",
    priority: "normal",
    objective: "Add the queue view.",
    changes: "Add pages and tests.",
    steps: [makeStep(1), makeStep(2)],
    risks: [],
    questions: [],
    sourceSessionId: "s1",
    sourceSessionTitle: "Queue discussion",
    currentStep: null,
    branch: null,
    worktreePath: null,
    error: null,
    createdAt: 1,
    updatedAt: 10,
    ...overrides,
  };
}

test("stepColumn maps progress rows to the four board columns", () => {
  assert.equal(stepColumn(makeStep(1, "pending")), "pending");
  assert.equal(stepColumn(makeStep(1, "pending"), true), "running");
  assert.equal(stepColumn(makeStep(1, "running")), "running");
  assert.equal(stepColumn(makeStep(1, "failed")), "blocked");
  assert.equal(stepColumn(makeStep(1, "done")), "done");
});

test("a running task shows its first unfinished step as in progress", () => {
  const running = makeTask({
    status: "running",
    currentStep: 1,
    steps: [makeStep(1, "pending"), makeStep(2, "pending")],
  });
  assert.equal(currentStepNumber(running), 1);
  assert.equal(
    currentStepNumber(
      makeTask({
        status: "running",
        currentStep: 2,
        steps: [makeStep(1, "done"), makeStep(2, "pending")],
      }),
    ),
    2,
  );
  assert.equal(stepStatusLabel(running.steps[0], true), "Running");
  const columns = boardColumns(running);
  assert.deepEqual(columns[0].steps.map(({ number }) => number), [2]);
  assert.deepEqual(columns[1].steps.map(({ number }) => number), [1]);

  assert.equal(currentStepNumber(makeTask({ status: "paused" })), null);
  assert.equal(
    currentStepNumber(
      makeTask({
        status: "running",
        currentStep: 1,
        steps: [makeStep(1, "running"), makeStep(2, "pending")],
      }),
    ),
    1,
  );
  assert.equal(
    currentStepNumber(
      makeTask({
        status: "running",
        currentStep: null,
        steps: [makeStep(1, "failed"), makeStep(2, "pending")],
      }),
    ),
    null,
  );
});

test("initialStepNumber prefers the current card, then the first unfinished card", () => {
  assert.equal(
    initialStepNumber(
      makeTask({
        status: "running",
        currentStep: 2,
        steps: [makeStep(1, "done"), makeStep(2, "running")],
      }),
    ),
    2,
  );
  assert.equal(
    initialStepNumber(
      makeTask({
        status: "paused",
        steps: [makeStep(1, "done"), makeStep(2, "failed")],
      }),
    ),
    2,
  );
  assert.equal(initialStepNumber(makeTask()), 1);
  assert.equal(
    initialStepNumber(
      makeTask({
        status: "done",
        steps: [makeStep(1, "done"), makeStep(2, "done")],
      }),
    ),
    null,
  );
});

test("followedStepNumber tracks the running card until the user picks another", () => {
  const running = makeTask({
    status: "running",
    currentStep: 2,
    steps: [makeStep(1, "done"), makeStep(2, "running")],
  });
  assert.equal(followedStepNumber(running, 1, true), 2);
  assert.equal(followedStepNumber(running, 1, false), 1);
  assert.equal(followedStepNumber(running, null, true), 2);

  const paused = makeTask({
    status: "paused",
    steps: [makeStep(1, "done"), makeStep(2, "failed")],
  });
  assert.equal(followedStepNumber(paused, 2, true), 2);
  assert.equal(followedStepNumber(paused, 1, false), 1);
});

test("boardColumns keeps the fixed order and sorts each column by step number", () => {
  const task = makeTask({
    steps: [
      makeStep(3, "done"),
      makeStep(1, "pending"),
      makeStep(4, "running"),
      makeStep(2, "failed"),
    ],
  });
  const columns = boardColumns(task);
  assert.deepEqual(
    columns.map(({ id, title, steps }) => ({
      id,
      title,
      numbers: steps.map((step) => step.number),
    })),
    [
      { id: "pending", title: "Pending", numbers: [1] },
      { id: "running", title: "In Progress", numbers: [4] },
      { id: "blocked", title: "Blocked", numbers: [2] },
      { id: "done", title: "Done", numbers: [3] },
    ],
  );
});

test("blockedBy includes unfinished dependencies and strict-order predecessors", () => {
  const task = makeTask({
    steps: [
      makeStep(1, "done"),
      makeStep(2, "pending"),
      makeStep(3, "pending", { dependsOn: [1] }),
      makeStep(4, "pending", { dependsOn: [2] }),
    ],
  });
  const [, second, third, fourth] = task.steps;
  assert.deepEqual(blockedBy(second, task), []);
  assert.deepEqual(blockedBy(third, task), [2]);
  assert.deepEqual(blockedBy(fourth, task), [2, 3]);
  assert.deepEqual(blockedBy(makeStep(1, "done"), task), []);
});

test("taskProgress counts only completed steps", () => {
  const task = makeTask({
    steps: [
      makeStep(1, "done"),
      makeStep(2, "done"),
      makeStep(3, "failed"),
      makeStep(4, "pending"),
    ],
  });
  assert.deepEqual(taskProgress(task), { done: 2, total: 4 });
  assert.deepEqual(taskProgress(makeTask({ steps: [] })), { done: 0, total: 0 });
});

test("taskActions follows the task status", () => {
  assert.deepEqual(taskActions(makeTask({ status: "ready" })), ["execute", "remove"]);
  assert.deepEqual(taskActions(makeTask({ status: "running" })), ["stop"]);
  assert.deepEqual(taskActions(makeTask({ status: "paused" })), ["continue", "remove"]);
  assert.deepEqual(taskActions(makeTask({ status: "done" })), ["remove"]);
});

test("removeTaskMessage names the branch and the remote branches it keeps", () => {
  assert.match(removeTaskMessage(makeTask()), /plan and steps/);
  const done = makeTask({ status: "done", branch: "oaklet/queue" });
  const message = removeTaskMessage(done);
  assert.match(message, /card sessions/);
  assert.match(message, /oaklet\/queue/);
  assert.match(message, /remote branches are kept/i);
  assert.doesNotMatch(removeTaskMessage(makeTask({ status: "paused" })), /local branch/);
});

test("sortTasks prioritizes running work then urgency, and newest by update time", () => {
  const tasks = [
    makeTask({ id: "low", status: "ready", priority: "low", updatedAt: 50 }),
    makeTask({ id: "urgent", status: "done", priority: "urgent", updatedAt: 10 }),
    makeTask({ id: "running", status: "running", priority: "normal", updatedAt: 1 }),
    makeTask({ id: "high", status: "paused", priority: "high", updatedAt: 20 }),
    makeTask({ id: "normal", status: "ready", priority: "normal", updatedAt: 30 }),
  ];
  const original = tasks.map(({ id }) => id);
  assert.deepEqual(sortTasks(tasks, "priority").map(({ id }) => id), [
    "running", "urgent", "high", "normal", "low",
  ]);
  assert.deepEqual(sortTasks(tasks, "newest").map(({ id }) => id), [
    "low", "normal", "high", "urgent", "running",
  ]);
  assert.deepEqual(tasks.map(({ id }) => id), original);
});

test("filterTasks and taskCounts keep an all bucket", () => {
  const tasks = [
    makeTask({ id: "a", status: "ready" }),
    makeTask({ id: "b", status: "ready" }),
    makeTask({ id: "c", status: "running" }),
    makeTask({ id: "d", status: "paused" }),
    makeTask({ id: "e", status: "done" }),
  ];
  assert.deepEqual(taskCounts(tasks), {
    all: 5, ready: 2, running: 1, paused: 1, done: 1,
  });
  assert.deepEqual(filterTasks(tasks, "all").map(({ id }) => id), ["a", "b", "c", "d", "e"]);
  assert.deepEqual(filterTasks(tasks, "ready").map(({ id }) => id), ["a", "b"]);
  assert.deepEqual(filterTasks([], "paused"), []);
});

test("labels distinguish a failed step from a paused task", () => {
  assert.equal(priorityLabel("urgent"), "Urgent");
  assert.equal(priorityLabel("normal"), "Normal");
  assert.equal(taskStatusLabel("paused"), "Paused");
  assert.equal(stepStatusLabel(makeStep(1, "failed")), "Blocked");
  assert.equal(stepStatusLabel(makeStep(1, "running")), "Running");
  assert.equal(stepStatusLabel(makeStep(1, "done")), "Done");
  assert.equal(stepStatusLabel(makeStep(1, "pending")), "Pending");
});

test("an empty task, an all-done task, and a failed-only task keep the board stable", () => {
  const empty = boardColumns(makeTask({ steps: [] }));
  assert.equal(empty.length, 4);
  assert.ok(empty.every(({ steps }) => steps.length === 0));

  const done = boardColumns(makeTask({
    status: "done",
    steps: [makeStep(1, "done"), makeStep(2, "done")],
  }));
  assert.deepEqual(done[3].steps.map(({ number }) => number), [1, 2]);

  const failed = boardColumns(makeTask({
    status: "paused",
    steps: [makeStep(1, "done"), makeStep(2, "failed", { note: "Tests failed" })],
  }));
  assert.deepEqual(failed[2].steps.map(({ number }) => number), [2]);
  assert.equal(failed[2].steps[0].note, "Tests failed");
});

test("relativeTime, shortSha, and file labels stay compact", () => {
  const now = Date.UTC(2026, 4, 20, 12, 0, 0);
  assert.equal(relativeTime(now - 5_000, now), "just now");
  assert.equal(relativeTime(now - 3 * 60_000, now), "3m ago");
  assert.equal(relativeTime(now - 2 * 3_600_000, now), "2h ago");
  assert.equal(relativeTime(now - 3 * 86_400_000, now), "3d ago");
  assert.equal(relativeTime(Date.UTC(2026, 0, 2), now), "2026-01-02");
  assert.equal(shortSha("abcdef1234567890"), "abcdef1");
  assert.equal(stepFileLabel(0), "0 files");
  assert.equal(stepFileLabel(1), "1 file");
  assert.equal(stepFileLabel(3), "3 files");
});
