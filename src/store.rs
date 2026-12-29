//! SQLite persistence: servers, watches, the memory of listings already
//! announced, and what happened on the last visit to each site.
//!
//! Everything here is plain SQL through sqlx's runtime API, checked by tests
//! against an in-memory database.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

use crate::domain::{Listing, SourceKind};

/// A database problem, with the operation that caused it.
#[derive(Debug, thiserror::Error)]
#[error("{operation}: {message}")]
pub struct StoreError {
    operation: &'static str,
    message: String,
}

impl StoreError {
    fn new(operation: &'static str, err: impl std::fmt::Display) -> Self {
        Self {
            operation,
            message: err.to_string(),
        }
    }
}

/// Limits a watch applies on top of make and model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Filters {
    pub min_year: Option<i16>,
    pub max_year: Option<i16>,
    pub max_price_jpy: Option<u64>,
    pub max_mileage_km: Option<u32>,
}

/// What one server wants alerts to look like by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuildSettings {
    pub guild_id: u64,
    pub alert_channel_id: Option<u64>,
    pub default_role_id: Option<u64>,
    pub default_message: Option<String>,
}

/// A car one server wants to hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub id: i64,
    pub guild_id: u64,
    /// Catalogue identifiers.
    pub make_id: String,
    pub model_id: String,
    /// Names as shown in Discord.
    pub make_name: String,
    pub model_name: String,
    /// Role to ping, and message to send; `None` means "use the server default".
    pub role_id: Option<u64>,
    pub message: Option<String>,
    pub filters: Filters,
    pub enabled: bool,
    pub created_by: u64,
    pub created_at: DateTime<Utc>,
    pub last_match_at: Option<DateTime<Utc>>,
    pub match_count: u32,
}

impl Watch {
    /// `Toyota Supra`, or `All Toyota models`, used in lists and alerts.
    #[must_use]
    pub fn label(&self) -> String {
        if self.model_id == crate::matching::ANY_MODEL {
            format!("All {} models", self.make_name)
        } else {
            format!("{} {}", self.make_name, self.model_name)
        }
    }

    /// The model on its own (`Supra`, or `All models`), for lists that group
    /// watches by make.
    #[must_use]
    pub fn model_label(&self) -> &str {
        if self.model_id == crate::matching::ANY_MODEL {
            EVERY_MODEL
        } else {
            &self.model_name
        }
    }
}

/// What a watch on every model of a make is called in lists.
const EVERY_MODEL: &str = "All models";

/// A new watch before it has an ID.
#[derive(Debug, Clone)]
pub struct NewWatch {
    pub guild_id: u64,
    pub make_id: String,
    pub model_id: String,
    pub make_name: String,
    pub model_name: String,
    pub role_id: Option<u64>,
    pub message: Option<String>,
    pub filters: Filters,
    pub created_by: u64,
}

/// What the last visit to a site looked like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHealth {
    pub source: SourceKind,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    pub last_listing_count: Option<u32>,
}

/// An alert that still has to be posted.
#[derive(Debug, Clone)]
pub struct PendingAlert {
    pub id: i64,
    pub watch_id: i64,
    pub listing: Listing,
    /// How often posting it has failed so far.
    pub attempts: u32,
}

/// The outcome of one visit to a site, for the health record.
#[derive(Debug)]
pub enum ScanOutcome {
    Success { listings: u32 },
    Failure { error: String },
}

