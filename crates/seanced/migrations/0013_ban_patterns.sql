-- Patterns a username is matched against, banning every user whose name
-- matches, for bots whose names follow a scheme. Per account, as bans are.
CREATE TABLE ban_patterns (
    account    TEXT NOT NULL,
    pattern    TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')),
    PRIMARY KEY (account, pattern)
) WITHOUT ROWID;
