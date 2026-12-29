-- When the bot was removed from a server. Its watches are kept in case the bot
-- is added again, but nothing is looked up for them. NULL while it is a member.
ALTER TABLE guild_settings ADD COLUMN left_at INTEGER;
