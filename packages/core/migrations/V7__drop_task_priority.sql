ALTER TABLE tasks DROP COLUMN priority;

DROP INDEX tasks_by_workspace;
CREATE INDEX tasks_by_workspace
    ON tasks(workspace, created_at DESC, id ASC);
