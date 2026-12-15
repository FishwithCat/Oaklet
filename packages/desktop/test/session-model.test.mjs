import assert from "node:assert/strict";
import test from "node:test";
import {
  accumulateUsage,
  applyAcceptedSend,
  appendNotice,
  applyApproval,
  applyApprovalResolved,
  applyContext,
  applyDeltas,
  applyEditedSend,
  applyPending,
  applyRecorded,
  applySteered,
  applyStreamReset,
  applyToolResult,
  applyToolStart,
  mergeWindow,
  prependWindow,
  settleRun,
  tabStatus,
  toChatTabInfo,
  totalUsage,
  withItems,
} from "../src/features/chat/session-model.ts";

const session = (overrides = {}) => ({
  id: "session-1",
  title: "",
  updatedAt: 1,
  turns: 0,
  items: [],
  pending: [],
  pendingRevision: 0,
  firstSeq: null,
  hasMore: false,
  context: null,
  running: true,
  blocked: false,
  compacting: false,
  activeRunId: null,
  ...overrides,
});

test("a card job notice survives a stale terminal snapshot and stays read-only", () => {
  const first = { kind: "user", text: "Card brief", seq: 1 };
  const notice = { kind: "notice", tone: "muted", text: "Job finished.", seq: 3, cardJob: true };
  const tab = session({ firstSeq: 1, items: [first] });
  const live = applyRecorded(tab, notice);
  const finished = mergeWindow(live, session({ firstSeq: 1, items: [first], running: false }));
  assert.equal(finished.running, false);
  assert.deepEqual(finished.items, [first, notice]);
  assert.equal(applyRecorded(finished, notice), finished);
  assert.deepEqual(
    mergeWindow(finished, session({ firstSeq: 1, items: [first, notice], running: false })).items,
    [first, notice],
  );
});

const delta = (kind, text, runId = "run-1") => ({
  kind,
  sessionId: "session-1",
  runId,
  text,
});

test("an edit installs the saved prefix while preserving an early reply", () => {
  const message = { kind: "user", seq: 3, text: "edited" };
  const refreshed = { kind: "assistant", seq: 2, text: "retained" };
  const old = { kind: "user", seq: 1, text: "old page" };
  const edited = session({
    items: [refreshed, message],
    firstSeq: 2,
    hasMore: true,
    activeRunId: "run-1",
    title: "updated",
    turns: 2,
  });
  const initial = session({
    items: [old, message],
    firstSeq: 1,
    turns: 4,
  });
  const streaming = applyDeltas(initial, "run-1", [delta("assistant", "early")]);
  const running = applyEditedSend(streaming, edited, 3);
  assert.deepEqual(running.items, [old, refreshed, message, streaming.items.at(-1)]);
  assert.equal(running.turns, 2);
  assert.equal(running.title, "updated");

  const reply = { kind: "assistant", seq: 4, text: "finished" };
  const terminal = session({
    items: [old, message, reply],
    firstSeq: 1,
    running: false,
    turns: 2,
  });
  const finished = applyEditedSend(terminal, edited, 3);
  assert.deepEqual(finished.items, [old, refreshed, message, reply]);
  assert.equal(finished.running, false);
});

test("withItems keeps the blocked flag in sync with awaiting tools", () => {
  const items = [
    { kind: "tool", runId: "run-1", id: "t1", name: "run_command", status: "awaiting" },
  ];
  assert.equal(withItems(session(), items).blocked, true);
  assert.equal(
    withItems(session(), [
      { kind: "tool", runId: "run-1", id: "t1", name: "run_command", status: "ok" },
    ]).blocked,
    false,
  );
});

test("applyContext records the latest gauge and its breakdown", () => {
  const segments = [
    { kind: "conversation", tokens: 9000 },
    { kind: "tool_results", tokens: 3000 },
  ];
  const updated = applyContext(session(), {
    used: 12000,
    window: 262144,
    segments,
  });

  assert.deepEqual(updated.context, {
    used: 12000,
    window: 262144,
    segments,
  });
  assert.deepEqual(updated.items, []);
});