/// An open database.
#[derive(Debug, Clone)]
pub struct Store {
    pool: sqlx::SqlitePool,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and brings its
    /// tables up to date.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or database cannot be created, or a
    /// migration fails.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                StoreError::new(
                    "creating the data folder",
                    format!("{}: {err}", parent.display()),
                )
            })?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(10));
        Self::connect(options).await
    }

    /// An empty database in memory, for tests.
    ///
    /// # Errors
    ///
    /// Only fails if a migration fails.
    pub async fn open_in_memory() -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(":memory:")
            .foreign_keys(true);
        Self::connect(options).await
    }

    async fn connect(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        // One connection keeps SQLite's single writer simple; the bot's
        // database work is small and short.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|err| StoreError::new("opening the database", err))?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|err| StoreError::new("updating the database schema", err))?;
        Ok(Self { pool })
    }

    /// Settings of a server, filled with defaults when the server is new.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn guild_settings(&self, guild_id: u64) -> Result<GuildSettings, StoreError> {
        let row = sqlx::query(
            "SELECT alert_channel_id, default_role_id, default_message FROM guild_settings WHERE guild_id = ?",
        )
        .bind(snowflake(guild_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| StoreError::new("reading server settings", err))?;
        let Some(row) = row else {
            return Ok(GuildSettings {
                guild_id,
                alert_channel_id: None,
                default_role_id: None,
                default_message: None,
            });
        };
        Ok(GuildSettings {
            guild_id,
            alert_channel_id: row
                .try_get::<Option<i64>, _>(0)
                .ok()
                .flatten()
                .and_then(desnowflake),
            default_role_id: row
                .try_get::<Option<i64>, _>(1)
                .ok()
                .flatten()
                .and_then(desnowflake),
            default_message: row.try_get::<Option<String>, _>(2).ok().flatten(),
        })
    }

    /// Changes one setting of a server.
    ///
    /// # Errors
    ///
    /// Returns an error when the setting cannot be written.
    pub async fn set_guild_setting(
        &self,
        guild_id: u64,
        setting: GuildSetting<'_>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().timestamp();
        let value: Option<SettingValue> = match setting {
            GuildSetting::AlertChannel(id) => id.map(SettingValue::Id),
            GuildSetting::DefaultRole(id) => id.map(SettingValue::Id),
            GuildSetting::DefaultMessage(text) => {
                text.map(|text| SettingValue::Text(text.to_string()))
            }
        };
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|err| StoreError::new("saving a server setting", err))?;
        sqlx::query("INSERT INTO guild_settings (guild_id, updated_at) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(snowflake(guild_id))
            .bind(now)
            .execute(&mut *connection)
            .await
            .map_err(|err| StoreError::new("saving a server setting", err))?;
        // One statement per setting keeps the SQL static.
        let saved = match (setting, value) {
            (GuildSetting::AlertChannel(_), Some(SettingValue::Id(id))) => {
                sqlx::query("UPDATE guild_settings SET alert_channel_id = ?, updated_at = ? WHERE guild_id = ?")
                    .bind(snowflake(id))
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            (GuildSetting::AlertChannel(_), None) => {
                sqlx::query("UPDATE guild_settings SET alert_channel_id = NULL, updated_at = ? WHERE guild_id = ?")
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            (GuildSetting::DefaultRole(_), Some(SettingValue::Id(id))) => {
                sqlx::query("UPDATE guild_settings SET default_role_id = ?, updated_at = ? WHERE guild_id = ?")
                    .bind(snowflake(id))
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            (GuildSetting::DefaultRole(_), None) => {
                sqlx::query("UPDATE guild_settings SET default_role_id = NULL, updated_at = ? WHERE guild_id = ?")
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            (GuildSetting::DefaultMessage(_), Some(SettingValue::Text(text))) => {
                sqlx::query("UPDATE guild_settings SET default_message = ?, updated_at = ? WHERE guild_id = ?")
                    .bind(text)
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            (GuildSetting::DefaultMessage(_), None) => {
                sqlx::query("UPDATE guild_settings SET default_message = NULL, updated_at = ? WHERE guild_id = ?")
                    .bind(now)
                    .bind(snowflake(guild_id))
                    .execute(&mut *connection)
                    .await
            }
            // Each setting kind produces a matching value kind above.
            _ => unreachable!("setting and value kinds always match"),
        };
        saved
            .map(|_| ())
            .map_err(|err| StoreError::new("saving a server setting", err))
    }

    /// Adds a watch and returns it with its ID.
    ///
    /// # Errors
    ///
    /// Returns an error when the watch cannot be written.
    pub async fn create_watch(&self, draft: &NewWatch) -> Result<Watch, StoreError> {
        let now = Utc::now();
        let id = {
            let mut connection = self
                .pool
                .acquire()
                .await
                .map_err(|err| StoreError::new("saving the watch", err))?;
            // A watch belongs to a server, so make sure the server has a row.
            sqlx::query(
                "INSERT OR IGNORE INTO guild_settings (guild_id, updated_at) VALUES (?, ?)",
            )
            .bind(snowflake(draft.guild_id))
            .bind(now.timestamp())
            .execute(&mut *connection)
            .await
            .map_err(|err| StoreError::new("saving the watch", err))?;
            let row = sqlx::query(
                "INSERT INTO watches (guild_id, make_id, make_name, model_id, model_name, role_id, message,
                                      min_year, max_year, max_price_jpy, max_mileage_km, enabled, created_by, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)
                 RETURNING id",
            )
            .bind(snowflake(draft.guild_id))
            .bind(&draft.make_id)
            .bind(&draft.make_name)
            .bind(&draft.model_id)
            .bind(&draft.model_name)
            .bind(draft.role_id.map(snowflake))
            .bind(&draft.message)
            .bind(draft.filters.min_year.map(i64::from))
            .bind(draft.filters.max_year.map(i64::from))
            .bind(draft.filters.max_price_jpy.map(|price| price as i64))
            .bind(draft.filters.max_mileage_km.map(i64::from))
            .bind(snowflake(draft.created_by))
            .bind(now.timestamp())
            .fetch_one(&mut *connection)
            .await
            .map_err(|err| StoreError::new("saving the watch", err))?;
            row.try_get::<i64, _>(0)
                .map_err(|err| StoreError::new("saving the watch", err))?
        };
        self.watch(id)
            .await?
            .ok_or_else(|| StoreError::new("saving the watch", "the watch could not be read back"))
    }

    /// One watch.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn watch(&self, id: i64) -> Result<Option<Watch>, StoreError> {
        let row = sqlx::query(
            "SELECT id, guild_id, make_id, make_name, model_id, model_name, role_id, message,
                    min_year, max_year, max_price_jpy, max_mileage_km, enabled, created_by, created_at, last_match_at, match_count
             FROM watches WHERE id = ?",
        )
        .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| StoreError::new("reading a watch", err))?;
        row.map(|row| watch_from_row(&row)).transpose()
    }

    /// Every watch of one server, newest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn watches_for_guild(&self, guild_id: u64) -> Result<Vec<Watch>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, guild_id, make_id, make_name, model_id, model_name, role_id, message,
                    min_year, max_year, max_price_jpy, max_mileage_km, enabled, created_by, created_at, last_match_at, match_count
             FROM watches WHERE guild_id = ? ORDER BY id",
        )
        .bind(snowflake(guild_id))
            .fetch_all(&self.pool)
            .await
            .map_err(|err| StoreError::new("reading watches", err))?;
        rows.iter().map(watch_from_row).collect()
    }

    /// Every enabled watch, across all servers.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn enabled_watches(&self) -> Result<Vec<Watch>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, guild_id, make_id, make_name, model_id, model_name, role_id, message,
                    min_year, max_year, max_price_jpy, max_mileage_km, enabled, created_by, created_at, last_match_at, match_count
             FROM watches WHERE enabled = 1 ORDER BY id",
        )
        .fetch_all(&self.pool)
            .await
            .map_err(|err| StoreError::new("reading watches", err))?;
        rows.iter().map(watch_from_row).collect()
    }

    /// The servers the database knows: every server that has settings or a
    /// watch, each once, by ID.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn servers(&self) -> Result<Vec<u64>, StoreError> {
        let rows = sqlx::query("SELECT guild_id FROM guild_settings ORDER BY guild_id")
            .fetch_all(&self.pool)
            .await
            .map_err(|err| StoreError::new("reading servers", err))?;
        let ids: Result<Vec<i64>, sqlx::Error> =
            rows.iter().map(|row| row.try_get::<i64, _>(0)).collect();
        let ids = ids.map_err(|err| StoreError::new("reading servers", err))?;
        Ok(ids.into_iter().filter_map(desnowflake).collect())
    }

    /// Pauses or resumes a watch. Returns `false` when the watch does not
    /// belong to that server.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn set_watch_enabled(
        &self,
        id: i64,
        guild_id: u64,
        enabled: bool,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query("UPDATE watches SET enabled = ? WHERE id = ? AND guild_id = ?")
            .bind(enabled)
            .bind(id)
            .bind(snowflake(guild_id))
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("updating a watch", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Deletes a watch. Returns `false` when the watch does not belong to that
    /// server.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn delete_watch(&self, id: i64, guild_id: u64) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM watches WHERE id = ? AND guild_id = ?")
            .bind(id)
            .bind(snowflake(guild_id))
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("deleting a watch", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Replaces a watch's limits with the given ones (fields left out in the
    /// command clear the limit). Returns `false` when the watch does not
    /// belong to that server.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn set_watch_filters(
        &self,
        id: i64,
        guild_id: u64,
        filters: &Filters,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE watches SET min_year = ?, max_year = ?, max_price_jpy = ?, max_mileage_km = ? WHERE id = ? AND guild_id = ?",
        )
        .bind(filters.min_year.map(i64::from))
        .bind(filters.max_year.map(i64::from))
        .bind(filters.max_price_jpy.map(|price| price as i64))
        .bind(filters.max_mileage_km.map(i64::from))
        .bind(id)
        .bind(snowflake(guild_id))
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::new("updating a watch", err))?;
        Ok(result.rows_affected() > 0)
    }

    /// Pauses or resumes every watch of one make, or of every make, in a
    /// server. Returns how many watches that are.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn set_watches_enabled(
        &self,
        guild_id: u64,
        make_id: Option<&str>,
        enabled: bool,
    ) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "UPDATE watches SET enabled = ? WHERE guild_id = ? AND (? IS NULL OR make_id = ?)",
        )
        .bind(enabled)
        .bind(snowflake(guild_id))
        .bind(make_id)
        .bind(make_id)
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::new("updating watches", err))?;
        Ok(result.rows_affected())
    }

    /// Deletes every watch of one make, or of every make, in a server. Returns
    /// how many watches that are.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn delete_watches(
        &self,
        guild_id: u64,
        make_id: Option<&str>,
    ) -> Result<u64, StoreError> {
        let result =
            sqlx::query("DELETE FROM watches WHERE guild_id = ? AND (? IS NULL OR make_id = ?)")
                .bind(snowflake(guild_id))
                .bind(make_id)
                .bind(make_id)
                .execute(&self.pool)
                .await
                .map_err(|err| StoreError::new("deleting watches", err))?;
        Ok(result.rows_affected())
    }

    /// Sets limits on every watch of one make, or of every make, in a server.
    /// A limit left out keeps each watch's own value; with `clear`, every
    /// limit is removed from the watches first. Returns how many watches that
    /// are.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn limit_watches(
        &self,
        guild_id: u64,
        make_id: Option<&str>,
        clear: bool,
        filters: &Filters,
    ) -> Result<u64, StoreError> {
        let mut touched = 0;
        if clear {
            let result = sqlx::query(
                "UPDATE watches SET min_year = NULL, max_year = NULL, max_price_jpy = NULL, max_mileage_km = NULL \
                 WHERE guild_id = ? AND (? IS NULL OR make_id = ?)",
            )
            .bind(snowflake(guild_id))
            .bind(make_id)
            .bind(make_id)
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("limiting watches", err))?;
            touched = result.rows_affected();
        }
        let result = sqlx::query(
            "UPDATE watches SET min_year = COALESCE(?, min_year), max_year = COALESCE(?, max_year), \
             max_price_jpy = COALESCE(?, max_price_jpy), max_mileage_km = COALESCE(?, max_mileage_km) \
             WHERE guild_id = ? AND (? IS NULL OR make_id = ?)",
        )
        .bind(filters.min_year.map(i64::from))
        .bind(filters.max_year.map(i64::from))
        .bind(filters.max_price_jpy.map(|price| price as i64))
        .bind(filters.max_mileage_km.map(i64::from))
        .bind(snowflake(guild_id))
        .bind(make_id)
        .bind(make_id)
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::new("limiting watches", err))?;
        Ok(result.rows_affected().max(touched))
    }

    /// Notes that the given watches matched a listing at `at`.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn record_matches(
        &self,
        watch_ids: &[i64],
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        for id in watch_ids {
            sqlx::query(
                "UPDATE watches SET last_match_at = ?, match_count = match_count + 1 WHERE id = ?",
            )
            .bind(at.timestamp())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("recording a match", err))?;
        }
        Ok(())
    }

    /// Remembers listings as seen and returns the ones that had not been seen
    /// before, in the order given.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn remember_listings(
        &self,
        source: SourceKind,
        listing_ids: &[String],
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        self.remember_and_queue(source, listing_ids, now, |_| Vec::new())
            .await
    }

    /// Remembers listings like [`Store::remember_listings`], and in the same
    /// transaction queues the alerts `alerts` asks for, given the listings that
    /// are new. Either both are saved or neither is, so a listing is never
    /// marked as seen while its alert is lost.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn remember_and_queue(
        &self,
        source: SourceKind,
        listing_ids: &[String],
        now: DateTime<Utc>,
        alerts: impl FnOnce(&[String]) -> Vec<(i64, Listing)> + Send,
    ) -> Result<Vec<String>, StoreError> {
        let failed = |err: sqlx::Error| StoreError::new("remembering a listing", err);
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        let mut fresh = Vec::new();
        for id in listing_ids {
            let result = sqlx::query(
                "INSERT INTO seen_listings (source, listing_id, first_seen_at) VALUES (?, ?, ?)
                 ON CONFLICT (source, listing_id) DO NOTHING",
            )
            .bind(source.key())
            .bind(id)
            .bind(now.timestamp())
            .execute(&mut *transaction)
            .await
            .map_err(failed)?;
            if result.rows_affected() > 0 {
                fresh.push(id.clone());
            }
        }
        for (watch_id, listing) in alerts(&fresh) {
            let listing = serde_json::to_string(&listing)
                .map_err(|err| StoreError::new("queueing an alert", err))?;
            // The watch may have been deleted while the site was being read.
            sqlx::query(
                "INSERT INTO pending_alerts (watch_id, source, listing, queued_at)
                 SELECT id, ?, ?, ? FROM watches WHERE id = ?",
            )
            .bind(source.key())
            .bind(listing)
            .bind(now.timestamp())
            .bind(watch_id)
            .execute(&mut *transaction)
            .await
            .map_err(|err| StoreError::new("queueing an alert", err))?;
        }
        transaction.commit().await.map_err(failed)?;
        Ok(fresh)
    }

    /// The alerts for one site's listings that still have to be posted, oldest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn pending_alerts(
        &self,
        source: SourceKind,
    ) -> Result<Vec<PendingAlert>, StoreError> {
        let failed = |err: sqlx::Error| StoreError::new("reading the queued alerts", err);
        let rows = sqlx::query(
            "SELECT id, watch_id, listing, attempts FROM pending_alerts WHERE source = ? ORDER BY id",
        )
        .bind(source.key())
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                let listing: String = row.try_get(2).map_err(failed)?;
                Ok(PendingAlert {
                    id: row.try_get(0).map_err(failed)?,
                    watch_id: row.try_get(1).map_err(failed)?,
                    listing: serde_json::from_str(&listing)
                        .map_err(|err| StoreError::new("reading the queued alerts", err))?,
                    attempts: row.try_get(3).map_err(failed)?,
                })
            })
            .collect()
    }

    /// Takes an alert off the queue: it was posted, or never can be.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn drop_pending_alert(&self, id: i64) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM pending_alerts WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("removing a queued alert", err))?;
        Ok(())
    }

    /// Notes that posting an alert failed, and leaves it on the queue.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn pending_alert_failed(&self, id: i64) -> Result<(), StoreError> {
        sqlx::query("UPDATE pending_alerts SET attempts = attempts + 1 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("updating a queued alert", err))?;
        Ok(())
    }

    /// Forgets listings first seen before `cutoff`.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn prune_seen_listings(&self, cutoff: DateTime<Utc>) -> Result<u64, StoreError> {
        let result = sqlx::query("DELETE FROM seen_listings WHERE first_seen_at < ?")
            .bind(cutoff.timestamp())
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("forgetting old listings", err))?;
        Ok(result.rows_affected())
    }

    /// Whether a search has been run before. The first run of a search only
    /// notes what is listed; later runs announce what is new.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn is_search_seeded(&self, query_key: &str) -> Result<bool, StoreError> {
        let row = sqlx::query("SELECT 1 FROM query_seeds WHERE query_key = ?")
            .bind(query_key)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| StoreError::new("reading search history", err))?;
        Ok(row.is_some())
    }

    /// Marks a search as run.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn mark_search_seeded(
        &self,
        query_key: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT OR IGNORE INTO query_seeds (query_key, seeded_at) VALUES (?, ?)")
            .bind(query_key)
            .bind(now.timestamp())
            .execute(&self.pool)
            .await
            .map_err(|err| StoreError::new("recording a search", err))?;
        Ok(())
    }

    /// Records how a visit to a site went.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be written.
    pub async fn record_scan(
        &self,
        source: SourceKind,
        outcome: &ScanOutcome,
        at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let (stamp, error, listings, failed) = match outcome {
            ScanOutcome::Success { listings } => (
                Some(at.timestamp()),
                None,
                Some(i64::from(*listings)),
                0_i64,
            ),
            ScanOutcome::Failure { error } => (None, Some(error.as_str()), None, 1_i64),
        };
        // The inserted row holds 0 or 1 failures; on a later visit the stored
        // count is kept and raised by one when this visit failed too.
        sqlx::query(
            "INSERT INTO source_health (source, last_attempt_at, last_success_at, consecutive_failures, last_error, last_listing_count)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (source) DO UPDATE SET
               last_attempt_at = excluded.last_attempt_at,
               last_success_at = COALESCE(excluded.last_success_at, source_health.last_success_at),
               consecutive_failures = CASE WHEN excluded.consecutive_failures = 0 THEN 0
                                         ELSE source_health.consecutive_failures + 1 END,
               last_error = excluded.last_error,
               last_listing_count = excluded.last_listing_count",
        )
        .bind(source.key())
        .bind(at.timestamp())
        .bind(stamp)
        .bind(failed)
        .bind(error)
        .bind(listings)
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::new("recording a site visit", err))?;
        Ok(())
    }

    /// The health record of every source that has been visited.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be read.
    pub async fn source_health(&self) -> Result<Vec<SourceHealth>, StoreError> {
        let rows = sqlx::query(
            "SELECT source, last_attempt_at, last_success_at, consecutive_failures, last_error, last_listing_count
             FROM source_health ORDER BY source",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|err| StoreError::new("reading site health", err))?;
        let mut health = Vec::new();
        for row in rows {
            let Some(source) =
                SourceKind::from_key(&row.try_get::<String, _>(0).unwrap_or_default())
            else {
                continue;
            };
            let stamp = |index: usize| -> Option<DateTime<Utc>> {
                row.try_get::<Option<i64>, _>(index)
                    .ok()
                    .flatten()
                    .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
            };
            health.push(SourceHealth {
                source,
                last_attempt_at: stamp(1),
                last_success_at: stamp(2),
                consecutive_failures: row.try_get::<i64, _>(3).unwrap_or(0).max(0) as u32,
                last_error: row.try_get::<Option<String>, _>(4).ok().flatten(),
                last_listing_count: row
                    .try_get::<Option<i64>, _>(5)
                    .ok()
                    .flatten()
                    .and_then(|n| u32::try_from(n).ok()),
            });
        }
        Ok(health)
    }
}

