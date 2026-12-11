ALTER TABLE task_steps ADD COLUMN session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL;
ALTER TABLE task_steps ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task_steps ADD COLUMN summary TEXT;

ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'chat'
    CHECK (kind IN ('chat', 'task_card'));

CREATE INDEX task_steps_by_session ON task_steps(session_id);
CREATE INDEX sessions_by_kind ON sessions(workspace, kind, updated_at DESC);
