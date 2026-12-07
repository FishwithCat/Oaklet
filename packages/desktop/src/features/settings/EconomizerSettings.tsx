import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorText } from "../../shared/error-text";
import type { AppConfig } from "./config";

type EconomizerStats = {
  sessions: number;
  prompts: number;
  toolSchemaShare: number;
  successfulP90Steps: number | null;
  repeatedFailureSessions: number;
};

type PrunedTool = {
  tool: string;
  state: "pruned" | "restored";
  changedAt: number;
};

type RepoFact = {
  id: string;
  intent: string;
  workingForm: string;
  failingForm: string;
  errorClass: string;
  status: "candidate" | "active" | "retired";
  evidence: number;
  contradictions: number;
  forgotten: boolean;
};

type EconomizerStatus = {
  stats: EconomizerStats;
  unusedTools: string[];
  candidates: string[];
  pruned: PrunedTool[];
  facts: RepoFact[];
  cacheHitRate: number | null;
  prefixChanges: number;
};

type AgentFields = Pick<AppConfig, "economizer" | "programmaticToolCalling">;

// Status messages live next to the section whose action produced them, so a
// click is confirmed where the user is looking.
type Notice = { text: string; at: "tools" | "facts" | "snapshots" };

function formatPercent(value: number | null): string {
  if (value === null) return "No data";
  return `${value.toFixed(1)}%`;
}

function formatSteps(value: number | null, sessions: number): string {
  if (sessions === 0) return "0";
  return value === null ? "Not enough data" : `${value}`;
}

