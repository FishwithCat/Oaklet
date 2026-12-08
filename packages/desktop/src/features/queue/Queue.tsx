import { useEffect, useMemo, useState, type KeyboardEvent } from "react";
import {
  Chat3Regular,
  Delete2Regular,
  GitBranch2Regular,
  ListCheck3Regular,
  PlayCircleRegular,
  Refresh3Regular,
  StopCircleRegular,
} from "@mingcute/react/core-regular";
import { confirm } from "@tauri-apps/plugin-dialog";
import {
  TASK_FILTERS,
  filterTasks,
  priorityLabel,
  relativeTime,
  sortTasks,
  taskActions,
  taskCounts,
  taskProgress,
  taskStatusLabel,
  type TaskFilter,
  type TaskPriority,
  type TaskSort,
  type TaskView,
} from "./queue-model";
import { StepBoard } from "./StepBoard";
import { useQueue } from "./useQueue";

const PRIORITIES: TaskPriority[] = ["low", "normal", "high", "urgent"];

export function Queue({
  active,
  workspace,
  onOpenSession,
}: {
  active: boolean;
  workspace: string;
  onOpenSession: (id: string) => void;
}) {
  const {
    tasks,
    selectedId,
    loading,
    error,
    busy,
    selectTask,
    refresh,
    setPriority,
    removeTask,
    executeTask,
    stopTask,
  } = useQueue({ workspace, active });
  const [filter, setFilter] = useState<TaskFilter>("all");
  const [sort, setSort] = useState<TaskSort>("priority");
  const [savingPriority, setSavingPriority] = useState(false);
  const counts = useMemo(() => taskCounts(tasks), [tasks]);
  const visible = useMemo(
    () => sortTasks(filterTasks(tasks, filter), sort),
    [tasks, filter, sort],
  );
  const selectedTask = tasks.find((task) => task.id === selectedId) ?? null;

  // Keep the detail pane aligned with the list after filtering or deleting.
  useEffect(() => {
    if (visible.length === 0) return;
    if (visible.some((task) => task.id === selectedId)) return;
    selectTask(visible[0]!.id);
  }, [visible, selectedId, selectTask]);

  async function changePriority(taskId: string, priority: TaskPriority) {
    setSavingPriority(true);
    try {
      await setPriority(taskId, priority);
    } finally {
      setSavingPriority(false);
    }
  }

  async function remove(task: TaskView) {
    const index = visible.findIndex((entry) => entry.id === task.id);
    const next = visible[index + 1] ?? visible[index - 1];
    const confirmed = await confirm(
      `Remove "${task.title}" from the queue? Its plan and steps will be deleted.`,
      {
        title: "Remove task",
        kind: "warning",
        okLabel: "Remove",
        cancelLabel: "Cancel",
      },
    ).catch(() => false);
    if (confirmed) await removeTask(task.id, next?.id ?? null);
  }

  async function execute(task: TaskView) {
    const sessionId = await executeTask(task.id);
    if (sessionId) onOpenSession(sessionId);
  }

  function moveTask(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    let destination: number;
    switch (event.key) {
      case "ArrowUp":
        destination = index - 1;
        break;
      case "ArrowDown":
        destination = index + 1;
        break;
      case "Home":
        destination = 0;
        break;
      case "End":
        destination = visible.length - 1;
        break;
      default:
        return;
    }
    if (
      destination < 0 ||
      destination >= visible.length ||
      destination === index
    ) {
      return;
    }
    event.preventDefault();
    selectTask(visible[destination]!.id);
    const button =
      event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>(
        ".queue-task",
      )[destination];
    button?.focus({ preventScroll: true });
    button?.scrollIntoView({ block: "nearest" });
  }

  const emptyList =
    tasks.length === 0
      ? "Finish a discussion in Chat and type /push; the task appears here."
      : filter === "all"
        ? "No tasks match this view."
        : `No ${taskStatusLabel(filter).toLowerCase()} tasks.`;

  return (
    <section className="queue" hidden={!active} aria-label="Queue Task">
      <header className="view-bar">
        <span className="view-bar-icon" aria-hidden="true">
          <ListCheck3Regular size={14} />
        </span>
        <span className="view-bar-title">Queue Task</span>
        <div className="queue-filters" role="group" aria-label="Filter tasks">
          {TASK_FILTERS.map((option) => (
            <button
              key={option}
              type="button"
              className={`queue-filter${filter === option ? " active" : ""}`}
              onClick={() => setFilter(option)}
              aria-pressed={filter === option}
            >
              {option === "all" ? "All" : taskStatusLabel(option)}
              <span className="queue-filter-count">{counts[option]}</span>
            </button>
          ))}
        </div>
        <button
          type="button"
          className="ghost icon-button view-bar-refresh"
          onClick={refresh}
          disabled={loading}
          aria-label="Refresh queue"
          title="Refresh queue"
        >
          <Refresh3Regular size={14} className={loading ? "spin" : ""} />
        </button>
      </header>

      {error && (
        <p className="queue-error" role="status">
          {error} <button type="button" onClick={refresh}>Try again</button>
        </p>
      )}

      <div className="queue-body">
        <aside className="queue-list" aria-label="Queued tasks">
          <div className="queue-list-head">
            <span className="queue-list-title">Tasks</span>
            <select
              className="queue-sort"
              value={sort}
              onChange={(event) => setSort(event.target.value as TaskSort)}
              aria-label="Sort tasks"
            >
              <option value="priority">Priority</option>
              <option value="newest">Newest</option>
            </select>
          </div>
          <div className="queue-list-body">
            {visible.map((task, index) => {
              const progress = taskProgress(task);
              const selected = task.id === selectedId;
              return (
                <button
                  key={task.id}
                  type="button"
                  className={`queue-task${selected ? " active" : ""}`}
                  data-status={task.status}
                  onClick={() => selectTask(task.id)}
                  onFocus={() => selectTask(task.id)}
                  onKeyDown={(event) => moveTask(event, index)}
                  aria-current={selected ? "true" : undefined}
                >
                  <span className="queue-task-title">{task.title}</span>
                  <span className="queue-task-meta">
                    <span className="queue-status-dot" aria-hidden="true" />
                    <span>{taskStatusLabel(task.status)}</span>
                    {task.priority !== "normal" && (
                      <span className={`queue-task-priority ${task.priority}`}>
                        {priorityLabel(task.priority)}
                      </span>
                    )}
                    <span className="queue-task-progress">
                      {progress.done}/{progress.total}
                    </span>
                    <span className="queue-task-time">
                      {relativeTime(task.updatedAt)}
                    </span>
                  </span>
                  <span className="queue-task-source">
                    {task.sourceSessionTitle || "No source chat"}
                  </span>
                </button>
              );
            })}
            {!loading && visible.length === 0 && (
              <p className="queue-list-note">{emptyList}</p>
            )}
            {loading && tasks.length === 0 && (
              <p className="queue-list-note">Loading tasks…</p>
            )}
          </div>
        </aside>

        <div className="queue-detail">
          {selectedTask ? (
            <TaskDetail
              task={selectedTask}
              savingPriority={savingPriority}
              busyAction={busy?.id === selectedTask.id ? busy.action : null}
              onPriority={(priority) =>
                changePriority(selectedTask.id, priority)
              }
              onExecute={() => execute(selectedTask)}
              onStop={() => {
                void stopTask(selectedTask.id);
              }}
              onOpenSession={onOpenSession}
              onRemove={() => remove(selectedTask)}
            />
          ) : (
            <div className="queue-detail-empty">
              <ListCheck3Regular size={22} aria-hidden="true" />
              <p>Select a task on the left, or push a chat with /push.</p>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

function TaskDetail({
  task,
  savingPriority,
  busyAction,
  onPriority,
  onExecute,
  onStop,
  onOpenSession,
  onRemove,
}: {
  task: TaskView;
  savingPriority: boolean;
  busyAction: "execute" | "stop" | null;
  onPriority: (priority: TaskPriority) => void;
  onExecute: () => void;
  onStop: () => void;
  onOpenSession: (id: string) => void;
  onRemove: () => void;
}) {
  const actions = taskActions(task);
  const progress = taskProgress(task);
  const percent = progress.total === 0 ? 0 : Math.round((progress.done / progress.total) * 100);
  const note = statusNote(task);
  return (
    <div className="queue-detail-scroll">
      <header className="queue-head">
        <div className="queue-head-top">
          <div className="queue-title-group">
            <h2 className="queue-title">{task.title}</h2>
            <div className="queue-sub">
              <span className="queue-id" title={task.id}>{task.id}</span>
              {task.branch && (
                <code className="queue-branch" title={task.worktreePath ?? undefined}>
                  <GitBranch2Regular size={11} aria-hidden="true" />
                  {task.branch}
                </code>
              )}
              {task.sourceSessionId ? (
                <button
                  type="button"
                  className="queue-link"
                  onClick={() => onOpenSession(task.sourceSessionId!)}
                >
                  From {task.sourceSessionTitle || "chat"}
                </button>
              ) : (
                task.sourceSessionTitle && (
                  <span>From {task.sourceSessionTitle}</span>
                )
              )}
            </div>
          </div>
          <div className="queue-badges">
            <span className={`queue-status ${task.status}`}>
              {taskStatusLabel(task.status)}
            </span>
            <select
              className="queue-priority"
              value={task.priority}
              onChange={(event) => onPriority(event.target.value as TaskPriority)}
              disabled={savingPriority}
              aria-label="Task priority"
            >
              {PRIORITIES.map((priority) => (
                <option key={priority} value={priority}>
                  {priorityLabel(priority)}
                </option>
              ))}
            </select>
          </div>
        </div>

        <div className="queue-progress">
          <span className="queue-progress-count">
            {progress.done}/{progress.total}
          </span>
          <span className="queue-progress-bar" aria-hidden="true">
            <span style={{ width: `${percent}%` }} />
          </span>
        </div>
        <p className="sr-only" aria-live="polite">
          {taskStatusLabel(task.status)}, {progress.done} of {progress.total} steps complete.
        </p>

        <div className="queue-actions">
          {(actions.includes("execute") || actions.includes("continue")) && (
            <button
              type="button"
              className="primary"
              onClick={onExecute}
              disabled={busyAction !== null}
            >
              <PlayCircleRegular size={13} aria-hidden="true" />
              {busyAction === "execute"
                ? "Starting…"
                : actions.includes("execute")
                  ? "Execute"
                  : "Continue"}
            </button>
          )}
          {actions.includes("stop") && (
            <button
              type="button"
              className="ghost"
              onClick={onStop}
              disabled={busyAction !== null}
            >
              <StopCircleRegular size={13} aria-hidden="true" />
              {busyAction === "stop" ? "Stopping…" : "Stop"}
            </button>
          )}
          {actions.includes("open") && task.sessionId && (
            <button
              type="button"
              className="ghost"
              onClick={() => onOpenSession(task.sessionId!)}
            >
              <Chat3Regular size={13} aria-hidden="true" />
              Open chat
            </button>
          )}
          {actions.includes("remove") && (
            <button
              type="button"
              className="ghost queue-remove"
              onClick={onRemove}
            >
              <Delete2Regular size={13} aria-hidden="true" />
              Remove
            </button>
          )}
        </div>

        <p className={`queue-note${note.tone ? ` ${note.tone}` : ""}`}>
          {note.text}
        </p>
      </header>

      <div className="queue-summary">
        <section className="queue-section">
          <h3>Objective</h3>
          <p>{task.objective || "No objective recorded."}</p>
        </section>
        <section className="queue-section">
          <h3>Changes</h3>
          <p>{task.changes || "No implementation notes."}</p>
        </section>
        {(task.risks.length > 0 || task.questions.length > 0) && (
          <div className="queue-disclosures">
            {task.risks.length > 0 && (
              <details>
                <summary>Risks · {task.risks.length}</summary>
                <ul>
                  {task.risks.map((risk) => <li key={risk}>{risk}</li>)}
                </ul>
              </details>
            )}
            {task.questions.length > 0 && (
              <details className="questions">
                <summary>Questions · {task.questions.length}</summary>
                <ul>
                  {task.questions.map((question) => (
                    <li key={question}>{question}</li>
                  ))}
                </ul>
              </details>
            )}
          </div>
        )}
      </div>

      <StepBoard task={task} />
    </div>
  );
}

function statusNote(task: TaskView): { text: string; tone: "" | "warning" | "error" } {
  switch (task.status) {
    case "ready":
      if (task.error) {
        return {
          text: `Could not start: ${task.error}`,
          tone: "error",
        };
      }
      return {
        text: "Not started. Executing creates an isolated worktree and the agent advances one step at a time.",
        tone: "",
      };
    case "running":
      return {
        text: "The agent is executing this task; completed steps move automatically.",
        tone: "",
      };
    case "paused":
      return {
        text: task.error
          ? `Paused: ${task.error} Completed steps are kept; you can continue.`
          : "Paused. Completed steps are kept; you can continue.",
        tone: task.error ? "error" : "",
      };
    case "done":
      return {
        text: task.error
          ? `All steps completed. ${task.error}`
          : "All steps completed. The branch and worktree are kept.",
        tone: task.error ? "warning" : "",
      };
  }
}