test("applyPending replaces the queue without touching the transcript", () => {
  const pending = [{ id: "p1", mode: "steer", text: "go left" }];
  const queue = { pending, pendingRevision: 1 };
  const updated = applyPending(
    session({ items: [{ kind: "assistant", text: "working", streaming: true }] }),
    queue,
  );

  assert.deepEqual(updated.pending, pending);
  assert.equal(updated.items.length, 1);
  assert.equal(updated.running, true);

  const compacting = applyPending(session({ running: false, compacting: true }), queue);
  assert.equal(compacting.running, false);
  assert.deepEqual(compacting.pending, pending);
});

test("applySteered moves claimed messages to the end of the thread", () => {
  const pending = [{ id: "p2", mode: "steer", text: "later" }];
  const updated = applySteered(
    session({ items: [{ kind: "assistant", text: "working", streaming: true }] }),
    "run-1",
    [{ kind: "user", text: "go left" }],
    { pending, pendingRevision: 2 },
  );

  assert.deepEqual(updated.pending, pending);
  assert.deepEqual(
    updated.items.map((item) => item.kind),
    ["assistant", "user"],
  );
  assert.equal(updated.activeRunId, "run-1");
});

test("a queued steer merges the authoritative queue without replacing the stream", () => {
  const streaming = [{ kind: "assistant", text: "working", streaming: true }];
  const pending = [{ id: "p1", mode: "steer", text: "go left" }];
  const current = session({
    items: streaming,
    running: true,
    activeRunId: "run-1",
  });
  const updated = applyAcceptedSend(
    current,
    "steer",
    session({
      items: [],
      pending,
      pendingRevision: 1,
      running: true,
      activeRunId: "run-1",
    }),
    true,
  );

  assert.deepEqual(updated.items, streaming);
  assert.deepEqual(updated.pending, pending);
  assert.equal(updated.activeRunId, "run-1");
});

test("a delayed enqueue event and send response cannot bring back a delivered steer", () => {
  const accepted = session({
    activeRunId: "run-1",
    pending: [{ id: "p1", mode: "steer", text: "same text" }],
    pendingRevision: 1,
  });
  const delivered = { kind: "user", text: "same text" };
  const remaining = { id: "p2", mode: "queue", text: "same text" };
  const current = applySteered(accepted, "run-1", [delivered], {
    pending: [remaining],
    pendingRevision: 3,
  });

  const afterEvent = applyPending(current, accepted);
  const afterResponse = applyAcceptedSend(afterEvent, "steer", accepted, true);
  assert.deepEqual(afterResponse.pending, [remaining]);
  assert.deepEqual(afterResponse.items, [delivered]);
});

test("a queued send response cannot restore the queue or run after its follow-up starts", () => {
  const accepted = session({
    activeRunId: "run-1",
    pending: [{ id: "p1", mode: "queue", text: "next" }],
    pendingRevision: 1,
  });
  const followUp = session({
    activeRunId: "run-2",
    items: [{ kind: "user", seq: 2, text: "next" }],
    firstSeq: 2,
    pendingRevision: 2,
  });
  const current = mergeWindow(accepted, followUp);
  assert.equal(applyAcceptedSend(current, "steer", accepted, true), current);
  assert.deepEqual(mergeWindow(current, accepted).pending, []);
});

test("a steer that starts a run brings its user turn into the thread", () => {
  const updated = applyAcceptedSend(
    session({ running: true, activeRunId: "old-run" }),
    "steer",
    session({
      items: [{ kind: "user", text: "go", seq: 1 }],
      firstSeq: 1,
      running: true,
      activeRunId: "new-run",
    }),
    false,
  );

  assert.deepEqual(updated.items, [{ kind: "user", text: "go", seq: 1 }]);
  assert.equal(updated.activeRunId, "new-run");
});

test("a message accepted during compaction waits without a run", () => {
  const pending = [{ id: "p1", mode: "steer", text: "after compaction" }];
  const updated = applyAcceptedSend(
    session({ running: false, compacting: true, turns: 2, firstSeq: 1 }),
    "steer",
    session({
      pending,
      pendingRevision: 1,
      turns: 2,
      firstSeq: 1,
      running: false,
      compacting: true,
    }),
    true,
  );

  assert.deepEqual(updated.pending, pending);
  assert.equal(updated.running, false);
  assert.equal(updated.compacting, true);
});

test("mergeWindow brings the pending queue from the persisted view", () => {
  const pending = [{ id: "p1", mode: "steer", text: "go left" }];
  const merged = mergeWindow(session(), session({ pending, firstSeq: 1, items: [] }));

  assert.deepEqual(merged.pending, pending);
});

