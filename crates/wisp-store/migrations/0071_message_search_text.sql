-- Searchable text of every transcript message, kept beside `messages`.
--
-- Project chat search matches a keyword anywhere in the saved text. Reading
-- that text out of `messages.content` on every query meant parsing each
-- message's JSON (including inline attachments it never searches) and walking
-- the whole `messages` table; on a project with ~50k messages one keystroke
-- cost most of a second. This table holds the already-decoded text, so a
-- search is one pass over plain strings and keeps its exact substring
-- semantics (ASCII case-folding, CJK matched literally).
--
-- Triggers own the rows: `messages` has many writers (append, rewind, undo,
-- compaction, branch promotion, import), and a search row must never outlive
-- or miss its message. A message with no text (a bare tool call) has no row.
-- `body` is the expression `search_project_chats` used to compute, except that
-- content which is not valid JSON has no text instead of failing the statement:
-- a damaged row must not block the insert that carries it, or the backfill.
CREATE TABLE IF NOT EXISTS message_search_text (
    frame_id TEXT NOT NULL REFERENCES frames(id) ON DELETE CASCADE,
    seq      INTEGER NOT NULL,
    role     TEXT NOT NULL,
    ts       INTEGER NOT NULL,
    body     TEXT NOT NULL,
    PRIMARY KEY(frame_id, seq)
);

CREATE TRIGGER IF NOT EXISTS message_search_text_insert AFTER INSERT ON messages
WHEN NEW.role IN ('user','assistant','tool')
BEGIN
    INSERT OR REPLACE INTO message_search_text(frame_id, seq, role, ts, body)
    SELECT NEW.frame_id, NEW.seq, NEW.role, NEW.ts, text.body FROM (
        SELECT CASE WHEN NOT json_valid(NEW.content) THEN ''
            WHEN json_type(NEW.content)='text' THEN json_extract(NEW.content, '$')
            WHEN json_type(NEW.content)='array' THEN COALESCE((
                SELECT group_concat(json_extract(part.value, '$.text'), char(10))
                FROM json_each(NEW.content) part
                WHERE json_extract(part.value, '$.type')='text'
            ), '') ELSE '' END AS body
    ) text WHERE text.body<>'';
END;

CREATE TRIGGER IF NOT EXISTS message_search_text_update
AFTER UPDATE OF frame_id, seq, role, content, ts ON messages
BEGIN
    DELETE FROM message_search_text WHERE frame_id=OLD.frame_id AND seq=OLD.seq;
    INSERT OR REPLACE INTO message_search_text(frame_id, seq, role, ts, body)
    SELECT NEW.frame_id, NEW.seq, NEW.role, NEW.ts, text.body FROM (
        SELECT CASE WHEN NOT json_valid(NEW.content) THEN ''
            WHEN json_type(NEW.content)='text' THEN json_extract(NEW.content, '$')
            WHEN json_type(NEW.content)='array' THEN COALESCE((
                SELECT group_concat(json_extract(part.value, '$.text'), char(10))
                FROM json_each(NEW.content) part
                WHERE json_extract(part.value, '$.type')='text'
            ), '') ELSE '' END AS body
    ) text WHERE NEW.role IN ('user','assistant','tool') AND text.body<>'';
END;

CREATE TRIGGER IF NOT EXISTS message_search_text_delete AFTER DELETE ON messages
BEGIN
    DELETE FROM message_search_text WHERE frame_id=OLD.frame_id AND seq=OLD.seq;
END;

-- Existing history. Safe to repeat: every row is recomputed from its message.
INSERT OR REPLACE INTO message_search_text(frame_id, seq, role, ts, body)
SELECT frame_id, seq, role, ts, body FROM (
    SELECT m.frame_id, m.seq, m.role, m.ts, CASE WHEN NOT json_valid(m.content) THEN ''
        WHEN json_type(m.content)='text' THEN json_extract(m.content, '$')
        WHEN json_type(m.content)='array' THEN COALESCE((
            SELECT group_concat(json_extract(part.value, '$.text'), char(10))
            FROM json_each(m.content) part
            WHERE json_extract(part.value, '$.type')='text'
        ), '') ELSE '' END AS body
    FROM messages m WHERE m.role IN ('user','assistant','tool')
) WHERE body<>'';
