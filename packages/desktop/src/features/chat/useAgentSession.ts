import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../../shared/error-text";
import { moveItem } from "../../shared/useTabDrag";
import type { ApprovalChoice, ToolItem } from "./process-model";
import { createStreamBatch } from "./stream-batch";
import { isBlankTab, type Item } from "./chat-model";
import { sentAttachments, type Attachment } from "./attachments";
import type { PlanBaseline, PlanCompareData } from "./plan-model";
import {
  appendNotice,
  accumulateUsage,
  applyAcceptedSend,
  applyApproval,
  applyApprovalResolved,
  applyContext,
  applyDeltas,
  applyEditedSend,
  applyPending,
  applySteered,
  applyToolResult,
  applyToolStart,
  mergeWindow,
  prependWindow,
  preserveNewerPending,
  settleRun,
  toChatTabInfo,
  totalUsage,
  withItems,
  type SessionSummary,
  type SessionView,
  type RunUsage,
  type SendMode,
  type StreamDelta,
  type TabUsage,
} from "./session-model.ts";
import { subscribeAgentEvents } from "./agent-events.ts";

type OpenTab = { id: string; number: number };

type SendResult = { session: SessionView; queued: boolean };

type CompactResult = {
  session: SessionView;
  before: number;
  after: number;
  compacted: boolean;
};

/**
 * Chat tabs backed by Rust. The backend owns sessions, runs, and the transcript;
 * this hook keeps a render cache hydrated from command responses and events.
 * Open tabs are client UI state and are never written back to storage.
 */
