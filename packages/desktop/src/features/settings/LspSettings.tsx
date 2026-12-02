import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";

type ServerStatus = {
  language: string;
  program: string;
  availability: "available" | "notFound" | "projectRelative" | "disabled";
};

const LABELS: Record<ServerStatus["availability"], string> = {
  available: "Available",
  notFound: "Not found",
  projectRelative: "Depends on project",
  disabled: "Disabled",
};

export function LspSettings() {
  const [result, setResult] = useState<ServerStatus[] | { error: string } | null>(null);
  const [scan, setScan] = useState(0);

  useEffect(() => {
    let active = true;
    invoke<ServerStatus[]>("lsp_server_statuses")
      .then((servers) => {
        if (active) setResult(servers);
      })
      .catch((err) => {
        if (active) setResult({ error: errorText(err) });
      });
    return () => {
      active = false;
    };
  }, [scan]);

  return (
    <>
      <div className="lsp-toolbar">
        <p className="field-hint">
          Availability is based on executable detection. Some servers also
          require a project toolchain.
        </p>
        <button
          type="button"
          disabled={result === null}
          onClick={() => {
            setResult(null);
            setScan((previous) => previous + 1);
          }}
        >
          Refresh
        </button>
      </div>
      {result === null ? (
        <p className="field-hint" role="status">Detecting language servers...</p>
      ) : "error" in result ? (
        <p className="error-text" role="alert">{result.error}</p>
      ) : (
        <>
          {result.every((server) => server.availability === "disabled") && (
            <p className="field-hint">Language servers are disabled by <code>OAKLET_LSP</code>.</p>
          )}
          <ul className="lsp-servers" role="list">
            {result.map(({ language, program, availability }) => (
              <li key={language} className="lsp-server">
                <div>
                  <strong>{language}</strong>
                  <code>{program}</code>
                </div>
                <span className={availability === "available" ? "lsp-available" : ""}>
                  {LABELS[availability]}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
    </>
  );
}
