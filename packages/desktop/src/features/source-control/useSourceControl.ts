import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";
import {
  chooseReviewPath,
  sortReviewFiles,
  type ChangeInfo,
  type CommitInfo,
  type ReviewFile,
} from "./git-model";

type RequestArgs = Record<string, unknown>;

export type ReviewTab = "changes" | "commits";

export type ReviewTarget = {
  workspace: string;
  path: string;
  hash: string | null;
  oldPath: string | null;
  status: string;
};

function useRequest<T>(
  command: string,
  args: RequestArgs | null,
  revision: number,
  enabled: boolean,
) {
  const [result, setResult] = useState<{
    args: RequestArgs;
    revision: number;
    valueRevision: number;
    value: T | null;
    error: string;
  } | null>(null);
  const current = result?.args === args ? result : null;
  const ready = current?.revision === revision;
  const loaded = ready && !current.error;

  useEffect(() => {
    if (!args || !enabled || loaded) return;
    let cancelled = false;
    invoke<T>(command, args)
      .then((value) => {
        if (!cancelled)
          setResult((previous) => ({
            args,
            revision,
            value,
            error: "",
            // A refresh with identical content keeps the current diff position.
            valueRevision:
              previous?.args === args && Object.is(previous.value, value)
                ? previous.valueRevision
                : revision,
          }));
      })
      .catch((error) => {
        if (!cancelled)
          setResult({
            args,
            revision,
            valueRevision: revision,
            value: null,
            error: errorText(error),
          });
      });
    return () => {
      cancelled = true;
    };
  }, [command, args, revision, enabled, loaded]);

  return {
    value: current?.value ?? null,
    valueRevision: current?.valueRevision,
    error: ready ? current.error : "",
    ready,
  };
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
    () => (path && status ? { path, hash, oldPath, status, workspace } : null),
    [path, hash, oldPath, status, workspace],
  );
  const args = useMemo(() => (target ? { target, workspace } : null), [target, workspace]);
  const patch = useRequest<string>("git_review_diff", args, revision, enabled);
  return { target, patch: patch.value, diffError: patch.error, diffRevision: patch.valueRevision };
}

export function useSourceControl({
  active,
  tab,
  workspace,
  changes,
  changesReady,
  refreshToken,
  commitRevision,
}: {
  active: boolean;
  tab: ReviewTab;
  workspace: string;
  changes: ChangeInfo[] | null;
  changesReady: boolean;
  refreshToken: number;
  commitRevision: number;
}) {
  const [selectedCommit, setSelectedCommit] = useState<string | null>(null);
  const isHistory = tab === "commits";
  const commitsActive = active && isHistory;
  const logArgs = useMemo(() => ({ workspace }), [workspace]);
  const log = useRequest<CommitInfo[]>("git_log", logArgs, refreshToken, commitsActive);
  const commits = log.value ?? [];
  const commit = commits.find((entry) => entry.hash === selectedCommit) ?? commits[0] ?? null;
  const commitHash = commit?.hash;
  useLayoutEffect(() => {
    if (commitHash && commitHash !== selectedCommit) setSelectedCommit(commitHash);
  }, [commitHash, selectedCommit]);
  const commitArgs = useMemo(
    () => (commitHash ? { hash: commitHash, workspace } : null),
    [commitHash, workspace],
  );
  const commitFiles = useRequest<ReviewFile[]>(
    "git_commit_files",
    commitArgs,
    commitRevision,
    commitsActive,
  );
  const entries = isHistory ? commitFiles.value : changes;
  const files = useMemo(() => entries && sortReviewFiles(entries), [entries]);
  const selection = useSelection(files);
  const review = useReviewPatch(
    workspace,
    selection.file,
    commitHash ?? null,
    isHistory ? commitRevision : refreshToken,
    active && (isHistory || changesReady),
  );

  return {
    commits,
    commit,
    setSelectedCommit,
    files,
    selection,
    ...review,
    error: log.error,
    loading: isHistory && !log.ready,
    loadingFiles: isHistory && !commitFiles.ready,
    filesError: commitFiles.error,
  };
}
