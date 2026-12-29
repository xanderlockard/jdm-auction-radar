-- When each search last ran. After a long break the bot no longer knows which
-- cars are new, so the search starts over with a silent check.
ALTER TABLE query_seeds ADD COLUMN last_run_at INTEGER NOT NULL DEFAULT 0;
UPDATE query_seeds SET last_run_at = CAST(strftime('%s', 'now') AS INTEGER);
