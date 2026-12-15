import { settleStreaming, type Item } from "./chat-model.ts";
import type { FileDiff, ProcessOutcome } from "./process-model.ts";
import type { SentAttachment } from "./attachments.ts";

export type ContextSegmentKind =
  "system" | "instructions" | "skills" | "tools" | "conversation" | "tool_results";

export type ContextSegment = {
  kind: ContextSegmentKind;
  tokens: number;
};

export type ContextUsage = {
  used: number;
  window: number;
  segments: ContextSegment[];
};

/** Provider counts for one model request. */
export type StepUsage = {
  promptTokens: number;
  completionTokens: number;
  cacheHitTokens: number;
  cacheMissTokens: number;
};

/** Provider-reported token usage accumulated over one run. */
export type RunUsage = {
  promptTokens: number;
  completionTokens: number;
  cacheHitTokens: number;
  cacheMissTokens: number;
  steps: number;
};

/** How a message sent while a run is active is delivered. */
export type SendMode = "normal" | "steer" | "queue";

/** A message waiting for the busy turn; the backend is the source of truth. */
export type PendingInput = {
  id: string;
  mode: "steer" | "queue";
  text: string;
  attachments?: SentAttachment[];
};

/** Usage for one tab: settled runs plus the run currently reporting. */
export type TabUsage = {
  runId: string;
  settled: RunUsage;
  current: RunUsage;
  /** Token counts of the newest model step; drives the cache share. */
  lastStep: StepUsage;
};

const NO_USAGE: RunUsage = {
  promptTokens: 0,
  completionTokens: 0,
  cacheHitTokens: 0,
  cacheMissTokens: 0,
  steps: 0,
};

export function addUsage(left: RunUsage, right: RunUsage): RunUsage {
  return {
    promptTokens: left.promptTokens + right.promptTokens,
    completionTokens: left.completionTokens + right.completionTokens,
    cacheHitTokens: left.cacheHitTokens + right.cacheHitTokens,
    cacheMissTokens: left.cacheMissTokens + right.cacheMissTokens,
    steps: left.steps + right.steps,
  };
}

/** Counts between two cumulative snapshots of one run: a single model step. */
function stepDelta(before: RunUsage, after: RunUsage): StepUsage {
  return {
    promptTokens: after.promptTokens - before.promptTokens,
    completionTokens: after.completionTokens - before.completionTokens,
    cacheHitTokens: after.cacheHitTokens - before.cacheHitTokens,
    cacheMissTokens: after.cacheMissTokens - before.cacheMissTokens,
  };
}

function stepOf(usage: RunUsage): StepUsage {
  return {
    promptTokens: usage.promptTokens,
    completionTokens: usage.completionTokens,
    cacheHitTokens: usage.cacheHitTokens,
    cacheMissTokens: usage.cacheMissTokens,
  };
}

/**
 * Fold a run's cumulative usage into the tab total. A new run id settles the
 * previous run first, so the label never drops back to zero between sends.
 */
export function accumulateUsage(
  previous: TabUsage | undefined,
  runId: string,
  usage: RunUsage,
): TabUsage {
  if (!previous) {
    return {
      runId,
      settled: NO_USAGE,
      current: usage,
      lastStep: stepOf(usage),
    };
  }
  if (previous.runId === runId) {
    const delta = stepDelta(previous.current, usage);
    // A step that reported nothing leaves the totals unchanged; keep the last
    // billed request so the cache share does not flicker to zero.
    const reported = delta.promptTokens > 0 || delta.completionTokens > 0;
    return {
      ...previous,
      current: usage,
      lastStep: reported ? delta : previous.lastStep,
    };
  }
  return {
    runId,
    settled: addUsage(previous.settled, previous.current),
    current: usage,
    lastStep: stepOf(usage),
  };
}

export function totalUsage(tab: TabUsage): RunUsage {
  return addUsage(tab.settled, tab.current);
}