export function useAgentSession({
  workspace,
  enabled,
  onWorkspaceRefresh,
}: {
  workspace: string;
  enabled: boolean;
  onWorkspaceRefresh: () => void;
}) {
  const [sessions, setSessions] = useState<Record<string, SessionView>>({});
  const [openTabs, setOpenTabs] = useState<OpenTab[]>([]);
  const [activeTabId, setActiveTabId] = useState("");
  const [allowAll, setAllowAll] = useState(false);
  const [history, setHistory] = useState<SessionSummary[]>([]);
  const [compactingIds, setCompactingIds] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [loadOlderError, setLoadOlderError] = useState<{
    id: string;
    text: string;
  } | null>(null);
  const [usageBySession, setUsageBySession] = useState<Record<string, TabUsage>>({});

  const sessionsRef = useRef(sessions);
  const openTabsRef = useRef(openTabs);
  const activeTabIdRef = useRef(activeTabId);
  const workspaceRef = useRef(workspace);
  const tabCountRef = useRef(0);
  const compactingIdsRef = useRef(new Set<string>());
  const pendingRemovalsRef = useRef(new Map<string, Map<string, "removing" | "removed">>());
  const loadingOlderRef = useRef(false);
  const startedForRef = useRef<string | null>(null);
  const onWorkspaceRefreshRef = useRef(onWorkspaceRefresh);
  const usageBySessionRef = useRef(usageBySession);

  function commitSessions(next: Record<string, SessionView>) {
    sessionsRef.current = next;
    setSessions(next);
  }

  function putSession(view: SessionView) {
    const current = sessionsRef.current[view.id];
    if (current) view = preserveNewerPending(current, view);
    const removals = pendingRemovalsRef.current.get(view.id);
    // The withdrawal command only returns whether it removed the input.
    if (removals && view.pending.length > 0) {
      view = { ...view, pending: view.pending.filter((input) => removals.get(input.id) !== "removed") };
    }
    commitSessions({ ...sessionsRef.current, [view.id]: view });
  }

  function updateSession(
    id: string,
    update: (view: SessionView) => SessionView,
  ) {
    const current = sessionsRef.current[id];
    if (!current) return;
    putSession(update(current));
  }

  function commitTabs(next: OpenTab[]) {
    openTabsRef.current = next;
    setOpenTabs(next);
  }

  function recordUsage(id: string, runId: string, usage: RunUsage) {
    const next = {
      ...usageBySessionRef.current,
      [id]: accumulateUsage(usageBySessionRef.current[id], runId, usage),
    };
    usageBySessionRef.current = next;
    setUsageBySession(next);
  }

  function activate(id: string) {
    activeTabIdRef.current = id;
    setActiveTabId(id);
  }

  function reset() {
    pendingRemovalsRef.current.clear();
    commitSessions({});
    commitTabs([]);
    activate("");
    tabCountRef.current = 0;
    setHistory([]);
    usageBySessionRef.current = {};
    setUsageBySession({});
  }

  function addTab(view: SessionView) {
    tabCountRef.current += 1;
    commitTabs([
      { id: view.id, number: tabCountRef.current },
      ...openTabsRef.current,
    ]);
    putSession(view);
    activate(view.id);
  }

  function showError(text: string) {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (tab) updateSession(tab.id, (view) => appendNotice(view, "error", text));
    else console.error(text);
  }

  function refreshHistory() {
    const workspace = workspaceRef.current;
    if (!workspace) return;
    invoke<SessionSummary[]>("session_list")
      .then((list) => {
        if (workspaceRef.current === workspace) setHistory(list);
      })
      .catch(() => {});
  }

  useEffect(() => {
    onWorkspaceRefreshRef.current = onWorkspaceRefresh;
  }, [onWorkspaceRefresh]);

  useEffect(() => {
    if (!enabled || !workspace) return;
    // StrictMode runs this effect twice; the first async pass owns the work.
    if (startedForRef.current === workspace) return;
    startedForRef.current = workspace;

    const switched = workspaceRef.current !== workspace;
    workspaceRef.current = workspace;
    if (switched) reset();

    void (async () => {
      try {
        const list = await invoke<SessionSummary[]>("session_list");
        if (workspaceRef.current !== workspace) return;
        setHistory(list);
        if (openTabsRef.current.length > 0) return;

        const created = await invoke<SessionView>("session_create");
        if (workspaceRef.current !== workspace) return;
        if (openTabsRef.current.length > 0) return;
        addTab(created);
      } catch (error) {
        startedForRef.current = null;
        console.error(`Could not start a chat: ${errorText(error)}`);
      }
    })();
  }, [workspace, enabled]);

  function loadAllowance() {
    invoke<boolean>("command_allow_all_active")
      .then(setAllowAll)
      .catch(() => setAllowAll(false));
  }

  useEffect(() => {
    loadAllowance();
  }, []);

  useEffect(() => {
    let disposed = false;
    let release: (() => void) | null = null;

    const batch = createStreamBatch((deltas: StreamDelta[]) => {
      const bySession = new Map<string, StreamDelta[]>();
      for (const delta of deltas) {
        const group = bySession.get(delta.sessionId);
        if (group) group.push(delta);
        else bySession.set(delta.sessionId, [delta]);
      }

      for (const [sessionId, group] of bySession) {
        updateSession(sessionId, (tab) =>
          applyDeltas(tab, group[0]!.runId, group),
        );
      }
    });

    function finish(
      sessionId: string,
      session: SessionView | null,
      notice?: { tone: "error" | "muted"; text: string },
    ) {
      const tab = sessionsRef.current[sessionId];
      if (!tab) return;
      putSession(session ? mergeWindow(tab, session) : settleRun(tab, notice));
      refreshHistory();
      onWorkspaceRefreshRef.current();
    }

    subscribeAgentEvents({
      onDelta: (event) => {
        if (disposed) return;
        batch.push({ ...event, kind: "assistant" });
      },
      onReasoning: (event) => {
        if (disposed) return;
        batch.push({ ...event, kind: "reasoning" });
      },
      onToolStart: (event) => {
        if (disposed) return;
        batch.flush();
        updateSession(event.sessionId, (tab) =>
          applyToolStart(tab, event, Date.now()),
        );
      },
      onToolResult: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) =>
          applyToolResult(tab, event, Date.now()),
        );
      },
      onApproval: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) => applyApproval(tab, event));
      },
      onApprovalResolved: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) =>
          applyApprovalResolved(tab, event, Date.now()),
        );
      },
      onDone: (event) => {
        if (disposed) return;
        batch.flush();
        finish(event.sessionId, event.session);
      },
      onContext: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) => applyContext(tab, event));
      },
      onUsage: (event) => {
        if (disposed) return;
        recordUsage(event.sessionId, event.runId, {
          promptTokens: event.promptTokens,
          completionTokens: event.completionTokens,
          cacheHitTokens: event.cacheHitTokens,
          cacheMissTokens: event.cacheMissTokens,
          steps: event.steps,
        });
      },
      onError: (event) => {
        if (disposed) return;
        batch.flush();
        finish(event.sessionId, event.session, {
          tone: "error",
          text: event.message,
        });
      },
      onStopped: (event) => {
        if (disposed) return;
        batch.flush();
        finish(event.sessionId, event.session, {
          tone: "muted",
          text: "Stopped.",
        });
      },
      onPending: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) =>
          applyPending(tab, event),
        );
      },
      onSteered: (event) => {
        if (disposed) return;
        batch.flush();
        updateSession(event.sessionId, (tab) =>
          applySteered(tab, event.runId, event.items, event),
        );
      },
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else release = unlisten;
      })
      .catch((error) => {
        if (!disposed) showError(errorText(error));
      });

    return () => {
      disposed = true;
      batch.clear();
      release?.();
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    let release: (() => void) | null = null;

    function startOver(workspace: string) {
      reset();
      void (async () => {
        try {
          const created = await invoke<SessionView>("session_create");
          if (workspaceRef.current !== workspace) return;
          if (openTabsRef.current.length > 0) return;
          addTab(created);
        } catch (error) {
          if (workspaceRef.current === workspace) {
            showError(errorText(error));
          }
        }
      })();
    }

    listen<{ workspace: string | null }>("sessions://purged", ({ payload }) => {
      if (disposed) return;
      const workspace = workspaceRef.current;
      if (!workspace) return;
      if (payload.workspace !== null && payload.workspace !== workspace) return;
      startOver(workspace);
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else release = unlisten;
      })
      .catch((error) => {
        if (!disposed) {
          console.error(`Could not watch history deletes: ${errorText(error)}`);
        }
      });

    return () => {
      disposed = true;
      release?.();
    };
  }, []);

  async function newTab() {
    const workspace = workspaceRef.current;
    if (!workspace) return;
    // The welcome tab is already a new chat; another one would just duplicate it.
    const active = sessionsRef.current[activeTabIdRef.current];
    if (active && isBlankTab(active)) return;
    try {
      const view = await invoke<SessionView>("session_create");
      if (workspaceRef.current !== workspace) return;
      addTab(view);
    } catch (error) {
      if (workspaceRef.current === workspace) showError(errorText(error));
    }
  }

  function selectTab(id: string) {
    if (openTabsRef.current.some((tab) => tab.id === id)) activate(id);
  }

  function moveTab(from: number, to: number) {
    commitTabs(moveItem(openTabsRef.current, from, to));
  }

  function closeTab(id: string) {
    const index = openTabsRef.current.findIndex((tab) => tab.id === id);
    if (index < 0) return;
    const tab = sessionsRef.current[id];
    if (tab?.running) return;

    const remaining = openTabsRef.current.filter((entry) => entry.id !== id);
    const next = { ...sessionsRef.current };
    delete next[id];
    pendingRemovalsRef.current.delete(id);
    commitSessions(next);

    if (remaining.length === 0) {
      commitTabs([]);
      void newTab();
      return;
    }

    commitTabs(remaining);
    if (activeTabIdRef.current === id) {
      activate((remaining[index] ?? remaining[index - 1])!.id);
    }
  }

  function closeTabsToRight(id: string) {
    const index = openTabsRef.current.findIndex((tab) => tab.id === id);
    if (index < 0) return;
    const targets = openTabsRef.current.slice(index + 1);
    if (targets.length === 0) return;
    if (targets.some((tab) => sessionsRef.current[tab.id]?.running)) return;

    const remaining = openTabsRef.current.slice(0, index + 1);
    const next = { ...sessionsRef.current };
    for (const tab of targets) {
      delete next[tab.id];
      pendingRemovalsRef.current.delete(tab.id);
    }
    commitSessions(next);
    commitTabs(remaining);
    if (!remaining.some((tab) => tab.id === activeTabIdRef.current)) {
      activate(id);
    }
  }

  async function send(
    text: string,
    attachments: Attachment[] = [],
    mode: SendMode = "normal",
    retryWorktree?: boolean,
  ): Promise<boolean> {
    const trimmed = text.trim();
    if ((!trimmed && attachments.length === 0 && retryWorktree === undefined) || !enabled) return false;

    const tab = sessionsRef.current[activeTabIdRef.current];
    if (!tab) return false;
    const compacting = tab.compacting || compactingIdsRef.current.has(tab.id);
    // A stale running flag on the client would otherwise be rejected by the
    // backend; steer instead, which also handles a run that already ended.
    if (mode === "normal" && tab.running) {
      return send(text, attachments, "steer");
    }

    const workspaceAtSend = workspaceRef.current;
    const previous = tab;
    let optimisticItem: Item | undefined;
    if (mode === "normal" && !compacting) {
      optimisticItem =
        attachments.length > 0
          ? {
              kind: "user",
              text: trimmed,
              attachments: sentAttachments(attachments),
            }
          : { kind: "user", text: trimmed };
      putSession(
        withItems(
          { ...tab, running: true, activeRunId: null },
          [...tab.items, optimisticItem],
        ),
      );
    } else if (!compacting) {
      // No optimistic bubble: the backend's pending list is authoritative.
      putSession({ ...tab, running: true });
    }

    try {
      const { session, queued } = await invoke<SendResult>(
        "session_send",
        {
          sessionId: tab.id,
          text: trimmed,
          attachments,
          mode,
          retryWorktree,
        },
      );
      if (workspaceRef.current !== workspaceAtSend) return false;
      const current = sessionsRef.current[tab.id];
      // A terminal event may already have replaced the optimistic view.
      if (!current || (!current.running && !compacting)) return true;
      const confirmed = queued && optimisticItem
        ? withItems(current, current.items.filter((item) => item !== optimisticItem))
        : current;
      putSession(applyAcceptedSend(confirmed, mode, session, queued));
      return true;
    } catch (error) {
      if (workspaceRef.current !== workspaceAtSend) return false;
      const current = sessionsRef.current[tab.id];
      if (!current) return false;
      const message = errorText(error);
      if (mode === "normal" && retryWorktree === undefined && message.includes("already working")) {
        putSession(previous);
        return send(text, attachments, "steer");
      }
      // A steer ran alongside the stream, so keep what arrived while it was
      // in flight instead of restoring the pre-send snapshot.
      putSession(
        appendNotice(mode === "normal" ? previous : current, "error", message),
      );
      return false;
    }
  }

  async function editMessage(sessionId: string, seq: number, text: string): Promise<void> {
    const tab = sessionsRef.current[sessionId];
    if (!enabled || !tab || tab.running || tab.compacting ||
        compactingIdsRef.current.has(sessionId) || loadingOlderRef.current) {
      throw new Error("Wait for this chat to finish before editing a message.");
    }
    const message = tab.items.find((item) => item.kind === "user" && item.seq === seq);
    if (message?.kind !== "user") throw new Error("This user message is no longer available to edit.");
    const workspaceAtStart = workspaceRef.current;
    putSession(withItems(
      { ...tab, running: true, activeRunId: null, pending: [], context: null, lastUsage: null },
      [...tab.items.filter((item) => item.seq !== undefined && item.seq < seq), { ...message, text }],
    ));
    try {
      const edited = await invoke<SessionView>("session_edit_message", { sessionId, seq, text });
      const current = sessionsRef.current[sessionId];
      if (workspaceRef.current === workspaceAtStart && current) {
        putSession(applyEditedSend(current, edited, seq));
        refreshHistory();
      }
    } catch (error) {
      if (workspaceRef.current === workspaceAtStart && sessionsRef.current[sessionId]) {
        putSession(tab);
      }
      throw error;
    }
  }

  function stop() {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (tab?.running) void invoke("session_stop", { sessionId: tab.id });
  }

  async function removePending(sessionId: string, pendingId: string) {
    let removals = pendingRemovalsRef.current.get(sessionId);
    if (!removals) {
      removals = new Map();
      pendingRemovalsRef.current.set(sessionId, removals);
    }
    if (removals.has(pendingId)) return;
    removals.set(pendingId, "removing");

    try {
      const removed = await invoke<boolean>("session_remove_pending", {
        sessionId,
        pendingId,
      });
      if (pendingRemovalsRef.current.get(sessionId) !== removals) return;
      removals.set(pendingId, "removed");
      updateSession(sessionId, (view) =>
        removed ? view : appendNotice(view, "muted", "This message is no longer queued."),
      );
    } catch (error) {
      removals.delete(pendingId);
      if (pendingRemovalsRef.current.get(sessionId) === removals) {
        updateSession(sessionId, (view) => appendNotice(view, "error", errorText(error)));
      }
    }
  }

  /** Start the implementation run bound to one validated plan version. */
  async function confirmPlan(sessionId: string, version: number): Promise<boolean> {
    const tab = sessionsRef.current[sessionId];
    if (
      !tab ||
      tab.running ||
      tab.compacting ||
      compactingIdsRef.current.has(tab.id)
    ) {
      return false;
    }
    const workspaceAtStart = workspaceRef.current;
    const previous = tab;
    putSession({ ...withItems(tab, tab.items), running: true, activeRunId: null });
    try {
      const { session } = await invoke<SendResult>(
        "session_confirm_plan",
        { sessionId: tab.id, version },
      );
      if (workspaceRef.current !== workspaceAtStart) return false;
      const current = sessionsRef.current[tab.id];
      if (!current || !current.running) return true;
      if (!session.running) {
        putSession(mergeWindow(current, session));
        return true;
      }
      putSession({
        ...current,
        title: session.title,
        turns: session.turns,
        updatedAt: session.updatedAt,
        running: true,
        activeRunId: session.activeRunId,
      });
      return true;
    } catch (error) {
      if (workspaceRef.current !== workspaceAtStart) return false;
      if (!sessionsRef.current[tab.id]) return false;
      const message = errorText(error);
      const stopped = message === "Stopped.";
      putSession(appendNotice(
        previous,
        stopped ? "muted" : "error",
        stopped ? "Plan confirmation stopped." : message,
      ));
      return false;
    }
  }

  /** Check a verified plan against the current architecture sources. */
  function checkPlanBaseline(sessionId: string, version: number): Promise<PlanBaseline> {
    return invoke<PlanBaseline>("session_plan_baseline", {
      sessionId,
      version,
    });
  }

  /** Load one affected view's compare layout for a saved plan version. */
  function loadPlanCompare(
    sessionId: string,
    version: number,
    viewId: string,
  ): Promise<PlanCompareData> {
    return invoke<PlanCompareData>("session_plan_compare", {
      sessionId,
      version,
      viewId,
    });
  }

  function compact() {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (!tab) return;
    if (compactingIdsRef.current.has(tab.id) || tab.compacting) {
      void invoke("session_compact_cancel", { sessionId: tab.id });
      return;
    }
    if (
      tab.running ||
      loadingOlderRef.current ||
      tab.turns === 0
    ) {
      return;
    }

    compactingIdsRef.current.add(tab.id);
    setCompactingIds(new Set(compactingIdsRef.current));
    const workspaceAtStart = workspaceRef.current;
    invoke<CompactResult>("session_compact", { sessionId: tab.id })
      .then(({ session, compacted }) => {
        if (workspaceRef.current !== workspaceAtStart) return;
        const current = sessionsRef.current[tab.id];
        if (!current) return;
        putSession(mergeWindow(current, session));
        if (!compacted) {
          updateSession(tab.id, (view) =>
            appendNotice(view, "muted", "Nothing older to compact yet."),
          );
        }
      })
      .catch((error) => {
        if (workspaceRef.current === workspaceAtStart) {
          const message = errorText(error);
          updateSession(tab.id, (view) =>
            appendNotice(
              view,
              message === "Stopped." ? "muted" : "error",
              message === "Stopped." ? "Compaction stopped." : message,
            ),
          );
        }
      })
      .finally(() => {
        compactingIdsRef.current.delete(tab.id);
        setCompactingIds(new Set(compactingIdsRef.current));
      });
  }

  async function restore(id: string) {
    if (openTabsRef.current.some((tab) => tab.id === id)) {
      activate(id);
      return;
    }

    const workspaceAtStart = workspaceRef.current;
    try {
      const view = await invoke<SessionView>("session_get", { id });
      if (workspaceRef.current !== workspaceAtStart) return;
      if (openTabsRef.current.some((tab) => tab.id === id)) {
        activate(id);
        return;
      }

      // Replacing the welcome tab keeps Cmd+R from leaving an empty chat beside
      // the restored session.
      const activeId = activeTabIdRef.current;
      const active = sessionsRef.current[activeId];
      if (activeId && active && isBlankTab(active)) {
        const remaining = openTabsRef.current.filter((tab) => tab.id !== activeId);
        commitTabs(remaining);
        const next = { ...sessionsRef.current };
        delete next[activeId];
        commitSessions(next);
      }
      addTab(view);
    } catch (error) {
      if (workspaceRef.current === workspaceAtStart) showError(errorText(error));
    }
  }

  /** Prepend one older page, or enough pages to reach a user message. */
  async function loadOlder(untilUser: boolean): Promise<boolean> {
    const id = activeTabIdRef.current;
    const tab = sessionsRef.current[id];
    if (
      !tab ||
      !tab.hasMore ||
      tab.firstSeq === null ||
      loadingOlderRef.current ||
      tab.compacting ||
      compactingIdsRef.current.has(id)
    ) {
      return false;
    }
    const workspaceAtStart = workspaceRef.current;
    setLoadOlderError(null);
    loadingOlderRef.current = true;
    setLoadingOlder(true);
    try {
      const pages: SessionView[] = [];
      let beforeSeq = tab.firstSeq;
      while (true) {
        const older = await invoke<SessionView>("session_get", { id, beforeSeq });
        if (
          workspaceRef.current !== workspaceAtStart ||
          !sessionsRef.current[id] ||
          older.firstSeq === null ||
          older.firstSeq >= beforeSeq
        ) {
          return false;
        }
        pages.push(older);
        if (!untilUser || !older.hasMore || older.items.some((item) => item.kind === "user")) {
          break;
        }
        beforeSeq = older.firstSeq;
      }
      const current = sessionsRef.current[id];
      const next = pages.reduce(prependWindow, current);
      if (next === current) return false;
      putSession(next);
      setLoadOlderError(null);
      return true;
    } catch (error) {
      if (workspaceRef.current === workspaceAtStart) {
        setLoadOlderError({ id, text: errorText(error) });
      }
      return false;
    } finally {
      loadingOlderRef.current = false;
      setLoadingOlder(false);
    }
  }

  function respondToApproval(item: ToolItem, choice: ApprovalChoice) {
    if (!item.requestId) return;
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (!tab) return;

    const requestId = item.requestId;
    updateSession(tab.id, (view) =>
      withItems(
        view,
        view.items.map((entry) =>
          entry.kind === "tool" && entry.runId === item.runId && entry.id === item.id
            ? {
                ...entry,
                status: "running" as const,
                requestId: undefined,
                startedAt: choice === "deny" ? undefined : Date.now(),
              }
            : entry,
        ),
      ),
    );
    invoke("approve_tool", {
      requestId,
      allow: choice !== "deny",
      always: choice === "allowAll",
    })
      .then(() => {
        if (choice === "allowAll") setAllowAll(true);
      })
      .catch((error) => {
        updateSession(tab.id, (view) =>
          appendNotice(view, "error", errorText(error)),
        );
      });
  }

  function revokeAllowAll() {
    invoke("revoke_command_allow_all")
      .then(() => setAllowAll(false))
      .catch((error) => showError(errorText(error)));
  }

  function grantAllowAll() {
    invoke("grant_command_allow_all")
      .then(() => setAllowAll(true))
      .catch((error) => showError(errorText(error)));
  }

  const tabs = openTabs.flatMap(({ id, number }) => {
    const view = sessions[id];
    return view ? [toChatTabInfo(view, number)] : [];
  });
  const resolvedActiveId = sessions[activeTabId]
    ? activeTabId
    : (openTabs[0]?.id ?? "");
  const activeTab = sessions[resolvedActiveId];
  const activeUsage = usageBySession[resolvedActiveId];
  const busy = openTabs.some(({ id }) => {
    const view = sessions[id];
    return Boolean(
      view?.running || view?.compacting || compactingIds.has(id),
    );
  });

  return {
    items: activeTab?.items ?? [],
    pending: activeTab?.pending ?? [],
    firstSeq: activeTab?.firstSeq ?? null,
    hasMore: activeTab?.hasMore ?? false,
    loadingOlder,
    loadOlderError:
      loadOlderError?.id === resolvedActiveId ? loadOlderError.text : "",
    running: activeTab?.running ?? false,
    activeRunId: activeTab?.activeRunId ?? null,
    compacting:
      compactingIds.has(resolvedActiveId) || (activeTab?.compacting ?? false),
    tabs,
    activeTabId: resolvedActiveId,
    context: activeTab?.context ?? null,
    usage: activeUsage ? totalUsage(activeUsage) : null,
    stepUsage: activeUsage?.lastStep ?? activeTab?.lastUsage ?? null,
    busy,
    allowAll,
    history,
    newTab,
    selectTab,
    moveTab,
    closeTab,
    closeTabsToRight,
    send,
    editMessage,
    removePending,
    confirmPlan,
    checkPlanBaseline,
    loadPlanCompare,
    stop,
    compact,
    restore,
    loadOlder,
    respondToApproval,
    revokeAllowAll,
    grantAllowAll,
    reloadAllowance: loadAllowance,
    refreshHistory,
  };
}
