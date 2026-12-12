import { useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";
import { moveItem } from "../../shared/useTabDrag";
import { isBlankTab } from "./chat-model";
import {
  accumulateUsage,
  appendNotice,
  preserveNewerPending,
  type RunUsage,
  type SessionSummary,
  type SessionView,
  type TabUsage,
} from "./session-model.ts";

export type OpenTab = { id: string; number: number };

/**
 * Client-side render cache for sessions and open tabs. The backend owns the
 * transcript; this store only merges command responses and events into views.
 * Open tabs are UI state and are never written back to storage.
 */
export function useSessionStore(workspace: string, enabled: boolean) {
  const [sessions, setSessions] = useState<Record<string, SessionView>>({});
  const [openTabs, setOpenTabs] = useState<OpenTab[]>([]);
  const [activeTabId, setActiveTabId] = useState("");
  const [history, setHistory] = useState<SessionSummary[]>([]);
  const [usageBySession, setUsageBySession] = useState<
    Record<string, TabUsage>
  >({});

  const sessionsRef = useRef(sessions);
  const openTabsRef = useRef(openTabs);
  const activeTabIdRef = useRef(activeTabId);
  const workspaceRef = useRef(workspace);
  const tabCountRef = useRef(0);
  const pendingRemovalsRef = useRef(
    new Map<string, Map<string, "removing" | "removed">>(),
  );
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
      view = {
        ...view,
        pending: view.pending.filter(
          (input) => removals.get(input.id) !== "removed",
        ),
      };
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

  async function createTab() {
    const workspace = workspaceRef.current;
    if (!workspace) throw new Error("Open a workspace to start a chat.");
    const view = await invoke<SessionView>("session_create");
    if (workspaceRef.current !== workspace) throw new Error("The workspace changed while opening the chat.");
    addTab(view);
    return view.id;
  }

  async function newTab() {
    const workspace = workspaceRef.current;
    if (!workspace) return;
    // The welcome tab is already a new chat; another one would just duplicate it.
    const active = sessionsRef.current[activeTabIdRef.current];
    if (active && isBlankTab(active)) return;
    try {
      await createTab();
    } catch (error) {
      if (workspaceRef.current === workspace) showError(errorText(error));
    }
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

  return {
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
    restore,
    loadSession,
    putSession,
    updateSession,
    recordUsage,
    reset,
    addTab,
    createTab,
    showError,
    refreshHistory,
    newTab,
    selectTab,
    moveTab,
    closeTab,
    closeTabsToRight,
  };
}

export type SessionStore = ReturnType<typeof useSessionStore>;
