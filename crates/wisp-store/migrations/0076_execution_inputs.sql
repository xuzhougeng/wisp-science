-- The content of the project files each recorded execution read, kept when it
-- left a figure or table. A result whose inputs changed since may have to be
-- made again.
CREATE TABLE IF NOT EXISTS execution_inputs (
    execution_id TEXT NOT NULL REFERENCES execution_log(id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    sha256       TEXT NOT NULL CHECK(length(sha256)=64),
    size_bytes   INTEGER NOT NULL,
    PRIMARY KEY(execution_id, path)
);
