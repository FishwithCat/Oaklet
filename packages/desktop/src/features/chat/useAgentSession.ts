import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../../shared/error-text";
import type { ApprovalChoice, ToolItem } from "./process-model";
import { isBlankTab, type Item } from "./chat-model";
import { sentAttachments, type Attachment } from "./attachments";
import type { PlanBaseline, PlanCompareData } from "./plan-model";
import { useSessionStore } from "./useSessionStore.ts";
import { useAgentEvents } from "./useAgentEvents.ts";
import {
  appendNotice,
  applyAcceptedSend,
  applyEditedSend,
  mergeWindow,
  prependWindow,
  toChatTabInfo,
  totalUsage,
  withItems,
  type SendMode,
  type SessionSummary,
  type SessionView,
} from "./session-model.ts";
import { taskCommand } from "./mentions.ts";

type SendResult = { session: SessionView; queued: boolean };
type PushedTask = { id: string; title: string };
type PushFinished = {
  sessionId: string;
  task: PushedTask | null;
  error: string | null;
  cancelled: boolean;
};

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
  const {
    sessions,
    openTabs,
    activeTabId,
    history,
    usageBySession,
    sessionsRef,
    openTabsRef,
    activeTabIdRef,
    workspaceRef,
    pendingRemovalsRef,
    setHistory,
    commitSessions,
    commitTabs,
    putSession,
    updateSession,
    activate,
    addTab,
    reset,
    showError,
    createTab,
    refreshHistory,
    recordUsage,
    newTab,
    selectTab,
    moveTab,
    closeTab,
    closeTabsToRight,
  } = useSessionStore(workspace);

  const [allowAll, setAllowAll] = useState(false);
  const [compactingIds, setCompactingIds] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [loadOlderError, setLoadOlderError] = useState<{
    id: string;
    text: string;
  } | null>(null);
  const [pushingIds, setPushingIds] = useState<ReadonlySet<string>>(
    () => new Set(),
  );

  const compactingIdsRef = useRef(new Set<string>());
  const pushingIdsRef = useRef(new Set<string>());
  const loadingOlderRef = useRef(false);
  const startedForRef = useRef<string | null>(null);

  function setPushing(id: string, pushing: boolean) {
    const next = new Set(pushingIdsRef.current);
    if (pushing) next.add(id);
    else next.delete(id);
    pushingIdsRef.current = next;
    setPushingIds(next);
  }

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

  useAgentEvents({
    sessionsRef,
    updateSession,
    putSession,
    recordUsage,
    refreshHistory,
    showError,
    onWorkspaceRefresh,
  });

  // Queue planning runs in the background so the composer never waits for the
  // planner. The completion event carries the outcome back into the chat.
  useEffect(() => {
    let disposed = false;
    let release: (() => void) | null = null;

    listen<PushFinished>("queue://push", ({ payload }) => {
      if (disposed) return;
      setPushing(payload.sessionId, false);
      const tab = sessionsRef.current[payload.sessionId];
      if (!tab) return;
      if (payload.cancelled) {
        putSession(appendNotice(tab, "muted", "Task creation cancelled."));
      } else if (payload.error) {
        putSession(
          appendNotice(tab, "error", `Could not create task: ${payload.error}`),
        );
      } else if (payload.task) {
        putSession(
          appendNotice(tab, "muted", "Added to task queue", payload.task.id),
        );
      }
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else release = unlisten;
      })
      .catch((error) => {
        if (!disposed) {
          console.error(`Could not watch task creation: ${errorText(error)}`);
        }
      });

    return () => {
      disposed = true;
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

  async function send(
    text: string,
    attachments: Attachment[] = [],
    mode: SendMode = "normal",
    retryWorktree?: boolean,
  ): Promise<boolean> {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (!tab) return false;
    return sendTo(tab, text, attachments, mode, retryWorktree, true);
  }

  /** Send into a loaded session without making it the active tab. */
  async function sendToSession(
    id: string,
    text: string,
    mode: SendMode = "normal",
  ): Promise<boolean> {
    const tab = sessionsRef.current[id];
    if (!tab) return false;
    return sendTo(tab, text, [], mode, undefined, false);
  }

  async function sendTo(
    tab: SessionView,
    text: string,
    attachments: Attachment[],
    mode: SendMode,
    retryWorktree: boolean | undefined,
    pushAllowed: boolean,
  ): Promise<boolean> {
    const trimmed = text.trim();
    if ((!trimmed && attachments.length === 0 && retryWorktree === undefined) || !enabled) return false;

    const compacting = tab.compacting || compactingIdsRef.current.has(tab.id);
    if (taskCommand(trimmed)) {
      if (!pushAllowed) {
        putSession(
          appendNotice(tab, "error", "/task is only available in a chat tab."),
        );
        return false;
      }
      if (attachments.length > 0) {
        putSession(
          appendNotice(tab, "error", "/task does not support attachments."),
        );
        return false;
      }
      return pushToQueue(tab, trimmed, compacting);
    }
    // A stale running flag on the client would otherwise be rejected by the
    // backend; steer instead, which also handles a run that already ended.
    if (mode === "normal" && tab.running) {
      return sendTo(tab, text, attachments, "steer", retryWorktree, pushAllowed);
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
        return sendTo(previous, text, attachments, "steer", retryWorktree, pushAllowed);
      }
      // A steer ran alongside the stream, so keep what arrived while it was
      // in flight instead of restoring the pre-send snapshot.
      putSession(
        appendNotice(mode === "normal" ? previous : current, "error", message),
      );
      return false;
    }
  }

  async function pushToQueue(
    tab: SessionView,
    text: string,
    compacting: boolean,
  ): Promise<boolean> {
    if (tab.running || compacting) {
      putSession(
        appendNotice(
          tab,
          "error",
          "Wait for this turn to finish before using /task.",
        ),
      );
      return false;
    }
    if (pushingIdsRef.current.has(tab.id)) {
      putSession(
        appendNotice(
          tab,
          "error",
          "A task is already being prepared for this chat.",
        ),
      );
      return false;
    }
    const workspaceAtSend = workspaceRef.current;
    setPushing(tab.id, true);
    try {
      await invoke("task_push", {
        sessionId: tab.id,
        text,
      });
      if (workspaceRef.current !== workspaceAtSend) {
        setPushing(tab.id, false);
        return false;
      }
      return true;
    } catch (error) {
      setPushing(tab.id, false);
      if (workspaceRef.current !== workspaceAtSend) return false;
      const current = sessionsRef.current[tab.id];
      if (current) {
        putSession(appendNotice(current, "error", errorText(error)));
      }
      return false;
    }
  }

  function cancelPush() {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (!tab || !pushingIdsRef.current.has(tab.id)) return;
    invoke("task_push_cancel", { sessionId: tab.id }).catch((error) =>
      showError(errorText(error)),
    );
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

  function stop(sendPending = false) {
    const tab = sessionsRef.current[activeTabIdRef.current];
    if (tab?.running) {
      void invoke("session_stop", {
        sessionId: tab.id,
        sendPending,
        expectedRunId: sendPending ? tab.activeRunId : null,
      });
    }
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

  /** Hydrate a session for an embedded view without opening a chat tab. */
  async function loadSession(id: string): Promise<boolean> {
    if (!enabled) return false;
    const workspaceAtStart = workspaceRef.current;
    try {
      const view = await invoke<SessionView>("session_get", { id });
      if (workspaceRef.current !== workspaceAtStart) return false;
      putSession(view);
      return true;
    } catch {
      return false;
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

  function respondToApproval(
    item: ToolItem,
    choice: ApprovalChoice,
    sessionId?: string,
  ) {
    if (!item.requestId) return;
    const id = sessionId ?? activeTabIdRef.current;
    const tab = sessionsRef.current[id];
    if (!tab) return;

    const requestId = item.requestId;
    updateSession(id, (view) =>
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
        updateSession(id, (view) =>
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
    sessions,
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
    pushing: pushingIds.has(resolvedActiveId),
    tabs,
    activeTabId: resolvedActiveId,
    context: activeTab?.context ?? null,
    usage: activeUsage ? totalUsage(activeUsage) : null,
    stepUsage: activeUsage?.lastStep ?? activeTab?.lastUsage ?? null,
    busy,
    allowAll,
    history,
    createTab,
    newTab,
    selectTab,
    moveTab,
    closeTab,
    closeTabsToRight,
    send,
    sendToSession,
    loadSession,
    editMessage,
    removePending,
    confirmPlan,
    checkPlanBaseline,
    loadPlanCompare,
    stop,
    compact,
    cancelPush,
    restore,
    loadOlder,
    respondToApproval,
    revokeAllowAll,
    grantAllowAll,
    reloadAllowance: loadAllowance,
    refreshHistory,
  };
}
