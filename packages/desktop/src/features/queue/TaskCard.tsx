import { useEffect, useEffectEvent, useId, useLayoutEffect, useRef, useState } from "react";
import { ArrowLeftRegular, ArrowRightRegular, CloseRegular } from "@mingcute/react/core-regular";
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
  sessionId: string;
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

export function TaskCardDialog({
  onClose,
  onSelectStep,
  onViewCurrent,
  ...card
}: Omit<CardChatProps, "active" | "sessionId"> & {
  onClose: () => void;
  onSelectStep: (number: number) => void;
  onViewCurrent?: () => void;
}) {
  const { step, task } = card;
  const { sessionId } = step;
  const [showChat, setShowChat] = useState(false);
  const readingChat = showChat && Boolean(sessionId);
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const titleId = useId();
  const index = task.steps.findIndex((entry) => entry.number === step.number);
  const previous = task.steps[index - 1];
  const next = task.steps[index + 1];
  const current = step.number === currentStepNumber(task);

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    dialog.showModal();
    titleRef.current?.focus({ preventScroll: true });
    return () => dialog.close();
  }, []);

  function selectStep(number: number) {
    setShowChat(false);
    onSelectStep(number);
  }

  return (
    <dialog
      className={`modal queue-step-modal${readingChat ? " showing-chat" : ""}`}
      ref={dialogRef}
      aria-labelledby={titleId}
      onKeyDown={(event) => event.stopPropagation()}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <header className="queue-step-modal-head">
        <div className="queue-step-modal-toolbar">
          <div className="queue-step-modal-nav" role="group" aria-label="Browse steps">
            <button
              type="button"
              className="ghost"
              disabled={!previous}
              onClick={() => previous && selectStep(previous.number)}
            >
              <ArrowLeftRegular size={13} aria-hidden="true" />
              Previous step
            </button>
            <button
              type="button"
              className="ghost"
              disabled={!next}
              onClick={() => next && selectStep(next.number)}
            >
              Next step
              <ArrowRightRegular size={13} aria-hidden="true" />
            </button>
            {onViewCurrent && (
              <button type="button" className="ghost" onClick={() => {
                setShowChat(false);
                onViewCurrent();
                titleRef.current?.focus({ preventScroll: true });
              }}>
                View current step
              </button>
            )}
          </div>
          <button
            type="button"
            className="ghost icon-button"
            aria-label="Close step"
            onClick={onClose}
          >
            <CloseRegular size={16} aria-hidden="true" />
          </button>
        </div>
        <div className="queue-step-modal-title">
          <div className="queue-card-heading">
            <span className="queue-card-number">
              {String(step.number).padStart(2, "0")}
            </span>
            <h2 ref={titleRef} id={titleId} tabIndex={-1} aria-live="polite">{step.title}</h2>
            <span className="queue-step-state" data-status={stepColumn(step, current)}>
              {stepStatusLabel(step, current)}
            </span>
            {step.attempt > 0 && (
              <span className="queue-card-attempt">Attempt {step.attempt}</span>
            )}
          </div>
          {sessionId && (
            <button
              type="button"
              className={current && task.status === "running" && !readingChat ? "primary" : "ghost"}
              onClick={() => setShowChat(!readingChat)}
            >
              {readingChat ? "Back to details" : "View session"}
            </button>
          )}
        </div>
      </header>

      <div
        className="queue-step-modal-body"
        role="region"
        aria-label="Step details"
        tabIndex={0}
        hidden={readingChat}
        key={step.number}
      >
        <TaskCardDetail task={task} step={step} />
      </div>
      {sessionId && (
        <div className="queue-step-modal-body" hidden={!readingChat}>
          <TaskCardChat
            key={`${step.number}:${sessionId}`}
            {...card}
            sessionId={sessionId}
            active={readingChat}
          />
        </div>
      )}
    </dialog>
  );
}

/** The selected card's transcript, pending inputs and steer composer. */
function TaskCardChat({
  task,
  step,
  sessionId,
  session,
  active,
  loadSession,
  sendToSession,
  onApproval,
  draft,
  onDraftChange,
}: CardChatProps) {
  const [loadAttempt, setLoadAttempt] = useState(0);
  const [failedAttempt, setFailedAttempt] = useState(-1);
  const load = useEffectEvent(loadSession);
  const threadRef = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const current = step.number === currentStepNumber(task);
  const live =
    task.status === "running" && step.status === "running" && current;

  // The transcript stays mounted while details are open, so only follow new
  // messages once it is visible and the user has not scrolled up.
  useLayoutEffect(() => {
    const thread = threadRef.current;
    if (thread && active && stickToBottom.current)
      thread.scrollTop = thread.scrollHeight;
  }, [active, session?.items, session?.pending.length]);

  useEffect(() => {
    if (!active || session || failedAttempt === loadAttempt) return;
    let cancelled = false;
    void load(sessionId).then((loaded) => {
      if (!cancelled && !loaded) setFailedAttempt(loadAttempt);
    });
    return () => {
      cancelled = true;
    };
  }, [active, sessionId, session, loadAttempt, failedAttempt]);

  return (
    <section
      className="queue-card-chat"
      aria-label={`Card ${step.number} chat`}
    >
      <div
        className="queue-card-thread"
        role="region"
        aria-label="Transcript"
        tabIndex={0}
        ref={threadRef}
        onScroll={(event) => {
          const thread = event.currentTarget;
          stickToBottom.current =
            thread.scrollHeight - thread.scrollTop - thread.clientHeight < 40;
        }}
      >
        {session ? (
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
        ) : failedAttempt === loadAttempt ? (
          <div className="queue-card-empty">
            <p>Could not load this card's transcript.</p>
            <button
              type="button"
              className="ghost"
              onClick={() => setLoadAttempt((attempt) => attempt + 1)}
            >
              Try again
            </button>
          </div>
        ) : (
          <p className="queue-card-empty">Loading card transcript…</p>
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

      {live ? (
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
export function TaskCardDetail({ task, step }: { task: TaskView; step: TaskStepView }) {
  const sha = step.commitSha;

  return (
    <section
      className="queue-card-detail"
      aria-label={`Card ${step.number} details`}
    >
      <header className="queue-card-head">
        {step.summary && (
          <div className="queue-card-summary">
            <span className="queue-card-label">Result</span>
            <p>{step.summary}</p>
          </div>
        )}
        {step.note && (
          <p className={`queue-card-note${step.status === "failed" ? " error" : ""}`}>
            {step.note}
          </p>
        )}
        <div className="queue-card-summary">
          <span className="queue-card-label">Expected outcome</span>
          <p>{step.outcome}</p>
        </div>
        <div className="queue-card-meta">
          {step.verification && (
            <span>
              <span className="queue-card-label">Verify</span>
              <code>{step.verification}</code>
            </span>
          )}
          {sha && (
            <span>
              <span className="queue-card-label">Commit</span>
              <code title={sha}>{sha}</code>
            </span>
          )}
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
