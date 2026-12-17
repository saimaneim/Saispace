-- The secrets vault is gone: drop its tables and activity rows. The key
-- file next to the database is left alone; delete it by hand if unused.
DELETE FROM activity_events WHERE entity = 'secret';

DROP INDEX IF EXISTS idx_secret_grants_status;
DROP TABLE IF EXISTS secret_grants;
DROP TABLE IF EXISTS secrets;
