-- Which searches have run for a watch, so that `announce_existing` can
-- announce the cars already listed to a new watch, also when the bot has long
-- been checking the model for another one.
CREATE TABLE watch_first_checks (
    watch_id   INTEGER NOT NULL REFERENCES watches (id) ON DELETE CASCADE,
    -- A search, or `*` for every search of a watch older than this table.
    query_key  TEXT NOT NULL,
    PRIMARY KEY (watch_id, query_key)
) WITHOUT ROWID;

INSERT INTO watch_first_checks (watch_id, query_key) SELECT id, '*' FROM watches;