test("tab usage accumulates across runs instead of resetting on send", () => {
  const run1Step1 = {
    promptTokens: 1000,
    completionTokens: 10,
    cacheHitTokens: 600,
    cacheMissTokens: 400,
    steps: 1,
  };
  const run1Step2 = {
    promptTokens: 2500,
    completionTokens: 25,
    cacheHitTokens: 2000,
    cacheMissTokens: 500,
    steps: 2,
  };
  const run2Step1 = {
    promptTokens: 3000,
    completionTokens: 30,
    cacheHitTokens: 2500,
    cacheMissTokens: 500,
    steps: 1,
  };
  const run2Step2 = {
    promptTokens: 7000,
    completionTokens: 70,
    cacheHitTokens: 5000,
    cacheMissTokens: 2000,
    steps: 2,
  };

  const first = accumulateUsage(undefined, "run-1", run1Step1);
  assert.deepEqual(totalUsage(first), run1Step1);
  assert.deepEqual(first.lastStep, {
    promptTokens: 1000,
    completionTokens: 10,
    cacheHitTokens: 600,
    cacheMissTokens: 400,
  });

  // A later event for the same run is cumulative, so it replaces the step.
  const second = accumulateUsage(first, "run-1", run1Step2);
  assert.deepEqual(totalUsage(second), run1Step2);
  assert.deepEqual(second.lastStep, {
    promptTokens: 1500,
    completionTokens: 15,
    cacheHitTokens: 1400,
    cacheMissTokens: 100,
  });

  // A new run settles the previous one and starts from the running total.
  const third = accumulateUsage(second, "run-2", run2Step1);
  assert.deepEqual(totalUsage(third), {
    promptTokens: 5500,
    completionTokens: 55,
    cacheHitTokens: 4500,
    cacheMissTokens: 1000,
    steps: 3,
  });
  assert.deepEqual(third.settled, run1Step2);
  assert.deepEqual(third.current, run2Step1);
  assert.deepEqual(third.lastStep, {
    promptTokens: 3000,
    completionTokens: 30,
    cacheHitTokens: 2500,
    cacheMissTokens: 500,
  });

  const fourth = accumulateUsage(third, "run-2", run2Step2);
  assert.deepEqual(totalUsage(fourth), {
    promptTokens: 9500,
    completionTokens: 95,
    cacheHitTokens: 7000,
    cacheMissTokens: 2500,
    steps: 4,
  });
  assert.deepEqual(fourth.lastStep, {
    promptTokens: 4000,
    completionTokens: 40,
    cacheHitTokens: 2500,
    cacheMissTokens: 1500,
  });
  // A duplicate snapshot does not reset the cache share to zero.
  const same = accumulateUsage(fourth, "run-2", run2Step2);
  assert.deepEqual(same.lastStep, fourth.lastStep);
});

test("tabStatus ranks a blocked tool above running, done, and idle", () => {
  assert.equal(tabStatus(session()), "working");
  assert.equal(tabStatus(session({ running: false, turns: 1 })), "done");
  assert.equal(tabStatus(session({ running: false })), "idle");
  assert.equal(
    tabStatus(
      session({
        items: [
          { kind: "tool", runId: "run-1", id: "tool-1", name: "run_command", status: "awaiting" },
        ],
      }),
    ),
    "block",
  );
  assert.deepEqual(toChatTabInfo(session({ running: false }), 3), {
    id: "session-1",
    title: "Chat 3",
    running: false,
    status: "idle",
  });
});

test("applyDeltas merges adjacent assistant output and sets the active run", () => {
  const next = applyDeltas(session(), "run-1", [
    delta("assistant", "Hel"),
    delta("assistant", "lo"),
  ]);

  assert.deepEqual(next.items, [
    { kind: "assistant", runId: "run-1", text: "Hello", streaming: true },
  ]);
  assert.equal(next.activeRunId, "run-1");
  assert.equal(next.running, true);
});

test("applyDeltas carries the latest token throughput", () => {
  const first = applyDeltas(
    session(),
    "run-1",
    [{ ...delta("assistant", "Hel"), tokensPerSecond: 40.5 }],
    1000,
  );
  assert.equal(first.tokensPerSecond, 40.5);

  const second = applyDeltas(
    first,
    "run-1",
    [
      { ...delta("assistant", "lo"), tokensPerSecond: 42.25 },
      delta("assistant", "!"),
    ],
    2000,
  );
  assert.equal(second.tokensPerSecond, 42.25);
});