/** Authoritative session state from Rust. Items are the rendered transcript. */
export type SessionView = {
  id: string;
  workspace: string;
  title: string;
  updatedAt: number;
  turns: number;
  items: Item[];
  /** Messages sent while the run was busy, in arrival order. */
  pending: PendingInput[];
  /** Backend revision of the pending queue snapshot. */
  pendingRevision: number;
  /** Seq of the oldest event in this window, or null for an empty session. */
  firstSeq: number | null;
  /** Whether events exist before `firstSeq`. */
  hasMore: boolean;
  context: ContextUsage | null;
  /** Newest model request; the composer shows its cache share on reopen. */
  lastUsage: StepUsage | null;
  /** Output tokens per second for the current or latest model request. */
  tokensPerSecond?: number | null;
  running: boolean;
  blocked: boolean;
  compacting: boolean;
  activeRunId: string | null;
};

export type PendingQueueSnapshot = Pick<SessionView, "pending" | "pendingRevision">;

export type SessionSummary = {
  id: string;
  title: string;
  updatedAt: number;
  turns: number;
  running: boolean;
  blocked: boolean;
  compacting: boolean;
};

export type ChatTabInfo = {
  id: string;
  title: string;
  running: boolean;
  status: "working" | "idle" | "done" | "block";
};

export type StreamDelta = {
  kind: "assistant" | "reasoning";
  sessionId: string;
  runId: string;
  text: string;
  tokensPerSecond?: number | null;
};

/** Replace items and keep the blocked flag consistent with them. */
export function withItems(tab: SessionView, items: Item[]): SessionView {
  return {
    ...tab,
    items,
    blocked: items.some((item) => item.kind === "tool" && item.status === "awaiting"),
  };
}

/**
 * Merge a newer window into the items already on screen. Items before the
 * incoming window (older pages the user loaded) stay; items at or after it are
 * replaced by the fresh projection. Local streaming rows have no seq and are
 * dropped once the persisted window supplies their settled form.
 */
export function mergeWindow(current: SessionView, incoming: SessionView): SessionView {
  const first = incoming.firstSeq;
  const tail = incoming.items.reduce((seq, item) => Math.max(seq, item.seq ?? 0), 0);
  const items =
    first === null
      ? current.items
      : [
          ...current.items.filter((item) => item.seq !== undefined && item.seq < first),
          ...incoming.items,
          ...current.items.filter(
            (item) =>
              item.kind === "notice" &&
              item.cardJob &&
              item.seq !== undefined &&
              item.seq >= first &&
              item.seq > tail,
          ),
        ];
  const firstSeq =
    current.firstSeq === null
      ? first
      : first === null
        ? current.firstSeq
        : Math.min(current.firstSeq, first);
  const hasMore =
    first === null
      ? current.hasMore
      : current.firstSeq !== null && current.firstSeq < first
        ? current.hasMore
        : incoming.hasMore;
  return preserveNewerPending(current, {
    ...withItems(incoming, items),
    firstSeq,
    hasMore,
    tokensPerSecond: incoming.tokensPerSecond ?? current.tokensPerSecond ?? null,
  });
}

/** Prepend an older page; returns the same view when it is not older. */
export function prependWindow(current: SessionView, older: SessionView): SessionView {
  if (
    older.firstSeq === null ||
    (current.firstSeq !== null && older.firstSeq >= current.firstSeq)
  ) {
    return current;
  }
  const boundary = current.firstSeq;
  const olderItems =
    boundary === null
      ? older.items
      : older.items.filter((item) => item.seq === undefined || item.seq < boundary);
  if (olderItems.length === 0) {
    return {
      ...current,
      firstSeq: older.firstSeq,
      hasMore: older.hasMore,
    };
  }
  return {
    ...current,
    items: [...olderItems, ...current.items],
    firstSeq: older.firstSeq,
    hasMore: older.hasMore,
  };
}

export function applyContext(tab: SessionView, event: ContextUsage): SessionView {
  return {
    ...tab,
    context: {
      used: event.used,
      window: event.window,
      segments: event.segments,
    },
  };
}

/** Queue snapshots can arrive after a later claim has already updated the tab. */
export function applyPending(
  tab: SessionView,
  { pending, pendingRevision }: PendingQueueSnapshot,
): SessionView {
  if (pendingRevision < tab.pendingRevision) return tab;
  return { ...tab, pending, pendingRevision };
}

