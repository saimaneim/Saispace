-- Rules that came with a repository (`sai sync import`). They hold in that
-- project only: whoever can push to it must not write the rules of every other.
CREATE TABLE shared_tech_rules (
    id BLOB PRIMARY KEY NOT NULL,
    project_id BLOB NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    technology TEXT NOT NULL,
    version_req TEXT NOT NULL DEFAULT '',
    rule TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (project_id, technology, version_req)
);

CREATE TRIGGER search_shared_tech_rules_ai AFTER INSERT ON shared_tech_rules BEGIN
    INSERT INTO search_index (kind, ref_id, project_id, title, body)
    VALUES ('tech_rule', new.id, new.project_id, trim(new.technology || ' ' || new.version_req), new.rule);
END;

CREATE TRIGGER search_shared_tech_rules_au AFTER UPDATE OF rule ON shared_tech_rules BEGIN
    UPDATE search_index SET body = new.rule WHERE kind = 'tech_rule' AND ref_id = old.id;
END;

CREATE TRIGGER search_shared_tech_rules_ad AFTER DELETE ON shared_tech_rules BEGIN
    DELETE FROM search_index WHERE kind = 'tech_rule' AND ref_id = old.id;
END;