test("mergeWindow preserves throughput when the terminal snapshot omits it", () => {
  const current = session({ tokensPerSecond: 42.5 });
  const merged = mergeWindow(current, session({ tokensPerSecond: null }));
  assert.equal(merged.tokensPerSecond, 42.5);
  const live = mergeWindow(current, session({ tokensPerSecond: 30.25 }));
  assert.equal(live.tokensPerSecond, 30.25);
});

test("applyDeltas settles a stream at a kind or run boundary", () => {
  const first = applyDeltas(session(), "run-1", [
    delta("reasoning", "first"),
    delta("reasoning", " thought"),
  ]);
  const second = applyDeltas(first, "run-2", [delta("reasoning", "second", "run-2")]);

  assert.deepEqual(
    second.items.map((item) => [item.kind, item.text, item.streaming]),
    [
      ["reasoning", "first thought", false],
      ["reasoning", "second", true],
    ],
  );
  assert.equal(second.activeRunId, "run-2");
});

test("applyStreamReset drops only the retried run's streaming rows", () => {
  const tool = {
    kind: "tool",
    runId: "run-1",
    id: "tool-1",
    name: "read_file",
    status: "ok",
  };
  const settled = {
    kind: "reasoning",
    runId: "run-1",
    text: "kept",
    streaming: false,
  };
  const partial = applyDeltas(session({ items: [tool, settled] }), "run-1", [
    delta("reasoning", "partial"),
  ]);
  const reset = applyStreamReset(partial, "run-1");

  assert.deepEqual(reset.items, [tool, settled]);
  assert.equal(reset.running, true);
  assert.equal(reset.activeRunId, "run-1");
});

test("applyToolStart settles the current stream before appending the tool", () => {
  const streaming = applyDeltas(session(), "run-1", [delta("assistant", "checking")]);
  const next = applyToolStart(
    streaming,
    { runId: "run-1", id: "tool-1", name: "read_file", summary: "a.ts" },
    1000,
  );

  assert.deepEqual(next.items, [
    { kind: "assistant", runId: "run-1", text: "checking", streaming: false },
    {
      kind: "tool",
      runId: "run-1",
      id: "tool-1",
      name: "read_file",
      status: "pending",
      summary: "a.ts",
      startedAt: 1000,
    },
  ]);
  assert.equal(next.activeRunId, "run-1");
});

test("thinking starts once and stops before the reply or tool runs", () => {
  const first = applyDeltas(session(), "run-1", [delta("reasoning", "first")], 1000);
  const next = applyDeltas(first, "run-1", [delta("reasoning", " thought")], 1500);
  assert.equal(next.items[0].startedAt, 1000);

  const reply = applyDeltas(next, "run-1", [delta("assistant", "answer")], 2500);
  assert.equal(reply.items[0].durationMs, 1500);
  assert.equal(reply.items[0].startedAt, undefined);
  const continued = applyDeltas(reply, "run-1", [delta("assistant", " more")], 5000);
  assert.equal(continued.items[0].durationMs, 1500);

  const tool = applyToolStart(
    next,
    {
      runId: "run-1",
      id: "tool-1",
      name: "run_command",
      summary: "ls",
    },
    3000,
  );
  assert.equal(tool.items[0].durationMs, 2000);
  assert.equal(tool.items[0].streaming, false);
  const stopped = settleRun(next);
  assert.equal(stopped.items[0].streaming, false);
  assert.equal(typeof stopped.items[0].durationMs, "number");
});

test("applyToolResult records success or failure and the elapsed time", () => {
  const started = applyToolStart(
    session(),
    { runId: "run-1", id: "tool-1", name: "run_command", summary: "ls" },
    1000,
  );
  const finished = applyToolResult(
    started,
    { runId: "run-1", id: "tool-1", ok: true, output: "ok" },
    1500,
  );

  assert.equal(finished.items[0].status, "ok");
  assert.equal(finished.items[0].output, "ok");
  assert.equal(finished.items[0].durationMs, 500);
  assert.equal(finished.items[0].startedAt, undefined);

  const failed = applyToolResult(
    started,
    { runId: "run-1", id: "tool-1", ok: false, output: "no" },
    1750,
  );
  assert.equal(failed.items[0].status, "error");
  assert.equal(failed.items[0].durationMs, 750);
});