export function preserveNewerPending(current: SessionView, incoming: SessionView): SessionView {
  return current.pendingRevision > incoming.pendingRevision
    ? applyPending(incoming, current)
    : incoming;
}

/** Move claimed messages from the queue into the thread. */
export function applySteered(
  tab: SessionView,
  runId: string,
  items: Item[],
  queue: PendingQueueSnapshot,
): SessionView {
  return applyPending(
    {
      ...withItems(tab, [...tab.items, ...items]),
      running: true,
      activeRunId: runId,
    },
    queue,
  );
}

export function applyRecorded(tab: SessionView, item: Item): SessionView {
  if (item.seq === undefined || tab.items.some((row) => row.seq === item.seq)) return tab;
  return withItems(tab, [...tab.items, item]);
}

/** Apply the authoritative view a successful send returned to the composer. */
export function applyAcceptedSend(
  current: SessionView,
  mode: SendMode,
  session: SessionView,
  queued: boolean,
): SessionView {
  // A claim may already have delivered this send and even started a new run.
  if (queued && session.pendingRevision < current.pendingRevision) return current;
  // A steer normally joins the current run, but the backend starts a normal
  // run when it has already gone idle. That fresh window is the source of
  // truth, and it is safe to merge because no new tokens exist yet.
  if (!session.running || (mode !== "normal" && !queued)) {
    return mergeWindow(current, session);
  }
  return {
    ...applyPending(current, session),
    title: session.title,
    turns: session.turns,
    updatedAt: session.updatedAt,
    running: true,
    activeRunId: session.activeRunId,
  };
}

/** Install the rewound history without losing events emitted before the command returned. */
export function applyEditedSend(
  current: SessionView,
  edited: SessionView,
  seq: number,
): SessionView {
  const authoritative = mergeWindow(current, edited);
  const starting =
    current.running && (current.activeRunId === null || current.activeRunId === edited.activeRunId);
  const prefix = authoritative.items.filter((item) => item.seq !== undefined && item.seq < seq);
  const replacement = starting ? edited.items.filter((item) => item.seq === seq) : [];
  const streamed = current.items.filter(
    (item) => item.seq === undefined || (!starting && item.seq >= seq),
  );
  return withItems(
    {
      ...applyPending(current, edited),
      firstSeq: authoritative.firstSeq,
      hasMore: authoritative.hasMore,
      title: edited.title,
      turns: starting ? edited.turns : current.turns,
      updatedAt: starting ? edited.updatedAt : current.updatedAt,
      activeRunId: starting ? edited.activeRunId : current.activeRunId,
    },
    [...prefix, ...replacement, ...streamed],
  );
}

export function tabStatus(tab: SessionView): ChatTabInfo["status"] {
  const blocked = tab.items.some((item) => item.kind === "tool" && item.status === "awaiting");
  if (blocked) return "block";
  if (tab.running) return "working";
  if (tab.turns > 0) return "done";
  return "idle";
}

export function toChatTabInfo(tab: SessionView, number: number): ChatTabInfo {
  return {
    id: tab.id,
    title: tab.title || `Chat ${number}`,
    running: tab.running,
    status: tabStatus(tab),
  };
}

/** Merge a batch of streamed deltas into one session. */
export function applyDeltas(
  tab: SessionView,
  runId: string,
  deltas: readonly StreamDelta[],
  now = Date.now(),
): SessionView {
  let items = tab.items;
  let tokensPerSecond = tab.tokensPerSecond ?? null;
  for (const delta of deltas) {
    if (delta.tokensPerSecond !== undefined) {
      tokensPerSecond = delta.tokensPerSecond;
    }
    const last = items[items.length - 1];
    if (
      last &&
      last.kind === delta.kind &&
      (last.kind === "assistant" || last.kind === "reasoning") &&
      last.streaming &&
      (last.kind === "assistant" || last.runId === delta.runId)
    ) {
      items = [...items.slice(0, -1), { ...last, text: last.text + delta.text }];
    } else {
      items = [
        ...settleStreaming(items, now),
        {
          kind: delta.kind,
          runId: delta.runId,
          text: delta.text,
          streaming: true,
          ...(delta.kind === "reasoning" ? { startedAt: now } : {}),
        },
      ];
    }
  }
  return {
    ...withItems(tab, items),
    running: true,
    activeRunId: runId,
    tokensPerSecond,
  };
}

