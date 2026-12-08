/** Durable queue types and the pure view rules shared by the Queue page. */

export type TaskStatus = "ready" | "running" | "paused" | "done";
export type TaskStepStatus = "pending" | "running" | "done" | "failed";
export type TaskPriority = "low" | "normal" | "high" | "urgent";
export type TaskFilter = "all" | TaskStatus;
export type TaskSort = "priority" | "newest";
export type StepColumn = "pending" | "running" | "blocked" | "done";
export type TaskAction = "execute" | "continue" | "stop" | "open" | "remove";

export type TaskStepView = {
  number: number;
  title: string;
  outcome: string;
  files: string[];
  components: string[];
  dependsOn: number[];
  verification: string;
  status: TaskStepStatus;
  note: string | null;
  commitSha: string | null;
};

export type TaskView = {
  id: string;
  title: string;
  status: TaskStatus;
  priority: TaskPriority;
  objective: string;
  changes: string;
  steps: TaskStepView[];
  risks: string[];
  questions: string[];
  sourceSessionId: string | null;
  sourceSessionTitle: string;
  sessionId: string | null;
  branch: string | null;
  worktreePath: string | null;
  error: string | null;
  createdAt: number;
  updatedAt: number;
};

export const TASK_FILTERS: readonly TaskFilter[] = [
  "all",
  "ready",
  "running",
  "paused",
  "done",
];

export const STEP_COLUMNS: readonly {
  id: StepColumn;
  title: string;
  empty: string;
}[] = [
  { id: "pending", title: "Pending", empty: "No pending steps" },
  { id: "running", title: "In Progress", empty: "No running step" },
  { id: "blocked", title: "Blocked", empty: "No blocked steps" },
  { id: "done", title: "Done", empty: "Nothing done yet" },
];

const PRIORITY_RANK: Record<TaskPriority, number> = {
  urgent: 0,
  high: 1,
  normal: 2,
  low: 3,
};

export function stepColumn(step: TaskStepView): StepColumn {
  switch (step.status) {
    case "running":
      return "running";
    case "done":
      return "done";
    case "failed":
      return "blocked";
    default:
      return "pending";
  }
}

/**
 * Steps a pending card is waiting for.
 *
 * The backend runs steps strictly in order, so every earlier unfinished step
 * blocks this one even when `dependsOn` does not name it.
 */
export function blockedBy(step: TaskStepView, task: TaskView): number[] {
  const earlier = task.steps
    .filter((other) => other.number < step.number && other.status !== "done")
    .map((other) => other.number);
  const dependencies = step.dependsOn.filter(
    (number) => task.steps.find((other) => other.number === number)?.status !== "done",
  );
  return [...new Set([...earlier, ...dependencies])].sort((left, right) => left - right);
}

export function boardColumns(task: TaskView) {
  return STEP_COLUMNS.map((column) => ({
    ...column,
    steps: task.steps
      .filter((step) => stepColumn(step) === column.id)
      .sort((left, right) => left.number - right.number),
  }));
}

export function taskProgress(task: TaskView): { done: number; total: number } {
  return {
    done: task.steps.filter((step) => step.status === "done").length,
    total: task.steps.length,
  };
}

export function taskActions(task: TaskView): TaskAction[] {
  switch (task.status) {
    case "ready":
      return ["execute", "remove"];
    case "running":
      return ["stop", "open"];
    case "paused":
      return ["continue", "open"];
    case "done":
      return ["open"];
  }
}

export function sortTasks(tasks: TaskView[], sort: TaskSort): TaskView[] {
  return [...tasks].sort((left, right) => {
    if (sort === "priority") {
      const running = Number(right.status === "running") - Number(left.status === "running");
      if (running !== 0) return running;
      const priority = PRIORITY_RANK[left.priority] - PRIORITY_RANK[right.priority];
      if (priority !== 0) return priority;
    }
    return right.updatedAt - left.updatedAt || left.id.localeCompare(right.id);
  });
}

export function filterTasks(tasks: TaskView[], filter: TaskFilter): TaskView[] {
  return filter === "all" ? tasks : tasks.filter((task) => task.status === filter);
}

export function taskCounts(tasks: TaskView[]): Record<TaskFilter, number> {
  const counts: Record<TaskFilter, number> = {
    all: tasks.length,
    ready: 0,
    running: 0,
    paused: 0,
    done: 0,
  };
  for (const task of tasks) counts[task.status] += 1;
  return counts;
}

export function priorityLabel(priority: TaskPriority): string {
  switch (priority) {
    case "low":
      return "Low";
    case "high":
      return "High";
    case "urgent":
      return "Urgent";
    default:
      return "Normal";
  }
}

export function taskStatusLabel(status: TaskStatus): string {
  switch (status) {
    case "ready":
      return "Ready";
    case "running":
      return "Running";
    case "paused":
      return "Paused";
    case "done":
      return "Done";
  }
}

export function stepColumnTitle(column: StepColumn): string {
  return STEP_COLUMNS.find((entry) => entry.id === column)?.title ?? "Pending";
}

/** The card label uses the action state, not the raw `failed` status. */
export function stepStatusLabel(step: TaskStepView): string {
  switch (stepColumn(step)) {
    case "running":
      return "Running";
    case "blocked":
      return "Blocked";
    case "done":
      return "Done";
    default:
      return "Pending";
  }
}

export function relativeTime(timestamp: number, now = Date.now()): string {
  const elapsed = Math.max(0, now - timestamp);
  const minutes = Math.floor(elapsed / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}d ago`;
  return new Date(timestamp).toISOString().slice(0, 10);
}

export function shortSha(sha: string): string {
  return sha.slice(0, 7);
}

export function stepFileLabel(count: number): string {
  return `${count} file${count === 1 ? "" : "s"}`;
}
