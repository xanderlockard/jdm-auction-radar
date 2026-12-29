-- Alerts that still have to be posted. A row is written together with the
-- listing being marked as seen and removed once Discord has the message, so an
-- alert survives a failed delivery and a stop in the middle of a check.
CREATE TABLE pending_alerts (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    watch_id   INTEGER NOT NULL REFERENCES watches (id) ON DELETE CASCADE,
    source     TEXT NOT NULL,
    -- The listing as JSON.
    listing    TEXT NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    queued_at  INTEGER NOT NULL
);

CREATE INDEX pending_alerts_by_source ON pending_alerts (source);
