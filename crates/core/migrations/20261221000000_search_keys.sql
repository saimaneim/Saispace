-- Search v2: index each memory's topic key as its own column so a label
-- such as `pat-correlation-id` is searchable even when the text never
-- says it.
DROP TABLE IF EXISTS search_index;

CREATE VIRTUAL TABLE search_index USING fts5(
    kind UNINDEXED,
    ref_id UNINDEXED,
    project_id UNINDEXED,
    title,
    body,
    keys,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

INSERT INTO search_index (kind, ref_id, project_id, title, body)
SELECT 'project', id, id, name, context_notes FROM projects;

INSERT INTO search_index (kind, ref_id, project_id, title, body)
SELECT 'tech_rule', id, NULL,
       CASE WHEN version_req = '' THEN technology ELSE technology || ' ' || version_req END,
       rule
FROM tech_rules;

INSERT INTO search_index (kind, ref_id, project_id, title, body, keys)
SELECT 'memory', id, project_id, title, content, COALESCE(topic_key, '') FROM memories;

DROP TRIGGER IF EXISTS search_memories_ai;
DROP TRIGGER IF EXISTS search_memories_au;

CREATE TRIGGER search_memories_ai AFTER INSERT ON memories BEGIN
    INSERT INTO search_index (kind, ref_id, project_id, title, body, keys)
    VALUES ('memory', new.id, new.project_id, new.title, new.content, COALESCE(new.topic_key, ''));
END;

CREATE TRIGGER search_memories_au AFTER UPDATE OF title, content, project_id, topic_key ON memories BEGIN
    DELETE FROM search_index WHERE kind = 'memory' AND ref_id = old.id;
    INSERT INTO search_index (kind, ref_id, project_id, title, body, keys)
    VALUES ('memory', new.id, new.project_id, new.title, new.content, COALESCE(new.topic_key, ''));
END;
