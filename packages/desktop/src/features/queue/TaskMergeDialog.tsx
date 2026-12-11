import { useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { DownSmallRegular, GitMergeRegular } from "@mingcute/react/core-regular";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";

type MergeTargets = { branches: string[]; defaultBranch: string | null };

export function TaskMergeDialog({ taskId, source, onClose, onMerge }: {
  taskId: string;
  source: string;
  onClose: () => void;
  onMerge: (target: string) => Promise<void>;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const titleId = useId();
  const targetId = useId();
  const [targets, setTargets] = useState<MergeTargets>();
  const [target, setTarget] = useState("");
  const [merging, setMerging] = useState(false);
  const [error, setError] = useState("");

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    dialog?.showModal();
    titleRef.current?.focus({ preventScroll: true });
    return () => dialog?.close();
  }, []);

  useEffect(() => {
    let disposed = false;
    invoke<MergeTargets>("task_merge_targets", { taskId })
      .then((result) => {
        if (disposed) return;
        setTargets(result);
        setTarget(result.defaultBranch ?? "");
      })
      .catch((error) => {
        if (!disposed) setError(errorText(error));
      });
    return () => { disposed = true; };
  }, [taskId]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!target || merging) return;
    setError("");
    setMerging(true);
    try {
      await onMerge(target);
    } catch (error) {
      setError(errorText(error));
      setMerging(false);
    }
  }

  return (
    <dialog
      ref={dialogRef}
      className="modal queue-merge-modal"
      aria-labelledby={titleId}
      onKeyDown={(event) => event.stopPropagation()}
      onCancel={(event) => {
        event.preventDefault();
        if (!merging) onClose();
      }}
    >
      <form onSubmit={submit}>
        <h2 id={titleId} ref={titleRef} tabIndex={-1}>
          <GitMergeRegular size={19} aria-hidden="true" />
          Merge task
        </h2>
        <div className="queue-merge-fields">
          <span>Source</span>
          <code>{source}</code>
          <label htmlFor={targetId}>Target branch</label>
          <div className="queue-merge-select">
            <select
              id={targetId}
              value={target}
              onChange={(event) => {
                setTarget(event.target.value);
                setError("");
              }}
              disabled={merging || !targets?.branches.length}
              required
            >
              <option value="" disabled>
                {targets ? "Select a branch" : error ? "Branches unavailable" : "Loading branches…"}
              </option>
              {targets?.branches.map((branch) => <option key={branch} value={branch}>{branch}</option>)}
            </select>
            <DownSmallRegular size={15} aria-hidden="true" />
          </div>
        </div>
        {targets?.branches.length === 0 && <p className="queue-note" role="status">No local target branches are available.</p>}
        {error && <p className="queue-note error" role="alert">{error}</p>}
        <div className="modal-actions">
          <button type="button" className="ghost" disabled={merging} onClick={onClose}>Cancel</button>
          <button type="submit" className="primary" disabled={!target || merging}>
            {merging ? "Merging…" : "Merge"}
          </button>
        </div>
      </form>
    </dialog>
  );
}
