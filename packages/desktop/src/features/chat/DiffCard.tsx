import { useMemo, useState } from "react";
import type { FileDiff } from "./process-model";
import { DiffLineView } from "../../shared/DiffLineView";
import { buildDiffRows } from "./tool-diff";

/** Bound the DOM even for whole-file deletions. */
const MAX_VISIBLE_ROWS = 60;

/** Inline diff card for one file-mutation tool call. */
export function DiffCard({ diffs }: { diffs: readonly FileDiff[] }) {
  const rows = useMemo(() => buildDiffRows(diffs), [diffs]);
  const [page, setPage] = useState(0);

  if (rows.length === 0) return null;
  const pages = Math.ceil(rows.length / MAX_VISIBLE_ROWS);
  const current = Math.min(page, pages - 1);
  const start = current * MAX_VISIBLE_ROWS;
  const visible = rows.slice(start, start + MAX_VISIBLE_ROWS);

  return (
    <div className="tool-diff">
      <div key={current} className="tool-diff-scroll">
        {visible.map((row, index) => {
          if (row.kind === "path") {
            return (
              <div className="tool-diff-path" key={index}>
                <span className="tool-diff-path-name">{row.path}</span>
                <span className="diff-stat">
                  <span className="add">+{row.added}</span>{" "}
                  <span className="del">-{row.removed}</span>
                </span>
              </div>
            );
          }
          if (row.kind === "gap") {
            return (
              <div className="tool-diff-gap" key={index} aria-hidden="true">
                ⋯
              </div>
            );
          }
          return <DiffLineView key={index} line={row} wrap />;
        })}
      </div>
      {pages > 1 && (
        <nav className="tool-diff-pages" aria-label="Diff pages">
          <button
            type="button"
            className="ghost"
            disabled={!current}
            onClick={() => setPage(current - 1)}
          >
            Previous
          </button>
          <span aria-live="polite">
            {current + 1} / {pages}
          </span>
          <button
            type="button"
            className="ghost"
            disabled={current + 1 === pages}
            onClick={() => setPage(current + 1)}
          >
            Next
          </button>
        </nav>
      )}
    </div>
  );
}
