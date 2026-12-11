import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import {
  BulbRegular,
  Delete2Regular,
  GitBranch2Regular,
  LoadingRegular,
  PlayCircleRegular,
  Refresh3Regular,
  RocketRegular,
  StopCircleRegular,
} from "@mingcute/react/core-regular";
import { confirm } from "@tauri-apps/plugin-dialog";
import {
  TASK_FILTERS,
  currentStepNumber,
  filterTasks,
  followedStepNumber,
  initialStepNumber,
  priorityLabel,
  relativeTime,
  removeTaskMessage,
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
import { TaskCardChat, TaskCardDetail } from "./TaskCard";
import { useQueue } from "./useQueue";
import type { ApprovalChoice, ToolItem } from "../chat/process-model";
import type { SendMode, SessionView } from "../chat/session-model";

const PRIORITIES: TaskPriority[] = ["low", "normal", "high", "urgent"];

const TASK_TABS = [
  { id: "tasks", label: "Tasks" },
  { id: "chat", label: "Chat" },
  { id: "detail", label: "Detail" },
] as const;

type TaskTab = (typeof TASK_TABS)[number]["id"];

export function Queue({
  active,
  workspace,
  onOpenSession,
  sessions,
  loadSession,
  sendToSession,
  onCardApproval,
}: {
  active: boolean;
  workspace: string;
  onOpenSession: (id: string) => void;
  sessions: Record<string, SessionView>;
  loadSession: (id: string) => Promise<boolean>;
  sendToSession: (id: string, text: string, mode?: SendMode) => Promise<boolean>;
  onCardApproval: (
    sessionId: string,
    item: ToolItem,
    choice: ApprovalChoice,
  ) => void;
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
  const [cardDrafts, setCardDrafts] = useState<Record<string, string>>({});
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
      removeTaskMessage(task),
      {
        title: "Remove task",
        kind: "warning",
        okLabel: "Remove",
        cancelLabel: "Cancel",
      },
    ).catch(() => false);
    if (!confirmed) return;
    const result = await removeTask(task.id, next?.id ?? null);
    if (result !== "dirty") return;
    const forced = await confirm(
      `The worktree for "${task.title}" has uncommitted changes. Remove it anyway? Those changes${task.branch ? ` and local branch "${task.branch}"` : ""} will be lost.`,
      {
        title: "Discard worktree changes",
        kind: "warning",
        okLabel: "Remove anyway",
        cancelLabel: "Cancel",
      },
    ).catch(() => false);
    if (forced) await removeTask(task.id, next?.id ?? null, true);
  }

  async function execute(task: TaskView) {
    await executeTask(task.id);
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
          <RocketRegular size={14} />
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
                    {task.status === "running" ? (
                      <LoadingRegular size={10} className="spin" aria-hidden="true" />
                    ) : (
                      <span className="queue-status-dot" aria-hidden="true" />
                    )}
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
              key={selectedTask.id}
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
              sessions={sessions}
              loadSession={loadSession}
              sendToSession={sendToSession}
              onCardApproval={onCardApproval}
              drafts={cardDrafts}
              onDraftChange={(id, text, sent) => setCardDrafts((current) => {
                if (sent !== undefined && current[id] !== sent) return current;
                const next = { ...current };
                if (text) next[id] = text;
                else delete next[id];
                return next;
              })}
            />
          ) : (
            <div className="queue-detail-empty">
              <BulbRegular size={22} aria-hidden="true" />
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
  sessions,
  loadSession,
  sendToSession,
  onCardApproval,
  drafts,
  onDraftChange,
}: {
  task: TaskView;
  savingPriority: boolean;
  busyAction: "execute" | "stop" | null;
  onPriority: (priority: TaskPriority) => void;
  onExecute: () => void;
  onStop: () => void;
  onOpenSession: (id: string) => void;
  onRemove: () => void;
  sessions: Record<string, SessionView>;
  loadSession: (id: string) => Promise<boolean>;
  sendToSession: (id: string, text: string, mode?: SendMode) => Promise<boolean>;
  drafts: Record<string, string>;
  onDraftChange: (id: string, text: string, sent?: string) => void;
  onCardApproval: (
    sessionId: string,
    item: ToolItem,
    choice: ApprovalChoice,
  ) => void;
}) {
  const [selectedStep, setSelectedStep] = useState<number | null>(() =>
    initialStepNumber(task),
  );
  const [tab, setTab] = useState<TaskTab>("tasks");
  const followCurrent = useRef(true);
  const current = currentStepNumber(task);

  // Auto-advance moves the current card without any queue action, so follow it
  // until the user opens another card.
  useEffect(() => {
    setSelectedStep((selected) =>
      followedStepNumber(task, selected, followCurrent.current),
    );
  }, [task]);

  function selectStep(number: number) {
    followCurrent.current = number === current;
    setSelectedStep(number);
  }

  function openCard(number: number) {
    selectStep(number);
    setTab("chat");
  }

  function selectTab(next: TaskTab) {
    const hasCard = task.steps.some((step) => step.number === selectedStep);
    if (next !== "tasks" && !hasCard) {
      const first = task.steps[0];
      if (first) selectStep(first.number);
    }
    setTab(next);
  }

  const actions = taskActions(task);
  const progress = taskProgress(task);
  const percent = progress.total === 0 ? 0 : Math.round((progress.done / progress.total) * 100);
  const note = statusNote(task);
  const selectedCard = task.steps.find((step) => step.number === selectedStep) ?? null;
  return (
    <div className="queue-detail-scroll">
      <header className="queue-head">
        <div>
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

        <div className="queue-toolbar">
          <div className="queue-progress">
            <span className={`queue-status ${task.status}`}>
              {task.status === "running" && (
                <LoadingRegular size={10} className="spin" aria-hidden="true" />
              )}
              {taskStatusLabel(task.status)}
            </span>
            <span className="queue-progress-count">
              {progress.done}/{progress.total}
            </span>
            <span className="queue-progress-bar" aria-hidden="true">
              <span style={{ width: `${percent}%` }} />
            </span>
          </div>
          <div className="queue-actions">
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
            {actions.includes("remove") && (
              <button
                type="button"
                className="ghost queue-remove"
                onClick={onRemove}
                disabled={busyAction !== null}
              >
                <Delete2Regular size={13} aria-hidden="true" />
                Remove
              </button>
            )}
          </div>
        </div>
        <p className="sr-only" aria-live="polite">
          {taskStatusLabel(task.status)}, {progress.done} of {progress.total} steps complete.
        </p>

        {note && (
          <p className={`queue-note${note.tone ? ` ${note.tone}` : ""}`}>
            {note.text}
          </p>
        )}
      </header>

      <div className="queue-tabs" role="tablist" aria-label="Task view">
        {TASK_TABS.map((option) => (
          <button
            key={option.id}
            type="button"
            role="tab"
            id={`queue-tab-${option.id}`}
            className={`queue-tab${tab === option.id ? " active" : ""}`}
            aria-selected={tab === option.id}
            aria-controls={`queue-panel-${option.id}`}
            onClick={() => selectTab(option.id)}
          >
            {option.label}
          </button>
        ))}
      </div>

      <div
        className="queue-tab-panel"
        id="queue-panel-tasks"
        role="tabpanel"
        aria-labelledby="queue-tab-tasks"
        hidden={tab !== "tasks"}
      >
        <StepBoard
          task={task}
          selected={selectedCard?.number ?? null}
          onSelect={openCard}
        />
      </div>

      <div
        className="queue-tab-panel"
        id="queue-panel-chat"
        role="tabpanel"
        aria-labelledby="queue-tab-chat"
        hidden={tab !== "chat"}
      >
        {selectedCard ? (
          <TaskCardChat
            key={`${task.id}:${selectedCard.number}:chat`}
            task={task}
            step={selectedCard}
            session={
              selectedCard.sessionId
                ? sessions[selectedCard.sessionId]
                : undefined
            }
            active={tab === "chat"}
            loadSession={loadSession}
            sendToSession={sendToSession}
            onApproval={onCardApproval}
            draft={drafts[selectedCard.sessionId ?? ""] ?? ""}
            onDraftChange={onDraftChange}
          />
        ) : (
          <p className="queue-tab-empty">
            {task.steps.length === 0
              ? "This task has no cards yet."
              : "Select a card in Tasks to view its chat."}
          </p>
        )}
      </div>

      <div
        className="queue-tab-panel"
        id="queue-panel-detail"
        role="tabpanel"
        aria-labelledby="queue-tab-detail"
        hidden={tab !== "detail"}
      >
        <div className="queue-detail-pane">
          <div className="queue-detail-sections">
            <section className="queue-section">
              <h3>Objective</h3>
              <p>{task.objective || "No objective recorded."}</p>
            </section>
            <section className="queue-section">
              <h3>Changes</h3>
              <p>{task.changes || "No implementation notes."}</p>
            </section>
          </div>
          {selectedCard ? (
            <TaskCardDetail
              key={`${task.id}:${selectedCard.number}:detail`}
              task={task}
              step={selectedCard}
            />
          ) : (
            <p className="queue-tab-empty">
              {task.steps.length === 0
                ? "This task has no cards yet."
                : "Select a card in Tasks to view its details."}
            </p>
          )}
        </div>
      </div>
    </div>
  );
}

function statusNote(
  task: TaskView,
): { text: string; tone: "warning" | "error" } | null {
  switch (task.status) {
    case "ready":
      return task.error
        ? { text: `Could not start: ${task.error}`, tone: "error" }
        : null;
    case "running":
      return null;
    case "paused":
      return task.error
        ? {
            text: `Paused: ${task.error} Completed steps are kept; you can continue.`,
            tone: "error",
          }
        : null;
    case "done":
      return task.error
        ? { text: `All steps completed. ${task.error}`, tone: "warning" }
        : null;
  }
}
