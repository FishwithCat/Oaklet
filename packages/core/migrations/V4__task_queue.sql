CREATE TABLE tasks (
    id                TEXT PRIMARY KEY,
    workspace         TEXT NOT NULL,
    source_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    title             TEXT NOT NULL,
    plan              TEXT NOT NULL,
    status            TEXT NOT NULL CHECK (status IN ('ready', 'running', 'paused', 'done')),
    priority          TEXT NOT NULL DEFAULT 'normal'
                      CHECK (priority IN ('low', 'normal', 'high', 'urgent')),
    session_id        TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    worktree_path     TEXT,
    branch            TEXT,
    error             TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE INDEX tasks_by_workspace
    ON tasks(workspace, status, updated_at DESC);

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
    PRIMARY KEY (task_id, step)
);
