-- A failed download or a wish with copies found that somebody has seen and
-- wants no more of. A download that fails again is news again.
ALTER TABLE jobs ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE wishes ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;
-- What failed before there were notifications is no news.
UPDATE jobs SET dismissed = 1 WHERE status = 'failed';
CREATE TRIGGER job_moved_on AFTER UPDATE OF status ON jobs WHEN new.dismissed AND new.status <> old.status
BEGIN UPDATE jobs SET dismissed = 0 WHERE id = new.id; END;

-- Browsers that are sent notifications by web push.
CREATE TABLE push_subscriptions (
    id         INTEGER PRIMARY KEY,
    -- Where its vendor takes what is sent to it.
    endpoint   TEXT NOT NULL UNIQUE,
    -- What the settings call it, as "Safari on iPhone".
    name       TEXT NOT NULL,
    -- The sign-in it last had, by the hash in ui_sessions. It outlives that:
    -- a sign-in lasts a week, and notifications are for whoever is away.
    browser    BLOB NOT NULL,
    -- What it is sent is encrypted to: its public key, and a secret it shares.
    p256dh     BLOB NOT NULL,
    auth       BLOB NOT NULL,
    -- The kinds of notification it is not sent, as a JSON array.
    without    TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now'))
);
CREATE INDEX push_subscriptions_browser ON push_subscriptions (browser);

-- The key that signs what is sent, sealed. A browser takes notifications
-- signed with the key it subscribed to and no other, so it is made once.
CREATE TABLE push_key (
    only_one INTEGER PRIMARY KEY CHECK (only_one = 1),
    sealed   TEXT NOT NULL
);
