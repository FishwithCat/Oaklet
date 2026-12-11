import { useLayoutEffect, useMemo, useRef } from "react";
import {
  ArrowRightRegular,
  LoadingRegular,
} from "@mingcute/react/core-regular";
import {
  boardColumns,
  currentStepNumber,
  stepColumn,
  stepFileLabel,
  stepStatusLabel,
  type TaskStepView,
  type TaskView,
} from "./queue-model";

export function StepBoard({
  task,
  selected,
  onSelect,
}: {
  task: TaskView;
  selected: number | null;
  onSelect: (number: number) => void;
}) {
  const columns = useMemo(() => boardColumns(task), [task]);
  const current = currentStepNumber(task);
  const nextStep = task.steps.find((step) => step.status !== "done")?.number;
  const boardRef = useRef<HTMLDivElement>(null);
  const focusedStep = useRef<number | null>(null);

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
                selected={step.number === selected}
                onSelect={() => onSelect(step.number)}
                onFocus={() => {
                  focusedStep.current = step.number;
                }}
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
  current,
  next,
  selected,
  onSelect,
  onFocus,
}: {
  step: TaskStepView;
  current: boolean;
  next: boolean;
  selected: boolean;
  onSelect: () => void;
  onFocus: () => void;
}) {
  const column = stepColumn(step, current);
  return (
    <li
      className="queue-step"
      data-step={step.number}
      data-selected={selected ? "true" : undefined}
    >
      <div className="queue-step-card">
        <button
          type="button"
          className="queue-step-main"
          aria-pressed={selected}
          onClick={onSelect}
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
              <span>
                Depends on {step.dependsOn.map((number) => `#${number}`).join(", ")}
              </span>
            )}
            {step.files.length > 0 && <span>{stepFileLabel(step.files.length)}</span>}
          </span>
        </button>
      </div>
    </li>
  );
}
