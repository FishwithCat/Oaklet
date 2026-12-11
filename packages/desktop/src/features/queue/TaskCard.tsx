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

type CardChatProps = {
  task: TaskView;
  step: TaskStepView;
  session: SessionView | undefined;
  active: boolean;
  loadSession: (id: string) => Promise<boolean>;
  sendToSession: (
    id: string,
    text: string,
    mode?: SendMode,
  ) => Promise<boolean>;
  onApproval: (
    sessionId: string,
    item: ToolItem,
    choice: ApprovalChoice,
  ) => void;
  draft: string;
  onDraftChange: (sessionId: string, text: string, sent?: string) => void;
};

/** The selected card's transcript, pending inputs and steer composer. */
export function TaskCardChat({
  task,
  step,
  session,
  active,
  loadSession,
  sendToSession,
  onApproval,
  draft,
  onDraftChange,
}: CardChatProps) {
  const [loadState, setLoadState] = useState<"idle" | "loading" | "failed">(
    "idle",
  );
  const threadRef = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const current = step.number === currentStepNumber(task);
  const column = stepColumn(step, current);
  const live =
    task.status === "running" && step.status === "running" && current;
  const sessionId = step.sessionId;

  // The panel stays mounted while another tab is open, so only follow new
  // messages once it is visible and the user has not scrolled up.
  useLayoutEffect(() => {
    const thread = threadRef.current;
    if (thread && active && stickToBottom.current)
      thread.scrollTop = thread.scrollHeight;
  }, [active, session?.items, session?.pending.length]);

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

  return (
    <section
      className="queue-card-chat"
      aria-label={`Card ${step.number} chat`}
    >
      <header className="queue-card-head">
        <div className="queue-card-heading">
          <span className="queue-card-number">
            {String(step.number).padStart(2, "0")}
          </span>
          <h3>{step.title}</h3>
          <span className="queue-step-state" data-status={column}>
            {stepStatusLabel(step, current)}
          </span>
          {step.attempt > 0 && (
            <span className="queue-card-attempt">Attempt {step.attempt}</span>
          )}
        </div>
      </header>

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
            <button
              type="button"
              className="ghost"
              onClick={() => setLoadState("idle")}
            >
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
      ) : draft.trim() ? (
        <div className="queue-card-pending">
          <span className="queue-card-label">Unsent draft</span>
          <p>{draft}</p>
        </div>
      ) : null}
    </section>
  );
}

/** The selected card's outcome, commit metadata and diff. */
export function TaskCardDetail({
  task,
  step,
}: {
  task: TaskView;
  step: TaskStepView;
}) {
  const current = step.number === currentStepNumber(task);
  const column = stepColumn(step, current);
  const sha = step.commitSha;

  return (
    <section
      className="queue-card-detail"
      aria-label={`Card ${step.number} details`}
    >
      <header className="queue-card-head">
        <div className="queue-card-heading">
          <span className="queue-card-number">
            {String(step.number).padStart(2, "0")}
          </span>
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
          <p
            className={`queue-card-note${step.status === "failed" ? " error" : ""}`}
          >
            {step.note}
          </p>
        )}
      </header>

      {sha ? (
        <TaskCardDiff key={sha} taskId={task.id} step={step.number} sha={sha} />
      ) : (
        step.status === "done" && (
          <p className="queue-card-muted queue-card-no-diff">
            This card completed without file changes.
          </p>
        )
      )}
    </section>
  );
}

function TaskCardDiff({
  taskId,
  step,
  sha,
}: {
  taskId: string;
  step: number;
  sha: string;
}) {
  const [diff, setDiff] = useState<
    CardDiff | { error: string } | "loading" | null
  >(null);
  const requested = useRef(false);

  return (
    <details
      className="queue-card-diff"
      onToggle={(event) => {
        if (!event.currentTarget.open || requested.current) return;
        requested.current = true;
        setDiff("loading");
        void invoke<CardDiff>("task_step_diff", { taskId, step }).then(
          setDiff,
          (error) => {
            setDiff({ error: errorText(error) });
          },
        );
      }}
    >
      <summary>
        Commit diff <code>{shortSha(sha)}</code>
      </summary>
      {diff === "loading" && <p className="queue-card-muted">Loading diff…</p>}
      {diff &&
        diff !== "loading" &&
        ("error" in diff ? (
          <p className="queue-note error">{diff.error}</p>
        ) : (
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
        ))}
    </details>
  );
}