test("applyToolResult carries a process outcome and clears it for older rows", () => {
  const started = applyToolStart(
    session(),
    { runId: "run-1", id: "tool-1", name: "run_command", summary: "cargo test" },
    1000,
  );
  const failed = applyToolResult(
    started,
    {
      runId: "run-1",
      id: "tool-1",
      ok: false,
      output: "Exit code 101.\nfailed",
      outcome: { kind: "exited", code: 101 },
    },
    1500,
  );
  assert.equal(failed.items[0].status, "error");
  assert.deepEqual(failed.items[0].outcome, { kind: "exited", code: 101 });

  const legacy = applyToolResult(
    failed,
    { runId: "run-1", id: "tool-1", ok: true, output: "ok" },
    2000,
  );
  assert.equal(legacy.items[0].status, "ok");
  assert.equal(legacy.items[0].outcome, undefined);
});

test("reused tool IDs cannot overwrite another run's output or approval", () => {
  const previous = {
    kind: "tool",
    runId: "previous-run",
    id: "call_0",
    name: "run_command",
    status: "ok",
    output: "previous output",
    diffs: [{ path: "old.txt", oldText: null, newText: "old" }],
  };
  const started = applyToolStart(
    session({ items: [previous] }),
    {
      runId: "current-run",
      id: "call_0",
      name: "run_command",
      summary: "echo current",
    },
    1000,
  );
  const awaiting = applyApproval(started, {
    runId: "current-run",
    id: "call_0",
    requestId: "current-approval",
    prompt: "Run?",
    detail: "echo current",
  });
  assert.equal(awaiting.items[0], previous);
  assert.equal(awaiting.items[1].requestId, "current-approval");
  const allowed = applyApprovalResolved(
    awaiting,
    {
      runId: "current-run",
      id: "call_0",
      allow: true,
    },
    2000,
  );
  assert.equal(allowed.items[0], previous);
  const finished = applyToolResult(
    allowed,
    {
      runId: "current-run",
      id: "call_0",
      ok: true,
      output: "current output",
    },
    2500,
  );
  assert.equal(finished.items[0], previous);
  assert.equal(finished.items[1].output, "current output");
  assert.equal(finished.items[1].durationMs, 500);
});

test("tool diffs survive the pending row and are replaced by the applied ones", () => {
  const preview = [{ path: "a.txt", oldText: null, newText: "one" }];
  const applied = [{ path: "a.txt", oldText: null, newText: "one\ntwo" }];
  const started = applyToolStart(
    session(),
    {
      runId: "run-1",
      id: "tool-1",
      name: "write_file",
      summary: "a.txt",
      diffs: preview,
    },
    1000,
  );
  assert.deepEqual(started.items[0].diffs, preview);

  const finished = applyToolResult(
    started,
    { runId: "run-1", id: "tool-1", ok: true, output: "ok", diffs: applied },
    1500,
  );
  assert.deepEqual(finished.items[0].diffs, applied);

  const failed = applyToolResult(
    started,
    { runId: "run-1", id: "tool-1", ok: false, output: "no", diffs: [] },
    1500,
  );
  assert.equal(failed.items[0].diffs, undefined);
});

test("applyApproval moves the matching tool into the awaiting state", () => {
  const started = applyToolStart(
    session(),
    { runId: "run-1", id: "tool-1", name: "run_command", summary: "ls" },
    1000,
  );
  const awaiting = applyApproval(started, {
    runId: "run-1",
    id: "tool-1",
    requestId: "req-1",
    prompt: "Run?",
    detail: "ls -la",
  });

  assert.equal(awaiting.items[0].status, "awaiting");
  assert.equal(awaiting.items[0].requestId, "req-1");
  assert.equal(awaiting.items[0].approvalPrompt, "Run?");
  assert.equal(awaiting.items[0].approvalDetail, "ls -la");
  assert.equal(awaiting.blocked, true);
});