/// A server setting to change.
#[derive(Debug, Clone)]
pub enum GuildSetting<'a> {
    AlertChannel(Option<u64>),
    DefaultRole(Option<u64>),
    DefaultMessage(Option<&'a str>),
}

enum SettingValue {
    Id(u64),
    Text(String),
}
fn watch_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Watch, StoreError> {
    let read = |column: &str| -> Result<Option<i64>, StoreError> {
        row.try_get::<Option<i64>, _>(column)
            .map_err(|err| StoreError::new("reading a watch", err))
    };
    let text = |column: &str| -> Result<String, StoreError> {
        row.try_get::<String, _>(column)
            .map_err(|err| StoreError::new("reading a watch", err))
    };
    let stamp = |column: &str| -> Result<Option<DateTime<Utc>>, StoreError> {
        Ok(read(column)?.and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0)))
    };
    let year = |column: &str| -> Result<Option<i16>, StoreError> {
        Ok(read(column)?.and_then(|year| i16::try_from(year).ok()))
    };
    Ok(Watch {
        id: read("id")?.unwrap_or_default(),
        guild_id: read("guild_id")?.and_then(desnowflake).unwrap_or_default(),
        make_id: text("make_id")?,
        model_id: text("model_id")?,
        make_name: text("make_name")?,
        model_name: text("model_name")?,
        role_id: read("role_id")?.and_then(desnowflake),
        message: row
            .try_get::<Option<String>, _>("message")
            .map_err(|err| StoreError::new("reading a watch", err))?,
        filters: Filters {
            min_year: year("min_year")?,
            max_year: year("max_year")?,
            max_price_jpy: read("max_price_jpy")?.and_then(|price| u64::try_from(price).ok()),
            max_mileage_km: read("max_mileage_km")?.and_then(|km| u32::try_from(km).ok()),
        },
        enabled: row
            .try_get::<bool, _>("enabled")
            .map_err(|err| StoreError::new("reading a watch", err))?,
        created_by: read("created_by")?
            .and_then(desnowflake)
            .unwrap_or_default(),
        created_at: stamp("created_at")?.unwrap_or_else(Utc::now),
        last_match_at: stamp("last_match_at")?,
        match_count: read("match_count")?
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
    })
}