/** Drop the partial reply a failed stream attempt showed before its retry. */
export function applyStreamReset(tab: SessionView, runId: string): SessionView {
  const items = tab.items.filter(
    (item) =>
      !(
        (item.kind === "assistant" || item.kind === "reasoning") &&
        item.streaming &&
        item.runId === runId
      ),
  );
  return { ...withItems(tab, items), running: true, activeRunId: runId };
}

export function applyToolStart(
  tab: SessionView,
  event: {
    runId: string;
    id: string;
    name: string;
    summary: string;
    diffs?: FileDiff[];
  },
  startedAt: number,
): SessionView {
  const items = [
    ...settleStreaming(tab.items, startedAt),
    {
      kind: "tool" as const,
      runId: event.runId,
      id: event.id,
      name: event.name,
      status: "pending" as const,
      summary: event.summary,
      startedAt,
      ...(event.diffs && event.diffs.length > 0 ? { diffs: event.diffs } : {}),
    },
  ];
  return {
    ...withItems(tab, items),
    running: true,
    activeRunId: event.runId,
  };
}

export function applyToolResult(
  tab: SessionView,
  event: {
    runId: string;
    id: string;
    ok: boolean;
    output: string;
    diffs?: FileDiff[];
    outcome?: ProcessOutcome;
  },
  finishedAt: number,
): SessionView {
  const items = tab.items.map((item) => {
    if (item.kind !== "tool" || item.runId !== event.runId || item.id !== event.id) return item;
    const next = {
      ...item,
      status: event.ok ? ("ok" as const) : ("error" as const),
      output: event.output,
      durationMs: item.startedAt === undefined ? undefined : finishedAt - item.startedAt,
      startedAt: undefined,
    };
    if (event.diffs && event.diffs.length > 0) next.diffs = event.diffs;
    else delete next.diffs;
    if (event.outcome) next.outcome = event.outcome;
    else delete next.outcome;
    return next;
  });
  return withItems(tab, items);
}

export function applyApproval(
  tab: SessionView,
  event: {
    runId: string;
    id: string;
    requestId: string;
    prompt: string;
    detail: string;
  },
): SessionView {
  const items = tab.items.map((item) =>
    item.kind === "tool" && item.runId === event.runId && item.id === event.id
      ? {
          ...item,
          status: "awaiting" as const,
          requestId: event.requestId,
          approvalPrompt: event.prompt,
          approvalDetail: event.detail,
        }
      : item,
  );
  return withItems(tab, items);
}

export function applyApprovalResolved(
  tab: SessionView,
  event: { runId: string; id: string; allow: boolean },
  now: number,
): SessionView {
  const items = tab.items.map((item) =>
    item.kind === "tool" && item.runId === event.runId && item.id === event.id
      ? {
          ...item,
          status: "running" as const,
          requestId: undefined,
          approvalPrompt: undefined,
          approvalDetail: undefined,
          startedAt: event.allow ? now : undefined,
        }
      : item,
  );
  return withItems(tab, items);
}

export function appendNotice(
  tab: SessionView,
  tone: "error" | "muted",
  text: string,
  taskId?: string,
): SessionView {
  return withItems(tab, [
    ...tab.items,
    { kind: "notice", tone, text, ...(taskId ? { taskId } : {}) },
  ]);
}

/** Settle a run whose terminal event could not include a persisted session. */
export function settleRun(
  tab: SessionView,
  notice?: { tone: "error" | "muted"; text: string },
): SessionView {
  const items = settleStreaming(
    tab.items.map((item) =>
      item.kind === "tool" &&
      (item.status === "pending" || item.status === "awaiting" || item.status === "running")
        ? {
            ...item,
            status: "error" as const,
            requestId: undefined,
            startedAt: undefined,
            approvalPrompt: undefined,
            approvalDetail: undefined,
            diffs: undefined,
          }
        : item,
    ),
  );
  return {
    ...withItems(tab, notice ? [...items, { kind: "notice", ...notice }] : items),
    running: false,
    activeRunId: null,
    blocked: false,
  };
}
