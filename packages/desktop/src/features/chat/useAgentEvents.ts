import { useEffect, useRef, type RefObject } from "react";
import { errorText } from "../../shared/error-text";
import { subscribeAgentEvents } from "./agent-events.ts";
import { createStreamBatch } from "./stream-batch";
import {
  applyApproval,
  applyApprovalResolved,
  applyContext,
  applyDeltas,
  applyPending,
  applyRecorded,
  applySteered,
  applyStreamReset,
  applyToolResult,
  applyToolStart,
  mergeWindow,
  settleRun,
  type RunUsage,
  type SessionView,
  type StreamDelta,
} from "./session-model.ts";

/**
 * Translate backend agent events into store updates. The batch coalesces text
 * deltas per frame; every other event mutates the view immediately.
 */
export function useAgentEvents({
  sessionsRef,
  updateSession,
  putSession,
  recordUsage,
  refreshHistory,
  showError,
  onWorkspaceRefresh,
}: {
  sessionsRef: RefObject<Record<string, SessionView>>;
  updateSession: (id: string, update: (view: SessionView) => SessionView) => void;
  putSession: (view: SessionView) => void;
  recordUsage: (id: string, runId: string, usage: RunUsage) => void;
  refreshHistory: () => void;
  showError: (text: string) => void;
  onWorkspaceRefresh: () => void;
}) {
  const refreshRef = useRef(onWorkspaceRefresh);
  useEffect(() => {
    refreshRef.current = onWorkspaceRefresh;
  }, [onWorkspaceRefresh]);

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
        updateSession(sessionId, (tab) => applyDeltas(tab, group[0]!.runId, group));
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
      refreshRef.current();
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
      onStreamReset: (event) => {
        if (disposed) return;
        // Flush first so the rows the deltas created are the ones removed.
        batch.flush();
        updateSession(event.sessionId, (tab) => applyStreamReset(tab, event.runId));
      },
      onToolStart: (event) => {
        if (disposed) return;
        batch.flush();
        updateSession(event.sessionId, (tab) => applyToolStart(tab, event, Date.now()));
      },
      onToolResult: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) => applyToolResult(tab, event, Date.now()));
      },
      onApproval: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) => applyApproval(tab, event));
      },
      onApprovalResolved: (event) => {
        if (disposed) return;
        updateSession(event.sessionId, (tab) => applyApprovalResolved(tab, event, Date.now()));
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
        // Pending deltas may carry an older live estimate; flush them before
        // applying the provider's final counts and throughput.
        batch.flush();
        recordUsage(event.sessionId, event.runId, {
          promptTokens: event.promptTokens,
          completionTokens: event.completionTokens,
          cacheHitTokens: event.cacheHitTokens,
          cacheMissTokens: event.cacheMissTokens,
          steps: event.steps,
        });
        if (typeof event.tokensPerSecond === "number") {
          const tokensPerSecond = event.tokensPerSecond;
          updateSession(event.sessionId, (tab) => ({ ...tab, tokensPerSecond }));
        }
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
        updateSession(event.sessionId, (tab) => applyPending(tab, event));
      },
      onSteered: (event) => {
        if (disposed) return;
        batch.flush();
        updateSession(event.sessionId, (tab) => applySteered(tab, event.runId, event.items, event));
      },
      onRecorded: (event) => {
        if (disposed) return;
        batch.flush();
        updateSession(event.sessionId, (tab) => applyRecorded(tab, event.item));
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
}