fn snowflake(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn desnowflake(id: i64) -> Option<u64> {
    u64::try_from(id).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> Store {
        Store::open_in_memory().await.expect("database")
    }

    fn draft(guild_id: u64, make_id: &str, model_id: &str) -> NewWatch {
        NewWatch {
            guild_id,
            make_id: make_id.into(),
            model_id: model_id.into(),
            make_name: "Toyota".into(),
            model_name: "Supra".into(),
            role_id: None,
            message: None,
            filters: Filters::default(),
            created_by: 10,
        }
    }

    #[tokio::test]
    async fn a_server_starts_with_default_settings_and_keeps_what_is_set() {
        let store = store().await;
        let settings = store.guild_settings(1).await.expect("settings");
        assert_eq!(
            settings,
            GuildSettings {
                guild_id: 1,
                alert_channel_id: None,
                default_role_id: None,
                default_message: None
            }
        );

        store
            .set_guild_setting(1, GuildSetting::AlertChannel(Some(111)))
            .await
            .unwrap();
        store
            .set_guild_setting(1, GuildSetting::DefaultRole(Some(222)))
            .await
            .unwrap();
        store
            .set_guild_setting(1, GuildSetting::DefaultMessage(Some("Look!")))
            .await
            .unwrap();
        let settings = store.guild_settings(1).await.expect("settings");
        assert_eq!(settings.alert_channel_id, Some(111));
        assert_eq!(settings.default_role_id, Some(222));
        assert_eq!(settings.default_message.as_deref(), Some("Look!"));

        // Clearing one setting leaves the others alone; other servers are untouched.
        store
            .set_guild_setting(1, GuildSetting::DefaultRole(None))
            .await
            .unwrap();
        let settings = store.guild_settings(1).await.expect("settings");
        assert_eq!(settings.default_role_id, None);
        assert_eq!(settings.alert_channel_id, Some(111));
        assert_eq!(
            store.guild_settings(2).await.unwrap().alert_channel_id,
            None
        );
    }

    #[tokio::test]
    async fn watches_are_saved_with_all_their_limits_and_read_back() {
        let store = store().await;
        let mut new = draft(1, "toyota", "supra");
        new.role_id = Some(99);
        new.message = Some("Supra time".into());
        new.filters = Filters {
            min_year: Some(1993),
            max_year: Some(2002),
            max_price_jpy: Some(3_000_000),
            max_mileage_km: Some(100_000),
        };
        let watch = store.create_watch(&new).await.expect("saved");
        assert_eq!(watch.id, 1);
        assert!(watch.enabled);
        assert_eq!(watch.label(), "Toyota Supra");
        assert_eq!(watch.role_id, Some(99));
        assert_eq!(watch.filters.max_price_jpy, Some(3_000_000));
        assert_eq!(watch.filters.min_year, Some(1993));
        assert_eq!(watch.match_count, 0);

        let second = store
            .create_watch(&draft(1, "nissan", "skyline"))
            .await
            .expect("saved");
        let other_server = store
            .create_watch(&draft(2, "mazda", "rx-7"))
            .await
            .expect("saved");
        let mine: Vec<i64> = store
            .watches_for_guild(1)
            .await
            .unwrap()
            .into_iter()
            .map(|watch| watch.id)
            .collect();
        assert_eq!(mine, [watch.id, second.id]);

        assert!(store.set_watch_enabled(second.id, 1, false).await.unwrap());
        assert!(
            !store.set_watch_enabled(second.id, 2, true).await.unwrap(),
            "another server cannot change it"
        );
        assert_eq!(store.enabled_watches().await.unwrap().len(), 2);

        store
            .record_matches(&[watch.id, watch.id], Utc::now())
            .await
            .unwrap();
        let watch = store.watch(watch.id).await.unwrap().unwrap();
        assert_eq!(watch.match_count, 2);
        assert!(watch.last_match_at.is_some());

        // Limits can be replaced later; a watch of another server cannot be changed.
        let strict = Filters {
            max_price_jpy: Some(1),
            ..Filters::default()
        };
        assert!(store.set_watch_filters(watch.id, 1, &strict).await.unwrap());
        assert!(
            !store
                .set_watch_filters(second.id, 2, &strict)
                .await
                .unwrap()
        );
        let watch = store.watch(watch.id).await.unwrap().unwrap();
        assert_eq!(watch.filters, strict, "limits left out are cleared");

        assert!(!store.delete_watch(other_server.id, 1).await.unwrap());
        assert!(store.delete_watch(other_server.id, 2).await.unwrap());
        assert!(store.watch(other_server.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn listings_are_announced_only_the_first_time_they_are_seen() {
        let store = store().await;
        let now = Utc::now();
        let fresh = store
            .remember_listings(SourceKind::CarSensor, &["a".into(), "b".into()], now)
            .await
            .unwrap();
        assert_eq!(fresh, ["a", "b"]);
        let again = store
            .remember_listings(SourceKind::CarSensor, &["a".into(), "c".into()], now)
            .await
            .unwrap();
        assert_eq!(again, ["c"]);
        // The same ID on another site is a different listing.
        let other = store
            .remember_listings(SourceKind::GooNet, &["a".into()], now)
            .await
            .unwrap();
        assert_eq!(other, ["a"]);

        let pruned = store
            .prune_seen_listings(now + chrono::Duration::days(1))
            .await
            .unwrap();
        assert_eq!(pruned, 4);
        let again = store
            .remember_listings(SourceKind::CarSensor, &["a".into()], now)
            .await
            .unwrap();
        assert_eq!(again, ["a"], "a forgotten listing counts as new again");
    }

    #[tokio::test]
    async fn searches_are_marked_as_run_once() {
        let store = store().await;
        assert!(!store.is_search_seeded("car_sensor|TO|S086").await.unwrap());
        store
            .mark_search_seeded("car_sensor|TO|S086", Utc::now())
            .await
            .unwrap();
        store
            .mark_search_seeded("car_sensor|TO|S086", Utc::now())
            .await
            .unwrap();
        assert!(store.is_search_seeded("car_sensor|TO|S086").await.unwrap());
        assert!(!store.is_search_seeded("car_sensor|TO|S087").await.unwrap());
    }

    #[tokio::test]
    async fn site_health_counts_failures_until_a_visit_succeeds() {
        let store = store().await;
        assert!(store.source_health().await.unwrap().is_empty());

        store
            .record_scan(
                SourceKind::GooNet,
                &ScanOutcome::Failure {
                    error: "blocked".into(),
                },
                Utc::now(),
            )
            .await
            .unwrap();
        store
            .record_scan(
                SourceKind::GooNet,
                &ScanOutcome::Failure {
                    error: "blocked again".into(),
                },
                Utc::now(),
            )
            .await
            .unwrap();
        let health = &store.source_health().await.unwrap()[0];
        assert_eq!(health.source, SourceKind::GooNet);
        assert_eq!(health.consecutive_failures, 2);
        assert_eq!(health.last_error.as_deref(), Some("blocked again"));
        assert_eq!(health.last_success_at, None);

        store
            .record_scan(
                SourceKind::GooNet,
                &ScanOutcome::Success { listings: 20 },
                Utc::now(),
            )
            .await
            .unwrap();
        let health = &store.source_health().await.unwrap()[0];
        assert_eq!(health.consecutive_failures, 0);
        assert_eq!(health.last_error, None);
        assert_eq!(health.last_listing_count, Some(20));
        assert!(health.last_success_at.is_some());
        assert!(health.last_attempt_at.is_some());
    }

    #[tokio::test]
    async fn a_database_file_is_created_with_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("dir").join("radar.db");
        let store = Store::open(&path).await.expect("database");
        store
            .create_watch(&draft(1, "toyota", "supra"))
            .await
            .unwrap();
        assert!(path.exists());
        // Reopening brings nothing to migrate and keeps the data.
        let reopened = Store::open(&path).await.expect("database again");
        assert_eq!(reopened.watches_for_guild(1).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn discord_ids_above_32_bits_survive_the_round_trip() {
        let store = store().await;
        let guild = 1_234_567_890_123_456_789_u64;
        let channel = 999_999_999_999_999_999_u64;
        store
            .set_guild_setting(guild, GuildSetting::AlertChannel(Some(channel)))
            .await
            .unwrap();
        let mut new = draft(guild, "toyota", "supra");
        new.role_id = Some(777_777_777_777_777_777);
        let watch = store.create_watch(&new).await.unwrap();
        let settings = store.guild_settings(guild).await.unwrap();
        assert_eq!(settings.alert_channel_id, Some(channel));
        let saved = store.watch(watch.id).await.unwrap().unwrap();
        assert_eq!(saved.guild_id, guild);
        assert_eq!(saved.role_id, Some(777_777_777_777_777_777));
    }

    #[tokio::test]
    async fn servers_are_listed_once_each_by_id() {
        let store = store().await;
        let big = 1_234_567_890_123_456_789_u64;
        store
            .set_guild_setting(5, GuildSetting::AlertChannel(Some(9)))
            .await
            .unwrap();
        for (make, model) in [("toyota", "supra"), ("nissan", "skyline")] {
            store.create_watch(&draft(big, make, model)).await.unwrap();
        }
        assert_eq!(store.servers().await.unwrap(), [5, big]);
    }

    #[tokio::test]
    async fn watches_of_one_make_or_of_every_make_change_together() {
        let store = store().await;
        for (guild, make, model) in [
            (7, "toyota", "supra"),
            (7, "toyota", "celica"),
            (7, "nissan", "skyline_gt_r"),
            (8, "toyota", "supra"),
        ] {
            store
                .create_watch(&draft(guild, make, model))
                .await
                .unwrap();
        }
        let paused = |watches: Vec<Watch>| watches.iter().filter(|watch| !watch.enabled).count();

        // One make, then every make; another server is never touched.
        assert_eq!(
            store
                .set_watches_enabled(7, Some("toyota"), false)
                .await
                .unwrap(),
            2
        );
        assert_eq!(paused(store.watches_for_guild(7).await.unwrap()), 2);
        assert_eq!(store.set_watches_enabled(7, None, false).await.unwrap(), 3);
        assert_eq!(paused(store.watches_for_guild(7).await.unwrap()), 3);
        assert!(
            store
                .watches_for_guild(8)
                .await
                .unwrap()
                .iter()
                .all(|watch| watch.enabled)
        );
        assert_eq!(
            store
                .set_watches_enabled(7, Some("mazda"), false)
                .await
                .unwrap(),
            0,
            "nothing matches a make the server does not watch"
        );

        // A limit given is set; the ones left out keep each watch's own value.
        let mileage = Filters {
            max_mileage_km: Some(90_000),
            ..Filters::default()
        };
        store.set_watch_filters(1, 7, &mileage).await.unwrap();
        let years = Filters {
            min_year: Some(1990),
            max_year: Some(2000),
            ..Filters::default()
        };
        assert_eq!(
            store
                .limit_watches(7, Some("toyota"), false, &years)
                .await
                .unwrap(),
            2
        );
        let supra = store.watch(1).await.unwrap().unwrap();
        assert_eq!(
            (
                supra.filters.min_year,
                supra.filters.max_year,
                supra.filters.max_mileage_km
            ),
            (Some(1990), Some(2000), Some(90_000))
        );
        assert_eq!(
            store.watch(3).await.unwrap().unwrap().filters,
            Filters::default(),
            "another make is left alone"
        );

        // Clearing takes every limit off.
        assert_eq!(
            store
                .limit_watches(7, None, true, &Filters::default())
                .await
                .unwrap(),
            3
        );
        assert_eq!(
            store.watch(1).await.unwrap().unwrap().filters,
            Filters::default()
        );

        // Deleting works on the same scopes.
        assert_eq!(store.delete_watches(7, Some("toyota")).await.unwrap(), 2);
        assert_eq!(store.watches_for_guild(7).await.unwrap().len(), 1);
        assert_eq!(store.delete_watches(7, None).await.unwrap(), 1);
        assert!(store.watches_for_guild(7).await.unwrap().is_empty());
        assert_eq!(store.watches_for_guild(8).await.unwrap().len(), 1);
    }
}
