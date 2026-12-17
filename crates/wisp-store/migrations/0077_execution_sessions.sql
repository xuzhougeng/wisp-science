-- What each recorded execution took from the memory of its Python or R
-- session: the names it read without binding them itself, each with the
-- earlier calls of that session that bound it or had the object in hand.
-- `call` is what the session called this execution, so that a later one that
-- names it can be followed back to it.
CREATE TABLE IF NOT EXISTS execution_sessions (
    execution_id TEXT PRIMARY KEY REFERENCES execution_log(id) ON DELETE CASCADE,
    call         TEXT NOT NULL,
    session_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_execution_sessions_call ON execution_sessions(call);
