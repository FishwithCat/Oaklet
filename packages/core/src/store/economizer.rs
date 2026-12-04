//! TokenEconomizer persistence: workspace statistics, pruned tools, learned
//! repository facts, and the per-session prompt-prefix snapshot.
//!
//! Everything here is additive to the chat store. The agent loop reads these
//! rows at cold boundaries only, so a chat never rewrites its own prompt prefix.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::events::decode_events;
use super::{Event, EventPayload, Store};

/// Read-only workspace summary used by Settings and by the pruning gate.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EconomizerStats {
    pub sessions: usize,
    pub prompts: usize,
    /// Mean share of the prompt that tool schemas occupied, in percent.
    pub tool_schema_share: f64,
    /// p90 model steps of successful runs, when at least five samples exist.
    pub successful_p90_steps: Option<usize>,
    /// Sessions with a run_command that failed twice and no successful edit.
    pub repeated_failure_sessions: usize,
    /// Tool call counts over the most recent sessions, newest first.
    #[serde(skip)]
    pub used_tools: BTreeMap<String, usize>,
}

/// One prompt-prefix observation for Settings.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefixObservation {
    pub cache_hit_rate: Option<f64>,
    pub prefix_changes: usize,
}

/// Tool history used to decide whether a tool is unused.
#[derive(Clone, Debug, Default)]
pub struct ToolUsage {
    pub prompts: usize,
    pub sessions: usize,
    /// Tools called in every scanned session, newest session first.
    pub session_tools: Vec<BTreeSet<String>>,
    /// Any tool ever called in this workspace.
    pub ever_used: BTreeSet<String>,
    /// Any tool ever offered by a session prefix snapshot. A registry tool
    /// that is absent here is new and stays visible by default.
    pub ever_offered: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrunedTool {
    pub tool: String,
    pub state: String,
    pub changed_at: i64,
}

/// A learned command-form fact. Facts never store tool output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoFact {
    pub id: String,
    pub workspace: String,
    pub kind: String,
    pub intent: String,
    pub working_form: String,
    pub failing_form: String,
    pub error_class: String,
    pub status: String,
    pub evidence: usize,
    pub contradictions: usize,
    pub forgotten: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Fields that identify one fact and its evidence.
#[derive(Clone, Debug)]
pub struct NewFact<'a> {
    pub workspace: &'a str,
    pub kind: &'a str,
    pub intent: &'a str,
    pub working_form: &'a str,
    pub failing_form: &'a str,
    pub error_class: &'a str,
}

/// The per-session prompt prefix. Tools and facts are frozen here so a later
/// run cannot silently invalidate the provider's cached prefix.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPrefix {
    pub session_id: String,
    pub model: String,
    pub tool_set: Vec<String>,
    pub pruned: Vec<String>,
    pub facts: String,
    pub created_at: i64,
    #[serde(default)]
    pub prefix_hash: String,
    #[serde(default)]
    pub prefix_changes: usize,
}