test("applyApprovalResolved clears the card and starts the clock", () => {
  const started = applyToolStart(
    session(),
    { runId: "run-1", id: "tool-1", name: "run_command", summary: "ls" },
    1000,
  );
  const awaiting = applyApproval(started, {
    runId: "run-1",
    id: "tool-1",
    requestId: "req-1",
    prompt: "Run?",
    detail: "ls -la",
  });
  const allowed = applyApprovalResolved(
    awaiting,
    { runId: "run-1", id: "tool-1", allow: true },
    2000,
  );

  assert.equal(allowed.items[0].status, "running");
  assert.equal(allowed.items[0].startedAt, 2000);
  assert.equal(allowed.items[0].requestId, undefined);
  assert.equal(allowed.blocked, false);

  const denied = applyApprovalResolved(
    awaiting,
    { runId: "run-1", id: "tool-1", allow: false },
    2000,
  );
  assert.equal(denied.items[0].status, "running");
  assert.equal(denied.items[0].startedAt, undefined);
});

test("settleRun settles streaming and unfinished tools when the session is lost", () => {
  const streaming = applyDeltas(
    applyToolStart(
      session(),
      {
        runId: "run-1",
        id: "tool-1",
        name: "write_file",
        summary: "a.txt",
        diffs: [{ path: "a.txt", oldText: null, newText: "one" }],
      },
      1000,
    ),
    "run-1",
    [delta("assistant", "checking")],
  );
  const settled = settleRun(streaming, { tone: "error", text: "save failed" });

  assert.equal(settled.running, false);
  assert.equal(settled.activeRunId, null);
  assert.equal(settled.blocked, false);
  assert.equal(settled.items[0].status, "error");
  assert.equal(settled.items[0].diffs, undefined);
  assert.equal(settled.items[1].streaming, false);
  assert.deepEqual(settled.items.at(-1), {
    kind: "notice",
    tone: "error",
    text: "save failed",
  });
  assert.equal(appendNotice(settled, "muted", "later").items.length, 4);
});

test("appendNotice can point at the queued task", () => {
  const tab = appendNotice(session(), "muted", "Added to task queue", "task-1");

  assert.deepEqual(tab.items.at(-1), {
    kind: "notice",
    tone: "muted",
    text: "Added to task queue",
    taskId: "task-1",
  });
});

test("mergeWindow replaces the suffix and keeps older loaded pages", () => {
  const current = session({
    firstSeq: 1,
    hasMore: true,
    items: [
      { kind: "user", text: "old", seq: 1 },
      { kind: "assistant", text: "old answer", streaming: false, seq: 2 },
      { kind: "user", text: "new", seq: 3 },
      { kind: "assistant", text: "draft", streaming: true },
    ],
  });
  const incoming = session({
    firstSeq: 3,
    hasMore: true,
    items: [
      { kind: "user", text: "new", seq: 3 },
      { kind: "assistant", text: "final", streaming: false, seq: 4 },
    ],
  });

  const merged = mergeWindow(current, incoming);
  assert.deepEqual(
    merged.items.map((item) => item.text),
    ["old", "old answer", "new", "final"],
  );
  assert.equal(merged.firstSeq, 1);
  assert.equal(merged.hasMore, true);
});

test("mergeWindow takes the incoming cursor when it replaces the whole window", () => {
  const merged = mergeWindow(
    session({
      firstSeq: 5,
      hasMore: true,
      items: [{ kind: "user", text: "new", seq: 5 }],
    }),
    session({
      firstSeq: 1,
      hasMore: false,
      items: [{ kind: "user", text: "start", seq: 1 }],
    }),
  );

  assert.deepEqual(
    merged.items.map((item) => item.text),
    ["start"],
  );
  assert.equal(merged.firstSeq, 1);
  assert.equal(merged.hasMore, false);
});

test("prependWindow only moves the cursor farther back", () => {
  const current = session({
    firstSeq: 5,
    hasMore: true,
    items: [{ kind: "user", text: "new", seq: 5 }],
  });
  const older = session({
    firstSeq: 3,
    hasMore: false,
    items: [{ kind: "user", text: "old", seq: 3 }],
  });
  const merged = prependWindow(current, older);

  assert.deepEqual(
    merged.items.map((item) => item.text),
    ["old", "new"],
  );
  assert.equal(merged.firstSeq, 3);
  assert.equal(merged.hasMore, false);
  assert.equal(prependWindow(merged, older), merged);

  const overlapping = prependWindow(
    current,
    session({
      firstSeq: 3,
      hasMore: true,
      items: [
        { kind: "user", text: "old", seq: 3 },
        { kind: "user", text: "new", seq: 5 },
      ],
    }),
  );
  assert.deepEqual(
    overlapping.items.map((item) => item.text),
    ["old", "new"],
  );
});
