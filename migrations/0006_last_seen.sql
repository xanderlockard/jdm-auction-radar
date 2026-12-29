-- When a listing was last on a page the bot read. Forgetting old listings goes
-- by this, so a car that is still for sale is never forgotten.
ALTER TABLE seen_listings ADD COLUMN last_seen_at INTEGER NOT NULL DEFAULT 0;
UPDATE seen_listings SET last_seen_at = CAST(strftime('%s', 'now') AS INTEGER);
