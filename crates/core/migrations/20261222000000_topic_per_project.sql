-- A topic belongs to a project, not to its folder name: two projects both
-- called `app` used to overwrite each other's memories. Archived memories
-- keep their topic without owning it, so saving on that topic again creates a
-- visible memory instead of writing into the archived one.
DROP INDEX IF EXISTS idx_memories_topic;

-- A project renamed in the past can hold one topic under both names: the
-- newest memory keeps it.
UPDATE memories SET topic_key = ''
WHERE topic_key <> '' AND superseded_by IS NULL AND EXISTS (
    SELECT 1 FROM memories n
    WHERE n.superseded_by IS NULL
      AND n.topic_key = memories.topic_key
      AND n.project_id IS memories.project_id
      AND (n.project_id IS NOT NULL OR n.project_name = memories.project_name)
      AND (n.updated_at, n.id) > (memories.updated_at, memories.id)
);

CREATE UNIQUE INDEX idx_memories_topic
    ON memories(IIF(project_id IS NULL, 'name:' || project_name, hex(project_id)), topic_key)
    WHERE topic_key <> '' AND superseded_by IS NULL;

-- Deleting a project turns its memories into orphans under its name; a topic
-- another orphan of that name already owns must not block the delete.
CREATE TRIGGER projects_release_topics BEFORE DELETE ON projects BEGIN
    UPDATE memories SET topic_key = ''
    WHERE project_id = old.id AND topic_key <> '' AND superseded_by IS NULL
      AND EXISTS (
          SELECT 1 FROM memories o
          WHERE o.project_id IS NULL AND o.superseded_by IS NULL
            AND o.project_name = memories.project_name
            AND o.topic_key = memories.topic_key
      );
END;

-- Deleting a memory brings back the ones it had replaced, without a topic: by
-- now another memory may own it.
CREATE TRIGGER memories_release_absorbed BEFORE DELETE ON memories BEGIN
    UPDATE memories SET topic_key = '', superseded_at = NULL WHERE superseded_by = old.id;
END;
