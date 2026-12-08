import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRightRegular,
  CheckRegular,
  CopyRegular,
} from "@mingcute/react/core-regular";
import {
  blockedBy,
  boardColumns,
  shortSha,
  stepColumn,
  stepFileLabel,
  stepStatusLabel,
  type TaskStepView,
  type TaskView,
} from "./queue-model";

export function StepBoard({ task }: { task: TaskView }) {
  const columns = useMemo(() => boardColumns(task), [task]);
  const [expanded, setExpanded] = useState<number | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const boardRef = useRef<HTMLDivElement>(null);
  const focusedStep = useRef<number | null>(null);
  const copyTimer = useRef<number | null>(null);

  useEffect(() => {
    setExpanded(null);
    setCopied(null);
  }, [task.id]);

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
                task={task}
                open={expanded === step.number}
                copied={step.commitSha !== null && copied === step.commitSha}
                onToggle={() =>
                  setExpanded((current) =>
                    current === step.number ? null : step.number,
                  )
                }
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
    </div>
  );
}

function StepCard({
  step,
  task,
  open,
  copied,
  onToggle,
  onFocus,
  onCopy,
}: {
  step: TaskStepView;
  task: TaskView;
  open: boolean;
  copied: boolean;
  onToggle: () => void;
  onFocus: () => void;
  onCopy: (sha: string) => void;
}) {
  const column = stepColumn(step);
  const waiting = step.status === "pending" ? blockedBy(step, task) : [];
  const detailId = `queue-step-detail-${step.number}`;
  const sha = step.commitSha;
  return (
    <li className="queue-step" data-step={step.number}>
      <div
        className="queue-step-card"
        onKeyDown={(event) => {
          if (event.key === "Escape" && open) {
            event.preventDefault();
            onToggle();
          }
        }}
      >
        <button
          type="button"
          className="queue-step-main"
          aria-expanded={open}
          aria-controls={open ? detailId : undefined}
          onClick={onToggle}
          onFocus={onFocus}
        >
          <span className="queue-step-top">
            <ArrowRightRegular
              size={11}
              className={`queue-step-chevron${open ? " open" : ""}`}
              aria-hidden="true"
            />
            <span className="queue-step-number">
              {String(step.number).padStart(2, "0")}
            </span>
            <span className="queue-step-title">{step.title}</span>
            <span className="queue-step-state" data-status={column}>
              {stepStatusLabel(step)}
            </span>
          </span>
          {column === "blocked" && step.note ? (
            <span className="queue-step-note">{step.note}</span>
          ) : (
            <span className="queue-step-outcome">{step.outcome}</span>
          )}
          <span className="queue-step-meta">
            {step.verification && (
              <span className="queue-step-verify">Verify: {step.verification}</span>
            )}
            {waiting.length > 0 && (
              <span className="queue-step-waiting">
                Waiting on {waiting.map((number) => `#${number}`).join(", ")}
              </span>
            )}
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
        {open && (
          <div className="queue-step-detail" id={detailId}>
            <p>{step.outcome}</p>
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
                <code className="queue-step-full-sha">{sha}</code>
              </div>
            )}
          </div>
        )}
      </div>
    </li>
  );
}
