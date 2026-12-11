-- Task queue and task-card sessions. Unreleased, so the whole task schema lives
-- here instead of a chain of follow-up migrations.
CREATE TABLE tasks (
    id                TEXT PRIMARY KEY,
    workspace         TEXT NOT NULL,
    source_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    title             TEXT NOT NULL,
    plan              TEXT NOT NULL,
    status            TEXT NOT NULL CHECK (status IN ('ready', 'running', 'paused', 'done')),
    worktree_path     TEXT,
    branch            TEXT,
    error             TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE INDEX tasks_by_workspace
    ON tasks(workspace, created_at DESC, id ASC);

CREATE UNIQUE INDEX tasks_one_running_per_workspace
    ON tasks(workspace) WHERE status = 'running';

CREATE TABLE task_steps (
    task_id     TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    step        INTEGER NOT NULL,
    status      TEXT NOT NULL CHECK (status IN ('running', 'done', 'failed')),
    note        TEXT,
    commit_sha  TEXT,
    started_at  INTEGER,
    finished_at INTEGER,
    session_id  TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    attempt     INTEGER NOT NULL DEFAULT 0,
    summary     TEXT,
    PRIMARY KEY (task_id, step)
);

CREATE INDEX task_steps_by_session ON task_steps(session_id);

ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'chat'
    CHECK (kind IN ('chat', 'task_card'));

CREATE INDEX sessions_by_kind ON sessions(workspace, kind, updated_at DESC);
