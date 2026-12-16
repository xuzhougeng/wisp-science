-- The content each recorded execution left in the result files it wrote, so a
-- file can later be traced to the exact code that made it and not only to the
-- last code that wrote its path.
CREATE TABLE IF NOT EXISTS execution_outputs (
    execution_id TEXT NOT NULL REFERENCES execution_log(id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    sha256       TEXT NOT NULL CHECK(length(sha256)=64),
    size_bytes   INTEGER NOT NULL,
    PRIMARY KEY(execution_id, path)
);
CREATE INDEX IF NOT EXISTS ix_execution_outputs_path
    ON execution_outputs(path, sha256);
