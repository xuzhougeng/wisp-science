-- Indexes for the questions a conversation load asks of its whole event log.
--
-- `session_ui_events` is only keyed by (frame_id, seq), so "the latest MCP
-- presentation", "the compactions that were undone" and "where the turns and
-- message boundaries are" each walked every event of the conversation and
-- parsed its JSON to read the kind. On a 24,974-event conversation that was
-- about 90 ms of a 143 ms `load_session`, two of the walks returning nothing.
--
-- Each index is partial: it holds only the rows of one kind, so it stays small
-- and an event of any other kind costs one predicate check to insert. A query
-- uses one only when its WHERE repeats the predicate with the kind as a
-- literal, exactly as written here.
--
-- User turns: the outline and visual turn counts. The text is read from the row.
CREATE INDEX IF NOT EXISTS ix_session_ui_events_user
    ON session_ui_events(frame_id, seq)
    WHERE json_extract(event_json,'$.kind')='User';

-- Reply text: only its time is needed (when a turn was last answered), and the
-- index carries it, so the rows themselves are not read. The kind is repeated
-- as the last column for that reason alone: with it SQLite can check the
-- query's kind test from the index, and without it every match is still
-- fetched from the table to evaluate a test the index already guarantees.
CREATE INDEX IF NOT EXISTS ix_session_ui_events_text
    ON session_ui_events(frame_id, seq, created_at, json_extract(event_json,'$.kind'))
    WHERE json_extract(event_json,'$.kind')='Text';

-- Message boundaries: the index carries the saved message sequence, so the
-- thousands of boundary rows of a long conversation are not read either.
CREATE INDEX IF NOT EXISTS ix_session_ui_events_boundary
    ON session_ui_events(
        frame_id, seq,
        CAST(json_extract(event_json,'$.seq') AS INTEGER),
        json_extract(event_json,'$.kind'))
    WHERE json_extract(event_json,'$.kind')='MessageBoundary';

-- The latest presentation of one kind (the MCP app panel a conversation reopens).
CREATE INDEX IF NOT EXISTS ix_session_ui_events_presentation
    ON session_ui_events(frame_id, json_extract(event_json,'$.presentation_kind'), seq)
    WHERE json_extract(event_json,'$.kind')='ToolPresentation';

-- Undone compactions.
CREATE INDEX IF NOT EXISTS ix_session_ui_events_undone
    ON session_ui_events(frame_id, seq)
    WHERE json_extract(event_json,'$.kind')='CompactionUndone';
