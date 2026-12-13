import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";

type PreviewLink = { id: string; url: string };

export function HtmlPreview({
  workspace,
  path,
  content,
}: {
  workspace: string;
  path: string;
  content: string;
}) {
  const [url, setUrl] = useState<string>();
  const [error, setError] = useState("");

  useEffect(() => {
    let closed = false;
    const preview = invoke<PreviewLink>("files_preview_start", { workspace, path, content });
    void preview.then(
      ({ url }) => {
        if (!closed) setUrl(url);
      },
      (err) => {
        if (!closed) setError(errorText(err));
      },
    );
    return () => {
      closed = true;
      void preview.then(({ id }) => invoke("files_preview_stop", { id })).catch(() => {});
    };
  }, [workspace, path, content]);

  if (error)
    return (
      <p className="files-error" role="alert">
        {error}
      </p>
    );
  if (!url)
    return (
      <div className="files-empty files-placeholder" role="status">
        Loading preview…
      </div>
    );
  return (
    <iframe
      className="files-html-preview"
      title={`Preview of ${path}`}
      src={url}
      sandbox="allow-scripts"
    />
  );
}
