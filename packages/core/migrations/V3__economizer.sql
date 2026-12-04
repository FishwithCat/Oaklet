-- TokenEconomizer state: learned repository facts, pruned tool deny lists, and
-- the per-session snapshot that keeps tools and facts byte-stable for prefix
-- caching. Additive only; V0-V2 stay untouched.
CREATE TABLE repo_facts (
  id              TEXT PRIMARY KEY,
  workspace       TEXT NOT NULL,
  kind            TEXT NOT NULL,
  intent          TEXT NOT NULL,
  working_form    TEXT NOT NULL,
  failing_form    TEXT NOT NULL,
  error_class     TEXT NOT NULL,
  status          TEXT NOT NULL,
  evidence        INTEGER NOT NULL DEFAULT 0,
  contradictions  INTEGER NOT NULL DEFAULT 0,
  forgotten       INTEGER NOT NULL DEFAULT 0,
  created_at      INTEGER NOT NULL,
  updated_at      INTEGER NOT NULL
);
CREATE INDEX repo_facts_by_workspace ON repo_facts(workspace, status);

CREATE TABLE fact_evidence (
  fact_id    TEXT NOT NULL REFERENCES repo_facts(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL,
  verdict    TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (fact_id, session_id)
);

CREATE TABLE pruned_tools (
  workspace  TEXT NOT NULL,
  tool       TEXT NOT NULL,
  state      TEXT NOT NULL,
  changed_at INTEGER NOT NULL,
  PRIMARY KEY (workspace, tool)
);

CREATE TABLE session_prefix (
  session_id     TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  model          TEXT NOT NULL,
  tool_set       TEXT NOT NULL,
  pruned         TEXT NOT NULL,
  facts          TEXT NOT NULL,
  created_at     INTEGER NOT NULL,
  -- Observability for the cache boundary: the hash of the bytes that were
  -- sent, and how many times this session's prefix changed.
  prefix_hash    TEXT NOT NULL DEFAULT '',
  prefix_changes INTEGER NOT NULL DEFAULT 0
);
