import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { errorText } from "../../shared/error-text";
import type { TaskPriority, TaskView } from "./queue-model";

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

  async function removeTask(taskId: string, nextId?: string | null): Promise<boolean> {
    const index = tasks.findIndex((task) => task.id === taskId);
    const next = nextId === undefined ? (tasks[index + 1] ?? tasks[index - 1])?.id : nextId;
    try {
      await invoke("task_remove", { taskId });
      setTasks((current) => current.filter((task) => task.id !== taskId));
      setSelectedId((current) =>
        current === taskId ? (next ?? null) : current,
      );
      setError("");
      return true;
    } catch (error) {
      setError(errorText(error));
      return false;
    }
  }

  return {
    tasks,
    selectedId,
    loading,
    error,
    selectTask: setSelectedId,
    refresh: () => {
      void load();
    },
    setPriority,
    removeTask,
  };
}
