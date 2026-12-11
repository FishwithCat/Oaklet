import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ArrowRightRegular,
  CheckRegular,
  CloseRegular,
  CopyRegular,
  LoadingRegular,
} from "@mingcute/react/core-regular";
import {
  blockedBy,
  boardColumns,
  currentStepNumber,
  shortSha,
  stepColumn,
  stepFileLabel,
  stepStatusLabel,
  type TaskStepView,
  type TaskView,
} from "./queue-model";

export function StepBoard({ task }: { task: TaskView }) {
  const columns = useMemo(() => boardColumns(task), [task]);
  const current = currentStepNumber(task);
  const nextStep = task.steps.find((step) => step.status !== "done")?.number;
  const [detail, setDetail] = useState<number | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const boardRef = useRef<HTMLDivElement>(null);
  const focusedStep = useRef<number | null>(null);
  const triggerStep = useRef<number | null>(null);
  const copyTimer = useRef<number | null>(null);

  useEffect(() => {
    setDetail(null);
    setCopied(null);
    triggerStep.current = null;
  }, [task.id]);

  // Return focus to the card that opened the dialog once it closes.
  useEffect(() => {
    if (detail !== null) return;
    const number = triggerStep.current;
    if (number === null) return;
    triggerStep.current = null;
    boardRef.current
      ?.querySelector<HTMLButtonElement>(
        `[data-step="${number}"] .queue-step-main`,
      )
      ?.focus({ preventScroll: true });
  }, [detail]);

  useEffect(() => () => {
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
  }, []);

  // A refresh can move a card to another column and replace its DOM node.
  useLayoutEffect(() => {
    const number = focusedStep.current;
    if (number === null || document.activeElement !== document.body) return;
    boardRef.current
      ?.querySelector<HTMLButtonElement>(
        `[data-step="${number}"] .queue-step-main`,
      )
      ?.focus({ preventScroll: true });
  }, [task.steps]);

  async function copySha(sha: string) {
    try {
      await navigator.clipboard.writeText(sha);
      setCopied(sha);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(null), 1_400);
    } catch {
      // Clipboard access can be denied; the full SHA stays visible in details.
    }
  }

  const detailStep =
    detail === null
      ? undefined
      : task.steps.find((step) => step.number === detail);

  return (
    <div className="queue-board" ref={boardRef} role="group" aria-label="Task steps">
      {columns.map((column) => (
        <section
          key={column.id}
          className="queue-column"
          aria-labelledby={`queue-column-${column.id}`}
        >
          <header className="queue-column-head" id={`queue-column-${column.id}`}>
            <span>{column.title}</span>
            <span className="queue-column-count">{column.steps.length}</span>
          </header>
          <ul className="queue-column-body">
            {column.steps.map((step) => (
              <StepCard
                key={step.number}
                step={step}
                current={step.number === current}
                next={step.number === nextStep}
                copied={step.commitSha !== null && copied === step.commitSha}
                onOpen={() => {
                  triggerStep.current = step.number;
                  setDetail(step.number);
                }}
                onFocus={() => {
                  focusedStep.current = step.number;
                }}
                onCopy={copySha}
              />
            ))}
            {column.steps.length === 0 && (
              <li className="queue-column-empty">{column.empty}</li>
            )}
          </ul>
        </section>
      ))}
      {detailStep && (
        <StepDialog
          step={detailStep}
          task={task}
          copied={copied}
          onClose={() => setDetail(null)}
          onCopy={copySha}
        />
      )}
    </div>
  );
}

