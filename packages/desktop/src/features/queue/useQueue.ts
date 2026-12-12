import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../../shared/error-text";
import type { TaskView } from "./queue-model";

type TaskAction = "execute" | "stop";

interface TaskExecution {
  task: TaskView;
  sessionId: string | null;
}

const TASK_WORKTREE_DIRTY = "TASK_WORKTREE_DIRTY";

/**
 * Queue data for one project workspace.
 *
 * Only the visible board reads the database. Changes to one known task can
 * refresh that row alone. Focus and membership changes refresh the list.
 */
export function useQueue({
  workspace,
  active,
}: {
  workspace: string;
  active: boolean;
}) {
  const [tasks, setTasks] = useState<TaskView[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState<{ id: string; action: TaskAction } | null>(null);
  const refresh = useRef<() => void>(() => {});

  useEffect(() => {
    setTasks([]);
    setSelectedId(null);
    setError("");
    setLoading(true);
  }, [workspace]);

  useEffect(() => {
    if (!active || !workspace) return;
    let disposed = false;
    let release: (() => void) | undefined;
    let known = new Set<string>();
    let running = false;
    let pending: string | null | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function load() {
      timer = undefined;
      if (disposed || running || pending === undefined) return;
      running = true;
      setLoading(true);
      try {
        while (!disposed && pending !== undefined) {
          const id: string | null = pending;
          pending = undefined;
          const list = await invoke<TaskView[]>("task_list", { taskId: id });
          if (disposed) return;
          if (id && list.length === 0) {
            pending = null;
            continue;
          }
          if (id) {
            setTasks((current) => current.map((task) => task.id === id ? list[0]! : task));
          } else {
            known = new Set(list.map((task) => task.id));
            setTasks(list);
            setSelectedId((current) => current && list.some((task) => task.id === current)
              ? current : list[0]?.id ?? null);
          }
          setError("");
        }
      } catch (error) {
        if (!disposed) setError(errorText(error));
      } finally {
        running = false;
        if (!disposed) {
          setLoading(false);
          if (pending !== undefined) schedule();
        }
      }
    }

    function schedule(id?: string) {
      if (disposed) return;
      const next = id && known.has(id) ? id : null;
      pending = pending === undefined || pending === next ? next : null;
      if (!running && timer === undefined) timer = setTimeout(load, 32);
    }

    const reload = () => schedule();
    refresh.current = () => {
      clearTimeout(timer);
      pending = null;
      void load();
    };
    listen<{ taskId: string }>("queue://changed", ({ payload }) => schedule(payload.taskId))
      .then((unlisten) => {
        if (disposed) unlisten();
        else release = unlisten;
      })
      .catch((error) => {
        if (!disposed) console.error(errorText(error));
      });
    window.addEventListener("focus", reload);
    pending = null;
    void load();
    return () => {
      disposed = true;
      clearTimeout(timer);
      release?.();
      refresh.current = () => {};
      window.removeEventListener("focus", reload);
    };
  }, [active, workspace]);

  async function removeTask(
    taskId: string,
    nextId?: string | null,
    force = false,
  ): Promise<"removed" | "dirty" | "error"> {
    const index = tasks.findIndex((task) => task.id === taskId);
    const next = nextId === undefined ? (tasks[index + 1] ?? tasks[index - 1])?.id : nextId;
    try {
      await invoke("task_remove", { taskId, force });
      setTasks((current) => current.filter((task) => task.id !== taskId));
      setSelectedId((current) =>
        current === taskId ? (next ?? null) : current,
      );
      setError("");
      return "removed";
    } catch (error) {
      const message = errorText(error);
      if (message.startsWith(TASK_WORKTREE_DIRTY)) return "dirty";
      setError(message);
      return "error";
    }
  }

  /** Claim and start a task, returning the card session attached to the run. */
  async function executeTask(taskId: string): Promise<string | null> {
    setBusy({ id: taskId, action: "execute" });
    try {
      const result = await invoke<TaskExecution>("task_execute", { taskId });
      setTasks((current) =>
        current.map((task) => (task.id === result.task.id ? result.task : task)),
      );
      setError("");
      return result.sessionId;
    } catch (error) {
      setError(errorText(error));
      return null;
    } finally {
      setBusy(null);
    }
  }

  async function stopTask(taskId: string): Promise<boolean> {
    setBusy({ id: taskId, action: "stop" });
    try {
      const updated = await invoke<TaskView>("task_stop", { taskId });
      setTasks((current) =>
        current.map((task) => (task.id === updated.id ? updated : task)),
      );
      setError("");
      return true;
    } catch (error) {
      setError(errorText(error));
      return false;
    } finally {
      setBusy(null);
    }
  }

  /**
   * Show a merge the dialog just made before the next Git-backed list refresh.
   * The task list replaces this with the branches Git actually reports.
   */
  function markMerged(taskId: string, target: string) {
    setTasks((current) =>
      current.map((task) =>
        task.id === taskId && !task.mergedInto.includes(target)
          ? { ...task, mergedInto: [...task.mergedInto, target] }
          : task,
      ),
    );
  }

  return {
    tasks,
    selectedId,
    loading,
    error,
    busy,
    selectTask: setSelectedId,
    refresh: () => refresh.current(),
    removeTask,
    executeTask,
    stopTask,
    markMerged,
  };
}
