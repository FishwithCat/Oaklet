import { useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { DownSmallRegular, GitMergeRegular } from "@mingcute/react/core-regular";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";

type MergeTargets = { branches: string[]; defaultBranch: string | null };

export function TaskMergeDialog({
  taskId,
  source,
  onClose,
  onMerge,
  onMergeByAgent,
}: {
  taskId: string;
  source: string;
  onClose: () => void;
  onMerge: (target: string) => Promise<void>;
  onMergeByAgent: (prompt: string) => Promise<void>;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const titleId = useId();
  const targetId = useId();
  const [targets, setTargets] = useState<MergeTargets>();
  const [target, setTarget] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [failure, setFailure] = useState("");
  const actionLabel = failure
    ? pending
      ? "Opening Chat…"
      : "Merge by Agent"
    : pending
      ? "Merging…"
      : "Merge";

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
    return () => {
      disposed = true;
    };
  }, [taskId]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!target || pending) return;
    setError("");
    setPending(true);
    if (failure) return mergeByAgent();
    try {
      await onMerge(target);
    } catch (error) {
      setFailure(errorText(error) || "Git merge failed.");
      setPending(false);
    }
  }

  async function mergeByAgent() {
    try {
      await onMergeByAgent(
        [
          `Complete the local merge of refs/heads/${source} into refs/heads/${target}.`,
          "Inspect Git status, the branch checkouts, and any in-progress Git operation first. Resolve merge conflicts where the intended result is clear, and ask me where it is ambiguous.",
          "Preserve all existing local changes, including untracked files. Ask before committing existing changes or replacing either version of a local file. Keep the source branch and worktree, and leave remotes untouched.",
          "Verify that the target contains the source branch and report the final Git status and where any local changes are saved.",
          "Oaklet reported this error during the merge attempt:",
          failure
            .split("\n")
            .map((line) => `> ${line}`)
            .join("\n"),
        ].join("\n\n"),
      );
      onClose();
    } catch (error) {
      setError(errorText(error) || "Could not open a chat for the merge.");
      setPending(false);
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
        if (!pending) onClose();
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
                setFailure("");
              }}
              disabled={pending || !targets?.branches.length}
              required
            >
              <option value="" disabled>
                {targets ? "Select a branch" : error ? "Branches unavailable" : "Loading branches…"}
              </option>
              {targets?.branches.map((branch) => (
                <option key={branch} value={branch}>
                  {branch}
                </option>
              ))}
            </select>
            <DownSmallRegular size={15} aria-hidden="true" />
          </div>
        </div>
        {targets?.branches.length === 0 && (
          <p className="queue-note" role="status">
            No local target branches are available.
          </p>
        )}
        {(error || failure) && (
          <p className="queue-note error" role="alert">
            {error || failure}
          </p>
        )}
        <div className="modal-actions">
          <button type="button" className="ghost" disabled={pending} onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={!target || pending}>
            {actionLabel}
          </button>
        </div>
      </form>
    </dialog>
  );
}