function StepCard({
  step,
  current,
  next,
  copied,
  onOpen,
  onFocus,
  onCopy,
}: {
  step: TaskStepView;
  current: boolean;
  next: boolean;
  copied: boolean;
  onOpen: () => void;
  onFocus: () => void;
  onCopy: (sha: string) => void;
}) {
  const column = stepColumn(step, current);
  const sha = step.commitSha;
  return (
    <li className="queue-step" data-step={step.number}>
      <div className="queue-step-card">
        <button
          type="button"
          className="queue-step-main"
          aria-haspopup="dialog"
          onClick={onOpen}
          onFocus={onFocus}
        >
          <span className="queue-step-top">
            <span className="queue-step-number">
              {String(step.number).padStart(2, "0")}
            </span>
            <span className="queue-step-state" data-status={column}>
              {column === "running" && (
                <LoadingRegular size={9} className="spin" aria-hidden="true" />
              )}
              {stepStatusLabel(step, current)}
            </span>
            {next && column !== "running" && (
              <ArrowRightRegular
                size={11}
                className="queue-step-chevron"
                aria-hidden="true"
              />
            )}
          </span>
          <span className="queue-step-title">{step.title}</span>
          <span className="queue-step-meta">
            {step.dependsOn.length > 0 && (
              <span>Depends on {step.dependsOn.map((number) => `#${number}`).join(", ")}</span>
            )}
            {step.files.length > 0 && <span>{stepFileLabel(step.files.length)}</span>}
          </span>
        </button>
        {sha && (
          <div className="queue-step-foot">
            <button
              type="button"
              className="queue-sha"
              onClick={() => {
                onCopy(sha);
              }}
              title="Copy full commit SHA"
            >
              {copied ? <CheckRegular size={11} /> : <CopyRegular size={11} />}
              <span>{copied ? "Copied" : `Commit ${shortSha(sha)}`}</span>
            </button>
          </div>
        )}
      </div>
    </li>
  );
}

function StepDialog({
  step,
  task,
  copied,
  onClose,
  onCopy,
}: {
  step: TaskStepView;
  task: TaskView;
  copied: string | null;
  onClose: () => void;
  onCopy: (sha: string) => void;
}) {
  const titleId = useId();

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    }
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onClose]);

  const current = step.number === currentStepNumber(task);
  const column = stepColumn(step, current);
  const waiting = column === "pending" ? blockedBy(step, task) : [];
  const sha = step.commitSha;
  const commitCopied = sha !== null && copied === sha;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="modal queue-step-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
      >
        <button
          type="button"
          className="ghost icon-button modal-close"
          onClick={onClose}
          aria-label="Close step details"
          title="Close"
          autoFocus
        >
          <CloseRegular size={16} aria-hidden="true" />
        </button>

        <h2 id={titleId}>
          <span className="queue-step-modal-number">
            {String(step.number).padStart(2, "0")}
          </span>{" "}
          {step.title}
        </h2>
        <p className="queue-step-modal-status">
          <span className="queue-step-state" data-status={column}>
            {column === "running" && (
              <LoadingRegular size={10} className="spin" aria-hidden="true" />
            )}
            {stepStatusLabel(step, current)}
          </span>
          {waiting.length > 0 && (
            <span className="queue-step-waiting">
              Waiting on {waiting.map((number) => `#${number}`).join(", ")}
            </span>
          )}
        </p>

        <p className="queue-step-modal-outcome">{step.outcome}</p>

        <div className="queue-step-detail">
          {step.verification && (
            <div className="queue-step-detail-row">
              <span>Verify</span>
              <code>{step.verification}</code>
            </div>
          )}
          {step.dependsOn.length > 0 && (
            <div className="queue-step-detail-row">
              <span>Depends on</span>
              <span>{step.dependsOn.map((number) => `#${number}`).join(", ")}</span>
            </div>
          )}
          {step.components.length > 0 && (
            <div className="queue-step-detail-row">
              <span>Components</span>
              <span>{step.components.join(", ")}</span>
            </div>
          )}
          {step.files.length > 0 && (
            <div className="queue-step-detail-row">
              <span>Files</span>
              <ul>
                {step.files.map((path) => (
                  <li key={path}>
                    <code>{path}</code>
                  </li>
                ))}
              </ul>
            </div>
          )}
          {step.note && (
            <div className="queue-step-detail-row">
              <span>Note</span>
              <span>{step.note}</span>
            </div>
          )}
          {sha && (
            <div className="queue-step-detail-row">
              <span>Commit</span>
              <span className="queue-step-commit">
                <code className="queue-step-full-sha">{sha}</code>
                <button
                  type="button"
                  className="ghost icon-button"
                  onClick={() => {
                    onCopy(sha);
                  }}
                  title={commitCopied ? "Commit SHA copied" : "Copy full commit SHA"}
                  aria-label={commitCopied ? "Commit SHA copied" : "Copy full commit SHA"}
                >
                  {commitCopied ? <CheckRegular size={12} /> : <CopyRegular size={12} />}
                </button>
              </span>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
