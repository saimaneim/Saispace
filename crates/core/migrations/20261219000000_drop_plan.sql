-- The plan (goals and tasks) is gone: drop its tables, search entries and
-- activity rows. Memories are untouched.
DROP TRIGGER IF EXISTS search_tasks_ai;
DROP TRIGGER IF EXISTS search_tasks_au;
DROP TRIGGER IF EXISTS search_tasks_ad;
DELETE FROM search_index WHERE kind = 'task';
DELETE FROM activity_events WHERE entity IN ('task', 'goal');
DROP INDEX IF EXISTS idx_tasks_goal_id;
DROP INDEX IF EXISTS idx_tasks_project_id;
DROP TABLE IF EXISTS tasks;
DROP INDEX IF EXISTS idx_goals_project_id;
DROP TABLE IF EXISTS goals;