export function EconomizerSettings({
  draft,
  onChange,
}: {
  draft: AgentFields;
  onChange: (changes: Partial<AgentFields>) => void;
}) {
  const [status, setStatus] = useState<EconomizerStatus | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState<Notice | null>(null);
  const [busy, setBusy] = useState("");
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const load = useCallback(() => {
    invoke<EconomizerStatus>("economizer_status")
      .then((next) => {
        if (!mounted.current) return;
        setStatus(next);
        setError("");
      })
      .catch((failure) => {
        if (mounted.current) setError(errorText(failure));
      });
  }, []);

  useEffect(load, [load]);

  function updateEconomizer(changes: Partial<AppConfig["economizer"]>) {
    onChange({
      economizer: { ...draft.economizer, ...changes },
    });
  }

  async function applyTools(tools: string[]) {
    if (tools.length === 0) return;
    setBusy("apply");
    setError("");
    setNotice(null);
    try {
      await invoke("economizer_apply_tools", { tools });
      if (!mounted.current) return;
      setNotice({
        at: "tools",
        text: "Saved. New chats will leave these tools out; open chats keep their current tool set until Refresh.",
      });
      load();
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      if (mounted.current) setBusy("");
    }
  }

  async function restoreTools(tools: string[]) {
    if (tools.length === 0) return;
    setBusy("restore");
    setError("");
    setNotice(null);
    try {
      await invoke("economizer_restore_tools", { tools });
      if (!mounted.current) return;
      setNotice({
        at: "tools",
        text: "Restored. New chats see these tools again; open chats update after Refresh.",
      });
      load();
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      if (mounted.current) setBusy("");
    }
  }

  async function forgetFact(factId: string) {
    setBusy(`forget-${factId}`);
    setError("");
    setNotice(null);
    try {
      await invoke("economizer_forget_fact", { factId });
      if (!mounted.current) return;
      setNotice({
        at: "facts",
        text: "Forgotten. It will not be injected or learned again; open chats keep their current snapshot until Refresh.",
      });
      load();
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      if (mounted.current) setBusy("");
    }
  }

  async function refreshPrefix() {
    setBusy("refresh");
    setError("");
    setNotice(null);
    try {
      const cleared = await invoke<number>("economizer_refresh_prefix");
      if (!mounted.current) return;
      setNotice({
        at: "snapshots",
        text:
          cleared === 0
            ? "No chat had a frozen snapshot yet."
            : `Refreshed ${cleared} chat snapshot${cleared === 1 ? "" : "s"}. Each chat's next run is a cold cache request.`,
      });
      load();
    } catch (failure) {
      if (mounted.current) setError(errorText(failure));
    } finally {
      if (mounted.current) setBusy("");
    }
  }

  const activeFacts =
    status?.facts.filter(
      (fact) => fact.status === "active" && !fact.forgotten,
    ) ?? [];
  const pruned = status?.pruned.filter((tool) => tool.state === "pruned") ?? [];
  const restored = status?.pruned.filter((tool) => tool.state === "restored") ?? [];

  return (
    <div className="economizer-settings">
      <div className="agent-switch-list">
        <label className="settings-check">
          <input
            type="checkbox"
            checked={draft.programmaticToolCalling}
            onChange={(event) =>
              onChange({ programmaticToolCalling: event.target.checked })
            }
          />
          <span>
            <strong>Programmatic tool calling (experimental)</strong>
            <span className="field-hint">
              Lets the agent combine file searches and reads in one JavaScript
              call and return selected results.
            </span>
          </span>
        </label>
        <label className="settings-check">
          <input
            type="checkbox"
            checked={draft.economizer.loopGuard}
            onChange={(event) =>
              updateEconomizer({ loopGuard: event.target.checked })
            }
          />
          <span>
            <strong>Loop guard</strong>
            <span className="field-hint">
              Adds one redirect when a run repeats the same failure or cycles
              through dense errors, and a notice when it is far past this
              workspace's usual step count. It never stops the run.
            </span>
          </span>
        </label>
        <label className="settings-check">
          <input
            type="checkbox"
            checked={draft.economizer.microSkills}
            onChange={(event) =>
              updateEconomizer({ microSkills: event.target.checked })
            }
          />
          <span>
            <strong>Command-form facts</strong>
            <span className="field-hint">
              Learn from earlier sessions when one command form failed for an
              environment reason and another form worked. Facts are shown
              below and injected as clearly-marked, possibly stale hints.
            </span>
          </span>
        </label>
      </div>

      <h3 className="data-heading">Tool pruning</h3>
      <div role="radiogroup" aria-label="Tool pruning">
        <label className="settings-check">
          <input
            type="radio"
            name="tool-prune"
            value="off"
            checked={draft.economizer.toolPrune === "off"}
            onChange={() => updateEconomizer({ toolPrune: "off" })}
          />
          <span>
            <strong>Off</strong>
            <span className="field-hint">
              Never hide tools and never propose candidates.
            </span>
          </span>
        </label>
        <label className="settings-check">
          <input
            type="radio"
            name="tool-prune"
            value="propose"
            checked={draft.economizer.toolPrune === "propose"}
            onChange={() => updateEconomizer({ toolPrune: "propose" })}
          />
          <span>
            <strong>Propose only</strong>
            <span className="field-hint">
              Suggest MCP and optional built-in tools that earlier sessions
              never used. Nothing is hidden until you press Apply.
            </span>
          </span>
        </label>
      </div>

      <h3 className="data-heading">This workspace</h3>
      {!status ? (
        error ? (
          <p className="error-text" role="alert">
            {error}
          </p>
        ) : (
          <p className="field-hint">Reading workspace statistics...</p>
        )
      ) : (
        <>
          <div className="data-summary">
            <div className="data-stat">
              <span className="data-stat-value">{status.stats.sessions}</span>
              <span className="data-stat-label">Saved sessions</span>
            </div>
            <div className="data-stat">
              <span className="data-stat-value">{status.stats.prompts}</span>
              <span className="data-stat-label">Prompts</span>
            </div>
            <div className="data-stat">
              <span className="data-stat-value">
                {formatPercent(status.stats.toolSchemaShare)}
              </span>
              <span className="data-stat-label">Tool schemas share</span>
            </div>
            <div className="data-stat">
              <span className="data-stat-value">
                {formatSteps(
                  status.stats.successfulP90Steps,
                  status.stats.sessions,
                )}
              </span>
              <span className="data-stat-label">Successful p90 steps</span>
            </div>
            <div className="data-stat">
              <span className="data-stat-value">
                {status.stats.repeatedFailureSessions}
              </span>
              <span className="data-stat-label">
                Failure loops without edits
              </span>
            </div>
            <div className="data-stat">
              <span className="data-stat-value">
                {formatPercent(status.cacheHitRate)}
              </span>
              <span className="data-stat-label">Last run cache hit</span>
            </div>
          </div>
          <p className="field-hint">
            {status.prefixChanges} prompt prefix change
            {status.prefixChanges === 1 ? "" : "s"} in the newest chat. Tools and
            facts stay frozen inside a chat.
          </p>

          {status.candidates.length > 0 && (
            <div className="agent-block">
              <div className="agent-block-head">
                <div>
                  <strong>Never used in this repository</strong>
                  <p className="field-hint">
                    These tools pass the evidence threshold. Applying hides
                    them in new chats; they stay callable after a Restore.
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => void applyTools(status.candidates)}
                  disabled={busy !== ""}
                >
                  {busy === "apply" ? "Applying..." : "Apply"}
                </button>
              </div>
              <ul className="agent-tool-list">
                {status.candidates.map((tool) => (
                  <li key={tool}>{tool}</li>
                ))}
              </ul>
            </div>
          )}

          {status.unusedTools.length > 0 ? (
            <div className="agent-block">
              <strong>Not loaded by recent sessions</strong>
              <p className="field-hint">
                Shown for context. Built-in core tools are never pruned.
              </p>
              <ul className="agent-tool-list">
                {status.unusedTools.map((tool) => (
                  <li key={tool}>{tool}</li>
                ))}
              </ul>
            </div>
          ) : (
            <p className="field-hint agent-note">
              Every tool in the current registry appears in recent history.
            </p>
          )}

          {pruned.length > 0 && (
            <div className="agent-block">
              <div className="agent-block-head">
                <div>
                  <strong>Pruned tools</strong>
                  <p className="field-hint">
                    Hidden from new chats' schemas and guidance.
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() =>
                    void restoreTools(pruned.map((tool) => tool.tool))
                  }
                  disabled={busy !== ""}
                >
                  {busy === "restore" ? "Restoring..." : "Restore all"}
                </button>
              </div>
              <ul className="agent-list">
                {pruned.map((tool) => (
                  <li key={tool.tool}>
                    <span className="agent-name">{tool.tool}</span>
                    <button
                      type="button"
                      onClick={() => void restoreTools([tool.tool])}
                      disabled={busy !== ""}
                    >
                      Restore
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {restored.length > 0 && (
            <p className="field-hint agent-note">
              Restored and kept visible: {restored.map((tool) => tool.tool).join(", ")}.
            </p>
          )}

          {notice?.at === "tools" && (
            <p className="agent-status" role="status">
              {notice.text}
            </p>
          )}

          <h3 className="data-heading">Learned facts</h3>
          <p className="field-hint">
            Learned only when the same environment error repeats across
            sessions in this Git repository.{" "}
            {draft.economizer.microSkills
              ? "New chats receive them as clearly marked, possibly stale hints."
              : "Injection is off, so new chats do not receive them."}
          </p>
          {activeFacts.length === 0 ? (
            <p className="field-hint agent-empty">
              No learned facts for this repository yet.
            </p>
          ) : (
            <ul className="agent-list">
              {activeFacts.map((fact) => (
                <li key={fact.id}>
                  <div className="agent-fact">
                    <span className="agent-name">
                      {fact.intent}: {fact.failingForm} → {fact.workingForm}
                    </span>
                    <span className="field-hint">
                      {fact.errorClass} · {fact.status} · {fact.evidence}{" "}
                      session{fact.evidence === 1 ? "" : "s"}
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => void forgetFact(fact.id)}
                    disabled={busy !== ""}
                  >
                    {busy === `forget-${fact.id}` ? "Forgetting..." : "Forget"}
                  </button>
                </li>
              ))}
            </ul>
          )}
          {notice?.at === "facts" && (
            <p className="agent-status" role="status">
              {notice.text}
            </p>
          )}

          <h3 className="data-heading">Prompt snapshots</h3>
          <p className="field-hint">
            Tools and facts are frozen when a chat starts so its prompt cache
            stays stable. Refresh applies the current settings and facts to
            open chats; each chat's next run is a cold cache request.
          </p>
          <div className="agent-action-row">
            <button
              type="button"
              onClick={() => void refreshPrefix()}
              disabled={busy !== ""}
            >
              {busy === "refresh" ? "Refreshing..." : "Refresh snapshots"}
            </button>
            {notice?.at === "snapshots" && (
              <p className="agent-status" role="status">
                {notice.text}
              </p>
            )}
          </div>
        </>
      )}

      {status && error && (
        <p className="error-text agent-status" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