impl Store {
    /// Sessions and prompts in a workspace.
    pub fn economizer_stats(&self, workspace: &str) -> Result<EconomizerStats, String> {
        let conn = self.connection()?;
        let (sessions, prompts) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(turns), 0) FROM sessions WHERE workspace = ?1",
                [workspace],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as usize,
                        row.get::<_, i64>(1)?.max(0) as usize,
                    ))
                },
            )
            .map_err(|error| format!("Could not count workspace sessions: {error}"))?;

        let mut statement = conn
            .prepare(
                "SELECT context_segments FROM sessions \
                 WHERE workspace = ?1 AND context_segments IS NOT NULL",
            )
            .map_err(|error| format!("Could not read prompt segments: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| row.get::<_, String>(0))
            .map_err(|error| format!("Could not read prompt segments: {error}"))?;
        let mut share = 0.0;
        let mut measured = 0usize;
        for raw in rows {
            let raw = raw.map_err(|error| format!("Could not read prompt segments: {error}"))?;
            let segments: Vec<crate::shared::context::ContextSegment> =
                serde_json::from_str(&raw).unwrap_or_default();
            let total: usize = segments.iter().map(|segment| segment.tokens).sum();
            if total == 0 {
                continue;
            }
            let tools: usize = segments
                .iter()
                .filter(|segment| segment.kind == crate::shared::context::ContextKind::Tools)
                .map(|segment| segment.tokens)
                .sum();
            share += tools as f64 / total as f64;
            measured += 1;
        }
        if measured > 0 {
            share /= measured as f64;
        }

        let p90 = successful_p90_with(&conn, workspace)?;
        let recent = recent_session_ids(&conn, workspace, 20)?;
        let mut used_tools = BTreeMap::new();
        let mut repeated_failure_sessions = 0;
        for id in &recent {
            let events = decode_events(&conn, id)?;
            let calls = call_map(&events);
            for call in calls.values() {
                *used_tools.entry(call.name.clone()).or_default() += 1;
            }
            if repeated_failure_without_edit(&events) {
                repeated_failure_sessions += 1;
            }
        }

        Ok(EconomizerStats {
            sessions,
            prompts,
            tool_schema_share: share * 100.0,
            successful_p90_steps: p90,
            repeated_failure_sessions,
            used_tools,
        })
    }

    /// p90 of `model_steps` over the 50 most recent successful runs.
    pub fn successful_step_p90(&self, workspace: &str) -> Result<Option<usize>, String> {
        let conn = self.connection()?;
        successful_p90_with(&conn, workspace)
    }

    /// Tool calls and session coverage used by the pruning rules.
    pub fn tool_usage(&self, workspace: &str, recent: usize) -> Result<ToolUsage, String> {
        let conn = self.connection()?;
        let (sessions, prompts) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(turns), 0) FROM sessions WHERE workspace = ?1",
                [workspace],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as usize,
                        row.get::<_, i64>(1)?.max(0) as usize,
                    ))
                },
            )
            .map_err(|error| format!("Could not count workspace sessions: {error}"))?;

        let mut ever_used = BTreeSet::new();
        let mut statement = conn
            .prepare(
                "SELECT DISTINCT NULLIF(json_extract(call.value, '$.function.name'), '') \
                 FROM sessions s \
                 JOIN session_events e ON e.session_id = s.id \
                 CROSS JOIN json_each(e.payload, '$.message.tool_calls') AS call \
                 WHERE s.workspace = ?1 \
                   AND json_type(e.payload, '$.message.tool_calls') = 'array'",
            )
            .map_err(|error| format!("Could not read tool history: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| row.get::<_, Option<String>>(0))
            .map_err(|error| format!("Could not read tool history: {error}"))?;
        for name in rows {
            if let Some(name) =
                name.map_err(|error| format!("Could not read tool history: {error}"))?
            {
                ever_used.insert(name);
            }
        }

        let mut ever_offered = BTreeSet::new();
        let mut statement = conn
            .prepare(
                "SELECT sp.tool_set FROM session_prefix sp                  JOIN sessions s ON s.id = sp.session_id WHERE s.workspace = ?1",
            )
            .map_err(|error| format!("Could not read tool snapshots: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| row.get::<_, String>(0))
            .map_err(|error| format!("Could not read tool snapshots: {error}"))?;
        for raw in rows {
            let raw = raw.map_err(|error| format!("Could not read tool snapshots: {error}"))?;
            let names: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            ever_offered.extend(names);
        }

        let ids = recent_session_ids(&conn, workspace, recent)?;
        let mut session_tools = Vec::with_capacity(ids.len());
        for id in &ids {
            let events = decode_events(&conn, id)?;
            let mut names = BTreeSet::new();
            for call in call_map(&events).values() {
                names.insert(call.name.clone());
            }
            session_tools.push(names);
        }

        Ok(ToolUsage {
            prompts,
            sessions,
            session_tools,
            ever_used,
            ever_offered,
        })
    }

    /// Facts in one workspace/repository key.
    pub fn repo_facts(&self, workspace: &str) -> Result<Vec<RepoFact>, String> {
        let conn = self.connection()?;
        let mut statement = conn
            .prepare(
                "SELECT id, workspace, kind, intent, working_form, failing_form, error_class, \
                 status, evidence, contradictions, forgotten, created_at, updated_at \
                 FROM repo_facts WHERE workspace = ?1 ORDER BY updated_at DESC, id",
            )
            .map_err(|error| format!("Could not read repository facts: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| {
                Ok(RepoFact {
                    id: row.get(0)?,
                    workspace: row.get(1)?,
                    kind: row.get(2)?,
                    intent: row.get(3)?,
                    working_form: row.get(4)?,
                    failing_form: row.get(5)?,
                    error_class: row.get(6)?,
                    status: row.get(7)?,
                    evidence: row.get::<_, i64>(8)?.max(0) as usize,
                    contradictions: row.get::<_, i64>(9)?.max(0) as usize,
                    forgotten: row.get::<_, i64>(10)? != 0,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                })
            })
            .map_err(|error| format!("Could not read repository facts: {error}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Could not read repository facts: {error}"))
    }

    /// Stop injecting a fact and stop learning it again.
    pub fn forget_fact(&self, id: &str, now: i64) -> Result<(), String> {
        let conn = self.connection()?;
        let changed = conn
            .execute(
                "UPDATE repo_facts SET forgotten = 1, updated_at = ?2 WHERE id = ?1",
                params![id, now],
            )
            .map_err(|error| format!("Could not forget the fact: {error}"))?;
        if changed == 0 {
            return Err("That repository fact no longer exists.".into());
        }
        Ok(())
    }

    /// Add one session's evidence. The evidence primary key makes a repeated
    /// scan of the same session a no-op.
    pub fn record_fact_evidence(
        &self,
        fact: &NewFact<'_>,
        session_id: &str,
        verdict: &str,
        now: i64,
    ) -> Result<(), String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction()
            .map_err(|error| format!("Could not save repository facts: {error}"))?;
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT id, forgotten FROM repo_facts \
                 WHERE workspace = ?1 AND kind = ?2 AND intent = ?3 \
                   AND working_form = ?4 AND failing_form = ?5 AND error_class = ?6",
                params![
                    fact.workspace,
                    fact.kind,
                    fact.intent,
                    fact.working_form,
                    fact.failing_form,
                    fact.error_class
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| format!("Could not read repository facts: {error}"))?;
        let (id, forgotten) = match existing {
            Some(row) => row,
            None => {
                let id = fact_id(fact);
                tx.execute(
                    "INSERT INTO repo_facts \
                     (id, workspace, kind, intent, working_form, failing_form, error_class, \
                      status, evidence, contradictions, forgotten, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'candidate', 0, 0, 0, ?8, ?8)",
                    params![
                        id,
                        fact.workspace,
                        fact.kind,
                        fact.intent,
                        fact.working_form,
                        fact.failing_form,
                        fact.error_class,
                        now
                    ],
                )
                .map_err(|error| format!("Could not create a repository fact: {error}"))?;
                (id, 0)
            }
        };
        if forgotten != 0 {
            tx.commit()
                .map_err(|error| format!("Could not save repository facts: {error}"))?;
            return Ok(());
        }

        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO fact_evidence (fact_id, session_id, verdict, created_at) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, session_id, verdict, now],
            )
            .map_err(|error| format!("Could not record fact evidence: {error}"))?;
        if inserted > 0 {
            let evidence: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM fact_evidence WHERE fact_id = ?1 AND verdict = 'confirm'",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(|error| format!("Could not count fact evidence: {error}"))?;
            let contradictions: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM fact_evidence \
                     WHERE fact_id = ?1 AND verdict = 'contradiction'",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(|error| format!("Could not count fact contradictions: {error}"))?;
            let status = if contradictions > 0 {
                "retired"
            } else if evidence >= 3 {
                "active"
            } else {
                "candidate"
            };
            tx.execute(
                "UPDATE repo_facts SET evidence = ?2, contradictions = ?3, status = ?4, \
                 updated_at = ?5 WHERE id = ?1",
                params![id, evidence, contradictions, status, now],
            )
            .map_err(|error| format!("Could not update a repository fact: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not save repository facts: {error}"))
    }

    /// Retire a fact that stopped being the working form.
    pub fn retire_fact(&self, id: &str, now: i64) -> Result<(), String> {
        let conn = self.connection()?;
        conn.execute(
            "UPDATE repo_facts SET status = 'retired', \
             contradictions = CASE WHEN contradictions = 0 THEN 1 ELSE contradictions END, \
             updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )
        .map_err(|error| format!("Could not retire a repository fact: {error}"))?;
        Ok(())
    }

    /// Newest events for the workspace sessions that learning scans.
    pub fn recent_session_events(
        &self,
        workspace: &str,
        limit: usize,
    ) -> Result<Vec<(String, i64, Vec<Event>)>, String> {
        let conn = self.connection()?;
        let mut statement = conn
            .prepare(
                "SELECT id, updated_at FROM sessions WHERE workspace = ?1 \
                 ORDER BY updated_at DESC, rowid DESC LIMIT ?2",
            )
            .map_err(|error| format!("Could not read workspace sessions: {error}"))?;
        let rows = statement
            .query_map(params![workspace, limit as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| format!("Could not read workspace sessions: {error}"))?;
        let ids: Vec<(String, i64)> = rows
            .collect::<Result<_, _>>()
            .map_err(|error| format!("Could not read workspace sessions: {error}"))?;
        ids.into_iter()
            .map(|(id, updated_at)| {
                let events = decode_events(&conn, &id)?;
                Ok((id, updated_at, events))
            })
            .collect()
    }

    pub fn pruned_tool_names(&self, workspace: &str) -> Result<Vec<String>, String> {
        let conn = self.connection()?;
        let mut statement = conn
            .prepare(
                "SELECT tool FROM pruned_tools \
                 WHERE workspace = ?1 AND state = 'pruned' ORDER BY tool",
            )
            .map_err(|error| format!("Could not read pruned tools: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| row.get(0))
            .map_err(|error| format!("Could not read pruned tools: {error}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Could not read pruned tools: {error}"))
    }

    pub fn pruned_tool_states(&self, workspace: &str) -> Result<Vec<PrunedTool>, String> {
        let conn = self.connection()?;
        let mut statement = conn
            .prepare(
                "SELECT tool, state, changed_at FROM pruned_tools \
                 WHERE workspace = ?1 ORDER BY tool",
            )
            .map_err(|error| format!("Could not read pruned tools: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| {
                Ok(PrunedTool {
                    tool: row.get(0)?,
                    state: row.get(1)?,
                    changed_at: row.get(2)?,
                })
            })
            .map_err(|error| format!("Could not read pruned tools: {error}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Could not read pruned tools: {error}"))
    }

    /// Hide tools for future sessions. Restored tools stay visible forever
    /// unless the user prunes them again explicitly.
    pub fn prune_tools(&self, workspace: &str, tools: &[String], now: i64) -> Result<(), String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction()
            .map_err(|error| format!("Could not prune tools: {error}"))?;
        for tool in tools {
            tx.execute(
                "INSERT INTO pruned_tools (workspace, tool, state, changed_at) \
                 VALUES (?1, ?2, 'pruned', ?3) \
                 ON CONFLICT(workspace, tool) DO UPDATE SET state = 'pruned', changed_at = ?3",
                params![workspace, tool, now],
            )
            .map_err(|error| format!("Could not prune a tool: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not prune tools: {error}"))
    }

    /// Make a pruned tool visible again and keep it out of future candidates.
    pub fn restore_tools(&self, workspace: &str, tools: &[String], now: i64) -> Result<(), String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction()
            .map_err(|error| format!("Could not restore tools: {error}"))?;
        for tool in tools {
            tx.execute(
                "INSERT INTO pruned_tools (workspace, tool, state, changed_at) \
                 VALUES (?1, ?2, 'restored', ?3) \
                 ON CONFLICT(workspace, tool) DO UPDATE SET state = 'restored', changed_at = ?3",
                params![workspace, tool, now],
            )
            .map_err(|error| format!("Could not restore a tool: {error}"))?;
        }
        tx.commit()
            .map_err(|error| format!("Could not restore tools: {error}"))
    }

    pub fn session_prefix(&self, session_id: &str) -> Result<Option<SessionPrefix>, String> {
        let conn = self.connection()?;
        let raw: Option<(String, String, String, String, i64, String, i64)> = conn
            .query_row(
                "SELECT model, tool_set, pruned, facts, created_at, prefix_hash, prefix_changes \
                 FROM session_prefix WHERE session_id = ?1",
                [session_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| format!("Could not read the session prefix: {error}"))?;
        let Some((model, tool_set, pruned, facts, created_at, prefix_hash, prefix_changes)) = raw
        else {
            return Ok(None);
        };
        Ok(Some(SessionPrefix {
            session_id: session_id.to_string(),
            model,
            tool_set: serde_json::from_str(&tool_set).unwrap_or_default(),
            pruned: serde_json::from_str(&pruned).unwrap_or_default(),
            facts,
            created_at,
            prefix_hash,
            prefix_changes: prefix_changes.max(0) as usize,
        }))
    }

    pub fn save_session_prefix(&self, prefix: &SessionPrefix) -> Result<(), String> {
        let conn = self.connection()?;
        let tool_set = serde_json::to_string(&prefix.tool_set)
            .map_err(|error| format!("Could not encode the tool snapshot: {error}"))?;
        let pruned = serde_json::to_string(&prefix.pruned)
            .map_err(|error| format!("Could not encode the pruned tools: {error}"))?;
        conn.execute(
            "INSERT INTO session_prefix \
             (session_id, model, tool_set, pruned, facts, created_at, prefix_hash, prefix_changes) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(session_id) DO UPDATE SET model = ?2, tool_set = ?3, pruned = ?4, \
             facts = ?5, created_at = ?6, prefix_hash = ?7, prefix_changes = ?8",
            params![
                prefix.session_id,
                prefix.model,
                tool_set,
                pruned,
                prefix.facts,
                prefix.created_at,
                prefix.prefix_hash,
                prefix.prefix_changes as i64
            ],
        )
        .map_err(|error| format!("Could not save the session prefix: {error}"))?;
        Ok(())
    }

    /// Record a new prefix hash and return the previous hash plus the updated
    /// change count. An empty previous hash means this is the first request.
    pub fn observe_prefix(&self, session_id: &str, hash: &str) -> Result<(String, usize), String> {
        let conn = self.connection()?;
        let previous = conn
            .query_row(
                "SELECT prefix_hash FROM session_prefix WHERE session_id = ?1",
                [session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the session prefix: {error}"))?
            .unwrap_or_default();
        if previous == hash {
            return conn
                .query_row(
                    "SELECT prefix_changes FROM session_prefix WHERE session_id = ?1",
                    [session_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|error| format!("Could not read the session prefix: {error}"))?
                .map(|count| (previous, count.max(0) as usize))
                .ok_or_else(|| "The session prefix no longer exists.".to_string());
        }
        conn.execute(
            "UPDATE session_prefix SET prefix_hash = ?2, \
             prefix_changes = prefix_changes + \
               CASE WHEN prefix_hash <> '' AND prefix_hash <> ?2 THEN 1 ELSE 0 END \
             WHERE session_id = ?1",
            params![session_id, hash],
        )
        .map_err(|error| format!("Could not record the session prefix: {error}"))?;
        let changes = conn
            .query_row(
                "SELECT prefix_changes FROM session_prefix WHERE session_id = ?1",
                [session_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the session prefix: {error}"))?
            .unwrap_or(0)
            .max(0) as usize;
        Ok((previous, changes))
    }

    /// Delete every prefix snapshot for a workspace, forcing a cold rebuild on
    /// the next run. This is the explicit Refresh boundary.
    pub fn clear_session_prefixes(&self, workspace: &str) -> Result<usize, String> {
        let conn = self.connection()?;
        conn.execute(
            "DELETE FROM session_prefix WHERE session_id IN \
             (SELECT id FROM sessions WHERE workspace = ?1)",
            [workspace],
        )
        .map_err(|error| format!("Could not refresh session prefixes: {error}"))
    }

    /// Latest cache and prefix observations for one workspace.
    pub fn prefix_observation(&self, workspace: &str) -> Result<PrefixObservation, String> {
        let conn = self.connection()?;
        let changes = conn
            .query_row(
                "SELECT sp.prefix_changes FROM session_prefix sp \
                 JOIN sessions s ON s.id = sp.session_id \
                 WHERE s.workspace = ?1 ORDER BY s.updated_at DESC LIMIT 1",
                [workspace],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read prefix changes: {error}"))?
            .unwrap_or(0)
            .max(0) as usize;
        let usage: Option<(i64, i64)> = conn
            .query_row(
                "SELECT r.last_cache_hit_tokens, r.last_cache_miss_tokens \
                 FROM runs r JOIN sessions s ON s.id = r.session_id \
                 WHERE s.workspace = ?1 AND (r.last_cache_hit_tokens + r.last_cache_miss_tokens) > 0 \
                 ORDER BY r.started_at DESC, r.rowid DESC LIMIT 1",
                [workspace],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| format!("Could not read cache usage: {error}"))?;
        let cache_hit_rate = usage.map(|(hit, miss)| {
            let total = (hit.max(0) + miss.max(0)) as f64;
            if total == 0.0 {
                0.0
            } else {
                hit.max(0) as f64 / total * 100.0
            }
        });
        Ok(PrefixObservation {
            cache_hit_rate,
            prefix_changes: changes,
        })
    }
}

fn successful_p90_with(conn: &Connection, workspace: &str) -> Result<Option<usize>, String> {
    let mut statement = conn
        .prepare(
            "SELECT r.model_steps FROM runs r JOIN sessions s ON s.id = r.session_id \
             WHERE s.workspace = ?1 AND r.status = 'done' AND r.model_steps > 0 \
             ORDER BY r.started_at DESC, r.rowid DESC LIMIT 50",
        )
        .map_err(|error| format!("Could not read successful runs: {error}"))?;
    let rows = statement
        .query_map([workspace], |row| row.get::<_, i64>(0))
        .map_err(|error| format!("Could not read successful runs: {error}"))?;
    let mut steps: Vec<usize> = rows
        .map(|row| row.map(|steps| steps.max(0) as usize))
        .collect::<Result<_, _>>()
        .map_err(|error| format!("Could not read successful runs: {error}"))?;
    if steps.len() < 5 {
        return Ok(None);
    }
    steps.sort_unstable();
    // Nearest-rank p90.
    let index = ((steps.len() as f64 * 0.9).ceil() as usize).saturating_sub(1);
    Ok(Some(steps[index.min(steps.len() - 1)]))
}

fn recent_session_ids(
    conn: &Connection,
    workspace: &str,
    limit: usize,
) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id FROM sessions WHERE workspace = ?1 \
             ORDER BY updated_at DESC, rowid DESC LIMIT ?2",
        )
        .map_err(|error| format!("Could not read workspace sessions: {error}"))?;
    let rows = statement
        .query_map(params![workspace, limit as i64], |row| row.get(0))
        .map_err(|error| format!("Could not read workspace sessions: {error}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Could not read workspace sessions: {error}"))
}

#[derive(Clone, Debug)]
struct CallInfo {
    name: String,
    args: Value,
}

fn call_map(events: &[Event]) -> BTreeMap<String, CallInfo> {
    let mut calls = BTreeMap::new();
    for event in events {
        let EventPayload::Message { message, .. } = &event.payload else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(list) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        for call in list {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or(Value::Null);
            calls.insert(id.to_string(), CallInfo { name, args });
        }
    }
    calls
}

/// Same command failed at least twice in a session with no successful edit.
fn repeated_failure_without_edit(events: &[Event]) -> bool {
    let calls = call_map(events);
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    let mut edit_succeeded = false;
    for event in events {
        let EventPayload::Message { message, display } = &event.payload else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(call) = calls.get(id) else {
            continue;
        };
        let ok = display
            .as_ref()
            .and_then(|display| display.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if ok
            && matches!(
                call.name.as_str(),
                "write_file" | "edit_file" | "apply_patch"
            )
        {
            edit_succeeded = true;
        }
        let denied = display
            .as_ref()
            .and_then(|display| display.get("outcome"))
            .and_then(|outcome| outcome.get("kind"))
            .and_then(Value::as_str)
            .is_some_and(|kind| matches!(kind, "denied" | "cancelled"));
        if !ok
            && !denied
            && call.name == "run_command"
            && let Some(command) = call.args.get("command").and_then(Value::as_str)
        {
            *failures.entry(command.trim().to_string()).or_default() += 1;
        }
    }
    !edit_succeeded && failures.values().any(|count| *count >= 2)
}

fn fact_id(fact: &NewFact<'_>) -> String {
    fact_id_parts(
        fact.workspace,
        fact.kind,
        fact.intent,
        fact.working_form,
        fact.failing_form,
        fact.error_class,
    )
}

fn fact_id_parts(
    workspace: &str,
    kind: &str,
    intent: &str,
    working: &str,
    failing: &str,
    error_class: &str,
) -> String {
    let joined = format!(
        "{workspace}\u{0}{kind}\u{0}{intent}\u{0}{working}\u{0}{failing}\u{0}{error_class}"
    );
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in joined.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("fact-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::shared::context::{ContextKind, ContextSegment};
    use crate::store::{ContextUsage, EventPayload, NewUserTurn, RunEnd, RunUsage, Store};

    fn turn() -> NewUserTurn {
        NewUserTurn {
            message: json!({ "role": "user", "content": "go" }),
            display: None,
            title: Some("test".into()),
        }
    }

    fn call(id: &str, name: &str, args: Value) -> EventPayload {
        EventPayload::Message {
            message: json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args.to_string() },
                }],
            }),
            display: None,
        }
    }

    fn result(id: &str, ok: bool, output: &str) -> EventPayload {
        EventPayload::Message {
            message: json!({ "role": "tool", "tool_call_id": id, "content": output }),
            display: Some(json!({ "ok": ok })),
        }
    }

    fn run(
        store: &Store,
        session: &str,
        run: &str,
        now: i64,
        appended: Vec<EventPayload>,
        steps: usize,
        context: Option<ContextUsage>,
    ) {
        if store.session_meta(session).unwrap().is_none() {
            store.create_session(session, "/work/a", now).unwrap();
        }
        let start = store.begin_run(session, run, &turn(), now).unwrap();
        store
            .finish_run(&RunEnd {
                session_id: session.into(),
                run_id: run.into(),
                start_seq: start.start_seq,
                status: "done",
                finished_at: now + 1,
                appended,
                compaction: None,
                context,
                usage: RunUsage {
                    steps,
                    ..RunUsage::default()
                },
                error: None,
            })
            .unwrap();
    }

    fn segments(tools: usize, other: usize) -> ContextUsage {
        ContextUsage {
            used: tools + other,
            window: 1000,
            segments: vec![
                ContextSegment {
                    kind: ContextKind::Tools,
                    tokens: tools,
                },
                ContextSegment {
                    kind: ContextKind::System,
                    tokens: other,
                },
            ],
        }
    }

    #[test]
    fn stats_count_sessions_prompts_share_and_calls() {
        let store = Store::in_memory().unwrap();
        run(
            &store,
            "s1",
            "r1",
            1,
            vec![
                call("a", "read_file", json!({ "path": "a" })),
                result("a", true, "file"),
                call("b", "run_command", json!({ "command": "cargo test" })),
                result("b", true, "ok"),
            ],
            3,
            Some(segments(10, 30)),
        );
        run(
            &store,
            "s2",
            "r2",
            10,
            Vec::new(),
            1,
            Some(segments(20, 20)),
        );

        let stats = store.economizer_stats("/work/a").unwrap();
        assert_eq!(stats.sessions, 2);
        assert_eq!(stats.prompts, 2);
        // s1: 10/40 = 25%, s2: 20/40 = 50%, mean 37.5%.
        assert!((stats.tool_schema_share - 37.5).abs() < 0.001);
        assert_eq!(stats.used_tools.get("read_file"), Some(&1));
        assert_eq!(stats.used_tools.get("run_command"), Some(&1));
    }

    #[test]
    fn p90_needs_five_successful_runs() {
        let store = Store::in_memory().unwrap();
        for (index, steps) in [1, 2, 3, 4].into_iter().enumerate() {
            run(
                &store,
                "s",
                &format!("r{index}"),
                index as i64 * 10 + 1,
                Vec::new(),
                steps,
                None,
            );
        }
        assert_eq!(store.successful_step_p90("/work/a").unwrap(), None);
        run(&store, "s", "r4", 100, Vec::new(), 9, None);
        assert_eq!(store.successful_step_p90("/work/a").unwrap(), Some(9));
    }

    #[test]
    fn repeated_failure_counts_a_session_without_a_successful_edit() {
        let store = Store::in_memory().unwrap();
        run(
            &store,
            "s1",
            "r1",
            1,
            vec![
                call("a", "run_command", json!({ "command": "cargo test" })),
                result("a", false, "Exit code 1.\nlinker: missing -lfoo"),
                call("b", "run_command", json!({ "command": "cargo test" })),
                result("b", false, "Exit code 1.\nlinker: missing -lfoo"),
            ],
            2,
            None,
        );
        run(
            &store,
            "s2",
            "r2",
            10,
            vec![
                call("a", "run_command", json!({ "command": "cargo test" })),
                result("a", false, "Exit code 1.\nlinker: missing -lfoo"),
                call("b", "edit_file", json!({ "path": "a" })),
                result("b", true, "edited"),
                call("c", "run_command", json!({ "command": "cargo test" })),
                result("c", false, "Exit code 1.\nlinker: missing -lfoo"),
            ],
            3,
            None,
        );
        let stats = store.economizer_stats("/work/a").unwrap();
        assert_eq!(stats.repeated_failure_sessions, 1);
    }

    #[test]
    fn tool_usage_separates_used_offered_and_session_coverage() {
        let store = Store::in_memory().unwrap();
        run(
            &store,
            "s1",
            "r1",
            1,
            vec![
                call("a", "read_file", json!({ "path": "a" })),
                result("a", true, "file"),
            ],
            1,
            None,
        );
        let prefix = SessionPrefix {
            session_id: "s1".into(),
            model: "m".into(),
            tool_set: vec!["read_file".into(), "web_fetch".into()],
            pruned: Vec::new(),
            facts: String::new(),
            created_at: 1,
            prefix_hash: String::new(),
            prefix_changes: 0,
        };
        store.save_session_prefix(&prefix).unwrap();
        let usage = store.tool_usage("/work/a", 20).unwrap();
        assert_eq!(usage.sessions, 1);
        assert_eq!(usage.prompts, 1);
        assert!(usage.ever_used.contains("read_file"));
        assert!(!usage.ever_used.contains("web_fetch"));
        assert!(usage.ever_offered.contains("web_fetch"));
        assert_eq!(usage.session_tools.len(), 1);
    }

    #[test]
    fn prefix_observation_reads_the_newest_run_and_session() {
        let store = Store::in_memory().unwrap();
        run(&store, "s1", "r1", 1, Vec::new(), 1, None);
        let prefix = SessionPrefix {
            session_id: "s1".into(),
            model: "m".into(),
            tool_set: Vec::new(),
            pruned: Vec::new(),
            facts: String::new(),
            created_at: 1,
            prefix_hash: "one".into(),
            prefix_changes: 2,
        };
        store.save_session_prefix(&prefix).unwrap();
        let (previous, changes) = store.observe_prefix("s1", "two").unwrap();
        assert_eq!(previous, "one");
        assert_eq!(changes, 3);
        let observation = store.prefix_observation("/work/a").unwrap();
        assert_eq!(observation.prefix_changes, 3);
    }
}
