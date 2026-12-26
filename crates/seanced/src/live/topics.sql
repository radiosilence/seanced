-- What each write is about, told as it is made (see `live.rs`). These belong to a connection and not to the database, so
-- they are made anew for each and need no migration.

CREATE TEMP TRIGGER job_added AFTER INSERT ON jobs BEGIN SELECT tell('jobs'); END;
CREATE TEMP TRIGGER job_removed AFTER DELETE ON jobs BEGIN SELECT tell('jobs'), tell('job', old.id); END;
CREATE TEMP TRIGGER job_changed AFTER UPDATE ON jobs BEGIN SELECT tell('job', new.id); END;
-- A job is listed by its status.
CREATE TEMP TRIGGER job_moved AFTER UPDATE OF status ON jobs WHEN new.status <> old.status
BEGIN SELECT tell('jobs'); END;

CREATE TEMP TRIGGER job_file_added AFTER INSERT ON job_files BEGIN SELECT tell('job', new.job_id); END;
CREATE TEMP TRIGGER job_file_removed AFTER DELETE ON job_files BEGIN SELECT tell('job', old.job_id); END;
CREATE TEMP TRIGGER job_file_changed AFTER UPDATE ON job_files BEGIN SELECT tell('job', new.job_id); END;

CREATE TEMP TRIGGER job_event_added AFTER INSERT ON job_events
BEGIN SELECT tell('outcomes'), tell('job', new.job_id); END;

CREATE TEMP TRIGGER upload_added AFTER INSERT ON uploads BEGIN SELECT tell('sent'); END;

CREATE TEMP TRIGGER message_added AFTER INSERT ON messages
BEGIN SELECT tell('messages'), tell('messages with', new.peer); END;
CREATE TEMP TRIGGER message_changed AFTER UPDATE ON messages BEGIN SELECT tell('messages'); END;

CREATE TEMP TRIGGER buddy_added AFTER INSERT ON buddies BEGIN SELECT tell('buddies'); END;
CREATE TEMP TRIGGER buddy_removed AFTER DELETE ON buddies BEGIN SELECT tell('buddies'); END;
CREATE TEMP TRIGGER buddy_changed AFTER UPDATE ON buddies BEGIN SELECT tell('buddies'); END;

CREATE TEMP TRIGGER wish_added AFTER INSERT ON wishes BEGIN SELECT tell('wishes'); END;
CREATE TEMP TRIGGER wish_removed AFTER DELETE ON wishes BEGIN SELECT tell('wishes'); END;
CREATE TEMP TRIGGER wish_changed AFTER UPDATE ON wishes BEGIN SELECT tell('wishes'); END;

CREATE TEMP TRIGGER interest_added AFTER INSERT ON interests BEGIN SELECT tell('interests'); END;
CREATE TEMP TRIGGER interest_removed AFTER DELETE ON interests BEGIN SELECT tell('interests'); END;

CREATE TEMP TRIGGER search_added AFTER INSERT ON search_tabs BEGIN SELECT tell('searches'); END;
CREATE TEMP TRIGGER search_removed AFTER DELETE ON search_tabs BEGIN SELECT tell('searches'); END;
CREATE TEMP TRIGGER search_changed AFTER UPDATE ON search_tabs
BEGIN SELECT tell('searches'), tell('search', new.id); END;

CREATE TEMP TRIGGER push_added AFTER INSERT ON push_subscriptions BEGIN SELECT tell('push'); END;
CREATE TEMP TRIGGER push_removed AFTER DELETE ON push_subscriptions BEGIN SELECT tell('push'); END;
CREATE TEMP TRIGGER push_changed AFTER UPDATE ON push_subscriptions BEGIN SELECT tell('push'); END;
