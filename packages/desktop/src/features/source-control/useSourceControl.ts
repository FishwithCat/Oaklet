import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";
import { chooseReviewPath, sortReviewFiles, type ChangeInfo, type CommitInfo, type ReviewFile } from "./git-model";

type RequestArgs = Record<string, unknown>;

export type ReviewTarget = {
  workspace: string;
  path: string;
  hash: string | null;
  oldPath: string | null;
  status: string;
};

function useRequest<T>(command: string, args: RequestArgs | null, revision: number, enabled: boolean) {
  const [result, setResult] = useState<{
    args: RequestArgs; revision: number; value: T | null; error: string;
  } | null>(null);
  const current = result?.args === args ? result : null;
  const ready = current?.revision === revision;
  const loaded = ready && !current.error;

  useEffect(() => {
    if (!args || !enabled || loaded) return;
    let cancelled = false;
    invoke<T>(command, args)
      .then((value) => {
        if (!cancelled) setResult({ args, revision, value, error: "" });
      })
      .catch((error) => {
        if (!cancelled) setResult({ args, revision, value: null, error: errorText(error) });
      });
    return () => { cancelled = true; };
  }, [command, args, revision, enabled, loaded]);

  return { value: current?.value ?? null, error: ready ? current.error : "", ready };
}

function useSelection(files: ReviewFile[] | null) {
  const [selected, select] = useState<string | null>(null);
  const path = files ? chooseReviewPath(files, selected) : null;
  const file = files?.find((entry) => entry.path === path) ?? null;

  useLayoutEffect(() => {
    if (files && path !== selected) select(path);
  }, [files, path, selected]);

  return { file, select };
}

function useReviewPatch(
  workspace: string,
  file: ReviewFile | null,
  hash: string | null,
  revision: number,
  enabled: boolean,
) {
  const path = file?.path;
  const oldPath = file?.oldPath ?? null;
  const status = file?.status;
  const target = useMemo<ReviewTarget | null>(
    () => path && status ? { path, hash, oldPath, status, workspace } : null,
    [path, hash, oldPath, status, workspace],
  );
  const args = useMemo(() => target ? { target, workspace } : null, [target, workspace]);
  const patch = useRequest<string>("git_review_diff", args, revision, enabled);
  return { target, patch: patch.ready ? patch.value : null, diffError: patch.error };
}

export function useSourceControl({
  active,
  workspace,
  changes,
  changesReady,
  refreshToken,
}: {
  active: boolean;
  workspace: string;
  changes: ChangeInfo[] | null;
  changesReady: boolean;
  refreshToken: number;
}) {
  const [tab, setTab] = useState<"changes" | "commits">("changes");
  const [selectedCommit, setSelectedCommit] = useState<string | null>(null);
  const [commitRevision, setCommitRevision] = useState(0);
  const commitsActive = active && tab === "commits";
  const changesActive = active && tab === "changes";
  const logArgs = useMemo(() => ({ workspace }), [workspace]);
  const log = useRequest<CommitInfo[]>("git_log", logArgs, refreshToken, commitsActive);
  const commits = log.value ?? [];
  const commit = commits.find((entry) => entry.hash === selectedCommit) ?? commits[0] ?? null;
  const commitHash = commit?.hash;
  useLayoutEffect(() => {
    if (commitHash && commitHash !== selectedCommit) setSelectedCommit(commitHash);
  }, [commitHash, selectedCommit]);
  const commitArgs = useMemo(() => commitHash ? { hash: commitHash, workspace } : null, [commitHash, workspace]);
  const commitFiles = useRequest<ReviewFile[]>("git_commit_files", commitArgs, commitRevision, commitsActive);
  const committed = useMemo(
    () => commitFiles.value && sortReviewFiles(commitFiles.value),
    [commitFiles.value],
  );
  const uncommitted = useMemo(() => changes && sortReviewFiles(changes), [changes]);
  const change = useSelection(uncommitted);
  const history = useSelection(committed);
  const selection = tab === "changes" ? change : history;
  const files = tab === "changes" ? uncommitted : committed;
  const workingPatch = useReviewPatch(workspace, change.file, null, refreshToken, changesActive && changesReady);
  const commitPatch = useReviewPatch(workspace, history.file, commitHash ?? null, commitRevision, commitsActive);
  const review = tab === "changes" ? workingPatch : commitPatch;

  return {
    tab, setTab, commits, commit, setSelectedCommit, files, selection,
    ...review,
    diffRevision: tab === "changes" ? refreshToken : commitRevision,
    refreshCommit: () => setCommitRevision((value) => value + 1),
    error: tab === "commits" ? log.error : "",
    loading: tab === "commits" && !log.ready,
    loadingFiles: tab === "commits" && !commitFiles.ready,
    filesError: commitFiles.error,
  };
}
