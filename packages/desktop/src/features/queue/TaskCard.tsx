import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ChatThread } from "../chat/ChatThread";
import type { ApprovalChoice, ToolItem } from "../chat/process-model";
import type { SendMode, SessionView } from "../chat/session-model";
import { errorText } from "../../shared/error-text";
import {
  currentStepNumber,
  shortSha,
  stepColumn,
  stepStatusLabel,
  type TaskStepView,
  type TaskView,
} from "./queue-model";
import { TaskCardComposer } from "./TaskCardComposer";

type CardDiff = { patch: string; truncated: boolean };

export function TaskCard({
  task,
  step,
  session,
  loadSession,
  sendToSession,
  onApproval,
  draft,
  onDraftChange,
}: {
  task: TaskView;
  step: TaskStepView;
  session: SessionView | undefined;
  loadSession: (id: string) => Promise<boolean>;
  sendToSession: (id: string, text: string, mode?: SendMode) => Promise<boolean>;
  onApproval: (sessionId: string, item: ToolItem, choice: ApprovalChoice) => void;
  draft: string;
  onDraftChange: (sessionId: string, text: string, sent?: string) => void;
}) {
  const [loadState, setLoadState] = useState<"idle" | "loading" | "failed">("idle");
  const [diffOpen, setDiffOpen] = useState(false);
  const [diff, setDiff] = useState<CardDiff | null>(null);
  const [diffError, setDiffError] = useState("");
  const [diffLoading, setDiffLoading] = useState(false);
  const threadRef = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const current = step.number === currentStepNumber(task);
  const column = stepColumn(step, current);
  const live = task.status === "running" && step.status === "running" && current;
  const sessionId = step.sessionId;
  const sha = step.commitSha;

  useLayoutEffect(() => {
    const thread = threadRef.current;
    if (thread && stickToBottom.current) thread.scrollTop = thread.scrollHeight;
  }, [session?.items, session?.pending.length]);

  useEffect(() => {
    if (!sessionId || session) {
      setLoadState("idle");
      return;
    }
    if (loadState !== "idle") return;
    setLoadState("loading");
    let cancelled = false;
    void loadSession(sessionId).then((loaded) => {
      if (!cancelled) setLoadState(loaded ? "idle" : "failed");
    });
    return () => {
      cancelled = true;
    };
  }, [sessionId, session, loadState, loadSession]);

  useEffect(() => {
    setDiff(null);
    setDiffError("");
    setDiffOpen(false);
  }, [sha]);

  useEffect(() => {
    if (!diffOpen || !sha || diff || diffError || diffLoading) return;
    let cancelled = false;
    setDiffLoading(true);
    invoke<CardDiff>("task_step_diff", { taskId: task.id, step: step.number })
      .then((result) => {
        if (!cancelled) setDiff(result);
      })
      .catch((error) => {
        if (!cancelled) setDiffError(errorText(error));
      })
      .finally(() => {
        if (!cancelled) setDiffLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [diffOpen, sha, diff, diffError, diffLoading, task.id, step.number]);

  return (
    <section
      className="queue-card"
      id="queue-card-view"
      aria-label={`Card ${step.number}: ${step.title}`}
    >
      <header className="queue-card-head">
        <div className="queue-card-heading">
          <span className="queue-card-number">{String(step.number).padStart(2, "0")}</span>
          <h3>{step.title}</h3>
          <span className="queue-step-state" data-status={column}>
            {stepStatusLabel(step, current)}
          </span>
          {step.attempt > 0 && (
            <span className="queue-card-attempt">Attempt {step.attempt}</span>
          )}
        </div>
        <p className="queue-card-outcome">{step.outcome}</p>
        <div className="queue-card-meta">
          {step.verification && (
            <span>
              <span className="queue-card-label">Verify</span>
              <code>{step.verification}</code>
            </span>
          )}
          <span>
            <span className="queue-card-label">Commit</span>
            {sha ? (
              <code title={sha}>{sha}</code>
            ) : (
              <span className="queue-card-muted">No changes</span>
            )}
          </span>
          {step.dependsOn.length > 0 && (
            <span>
              <span className="queue-card-label">Depends on</span>
              {step.dependsOn.map((number) => `#${number}`).join(", ")}
            </span>
          )}
          {step.files.length > 0 && (
            <span>
              <span className="queue-card-label">Files</span>
              <code>{step.files.join(", ")}</code>
            </span>
          )}
          {step.components.length > 0 && (
            <span>
              <span className="queue-card-label">Components</span>
              {step.components.join(", ")}
            </span>
          )}
        </div>
        {step.summary && (
          <div className="queue-card-summary">
            <span className="queue-card-label">Handoff</span>
            <p>{step.summary}</p>
          </div>
        )}
        {step.note && (
          <p className={`queue-card-note${step.status === "failed" ? " error" : ""}`}>
            {step.note}
          </p>
        )}
      </header>

      {sha ? (
        <details
          className="queue-card-diff"
          open={diffOpen}
          onToggle={(event) => setDiffOpen(event.currentTarget.open)}
        >
          <summary>
            Commit diff <code>{shortSha(sha)}</code>
          </summary>
          {diffLoading && <p className="queue-card-muted">Loading diff…</p>}
          {diffError && <p className="queue-note error">{diffError}</p>}
          {diff && (
            <>
              {diff.truncated && (
                <p className="queue-note warning">
                  This diff is larger than 200 KB; the preview is truncated.
                </p>
              )}
              <pre className="queue-card-patch">
                {diff.patch || "This commit has no file changes."}
              </pre>
            </>
          )}
        </details>
      ) : (
        step.status === "done" && (
          <p className="queue-card-muted queue-card-no-diff">
            This card completed without file changes.
          </p>
        )
      )}

      <div
        className="queue-card-thread"
        ref={threadRef}
        onScroll={(event) => {
          const thread = event.currentTarget;
          stickToBottom.current =
            thread.scrollHeight - thread.scrollTop - thread.clientHeight < 40;
        }}
      >
        {session && sessionId ? (
          <ChatThread
            key={sessionId}
            sessionId={sessionId}
            items={session.items}
            running={session.running}
            compacting={session.compacting}
            pushing={false}
            activeRunId={session.activeRunId}
            readOnly
            onEditMessage={async () => {
              throw new Error("Card records are read-only.");
            }}
            onApproval={(item, choice) => onApproval(sessionId, item, choice)}
            onConfirmPlan={async () => false}
            onRevisePlan={() => {}}
            onCheckPlanBaseline={async () => {
              throw new Error("Plans are not available in a card session.");
            }}
            onLoadPlanCompare={async () => {
              throw new Error("Plans are not available in a card session.");
            }}
            onCancelPush={() => {}}
            onOpenFile={() => {}}
          />
        ) : sessionId && loadState === "failed" ? (
          <div className="queue-card-empty">
            <p>Could not load this card's transcript.</p>
            <button type="button" className="ghost" onClick={() => setLoadState("idle")}>
              Try again
            </button>
          </div>
        ) : sessionId ? (
          <p className="queue-card-empty">Loading card transcript…</p>
        ) : (
          <p className="queue-card-empty">
            {step.status === "pending"
              ? "This card has not run yet."
              : "No transcript was recorded for this card."}
          </p>
        )}
      </div>

      {session && session.pending.length > 0 && (
        <div className="queue-card-pending" aria-live="polite">
          {session.pending.map((input) => (
            <p key={input.id}>
              <span className="queue-card-label">
                {input.mode === "steer" ? "Steering" : "Queued"}
              </span>
              {input.text}
            </p>
          ))}
        </div>
      )}

      {live && sessionId ? (
        <TaskCardComposer
          sessionId={sessionId}
          text={draft}
          onChange={(text, sent) => onDraftChange(sessionId, text, sent)}
          onSend={(id, text) => sendToSession(id, text, "steer")}
        />
      ) : draft.trim() && (
        <div className="queue-card-pending">
          <span className="queue-card-label">Unsent draft</span>
          <p>{draft}</p>
        </div>
      )}
    </section>
  );
}
