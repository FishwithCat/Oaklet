import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../../shared/error-text";
import type { TaskPriority, TaskView } from "./queue-model";

type TaskAction = "execute" | "stop";

interface TaskExecution {
  task: TaskView;
  sessionId: string;
}

const TASK_WORKTREE_DIRTY = "TASK_WORKTREE_DIRTY";

/**
 * Queue data for one project workspace.
 *
 * The database is authoritative: `queue://changed` and window focus trigger a
 * full reload, and the selected task survives a refresh unless it was removed.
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
  const requestRef = useRef(0);

  const load = useCallback(
    async (preferredId?: string | null) => {
      if (!workspace) return;
      const request = ++requestRef.current;
      setLoading(true);
      try {
        const list = await invoke<TaskView[]>("task_list");
        if (request !== requestRef.current) return;
        setTasks(list);
        setSelectedId((current) => {
          const wanted = preferredId === undefined ? current : preferredId;
          if (wanted && list.some((task) => task.id === wanted)) return wanted;
          return list[0]?.id ?? null;
        });
        setError("");
      } catch (error) {
        if (request === requestRef.current) setError(errorText(error));
      } finally {
        if (request === requestRef.current) setLoading(false);
      }
    },
    [workspace],
  );

  useEffect(() => {
    requestRef.current += 1;
    setTasks([]);
    setSelectedId(null);
    setError("");
    setLoading(true);
    void load();
  }, [load]);

  useEffect(() => {
    if (active) void load();
  }, [active, load]);

  useEffect(() => {
    let disposed = false;
    let release: (() => void) | null = null;
    listen<{ taskId: string }>("queue://changed", () => {
      void load();
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else release = unlisten;
      })
      .catch((error) => {
        if (!disposed) {
          console.error(`Could not watch queue changes: ${errorText(error)}`);
        }
      });
    const onFocus = () => {
      void load();
    };
    window.addEventListener("focus", onFocus);
    return () => {
      disposed = true;
      release?.();
      window.removeEventListener("focus", onFocus);
    };
  }, [load]);

  async function setPriority(taskId: string, priority: TaskPriority): Promise<boolean> {
    try {
      const updated = await invoke<TaskView>("task_set_priority", {
        taskId,
        priority,
      });
      setTasks((current) =>
        current.map((task) => (task.id === taskId ? updated : task)),
      );
      setError("");
      return true;
    } catch (error) {
      setError(errorText(error));
      return false;
    }
  }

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

  return {
    tasks,
    selectedId,
    loading,
    error,
    busy,
    selectTask: setSelectedId,
    refresh: () => {
      void load();
    },
    setPriority,
    removeTask,
    executeTask,
    stopTask,
  };
}
