//! The `config.toml` file: bot-wide settings that do not belong to a single
//! Discord server (servers store their channel, role and watches in SQLite).
//!
//! Every source is opt-in. Nothing is read from a site until you set
//! `enabled = true` for it, so the bot never contacts a site you did not pick.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

/// Smallest poll interval a source may be configured with.
pub const MIN_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Largest number of result pages checked per search.
pub const MAX_PAGES: u8 = 5;

/// A problem in `config.toml`, described in terms of the file's keys.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not valid TOML: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
}

/// Top-level structure of `config.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub discord: DiscordConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub scanner: ScannerConfig,
    #[serde(default)]
    pub sources: BTreeMap<String, SourceConfig>,
}

/// Discord connection settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DiscordConfig {
    /// Name of the environment variable that holds the bot token.
    pub token_env: String,
    /// Optional file that holds the bot token (one line), for people who prefer
    /// not to use environment variables. The environment variable wins if both
    /// are set.
    pub token_file: Option<PathBuf>,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            token_env: "JDM_RADAR_DISCORD_TOKEN".into(),
            token_file: None,
        }
    }
}

/// Where the SQLite database lives.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StorageConfig {
    pub path: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("data/radar.db"),
        }
    }
}

/// Polling behaviour shared by every source.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ScannerConfig {
    /// How often each source is checked when the source has no interval of its
    /// own, for example `"15m"` or `"1h"`.
    #[serde(deserialize_with = "duration")]
    pub poll_interval: Duration,
    /// Pause between two requests to the same site while it is being checked,
    /// so a server with many watches stays polite.
    #[serde(deserialize_with = "duration")]
    pub request_spacing: Duration,
    /// How long the memory of already-seen listings is kept.
    #[serde(deserialize_with = "duration")]
    pub seen_retention: Duration,
    /// When a watch is first checked, also alert for the cars that are already
    /// listed (false: only cars that appear afterwards trigger an alert).
    pub announce_existing: bool,
}

impl Default for ScannerConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(15 * 60),
            request_spacing: Duration::from_secs(4),
            seen_retention: Duration::from_secs(14 * 24 * 3600),
            announce_existing: false,
        }
    }
}

/// Settings for one source, under `[sources.<key>]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SourceConfig {
    /// Sources are off until you turn them on.
    pub enabled: bool,
    /// How often to check this source; falls back to `scanner.poll_interval`.
    #[serde(deserialize_with = "optional_duration")]
    pub poll_interval: Option<Duration>,
    /// How many result pages to check per search (1 to [`MAX_PAGES`]). Only
    /// matters for sites without a "newest first" ordering.
    pub pages: Option<u8>,
    /// Skip the source if the site's robots.txt forbids the listing pages.
    pub respect_robots: bool,
    /// Replace the User-Agent the bot normally sends to this site.
    pub user_agent: Option<String>,
}

impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_interval: None,
            pages: None,
            respect_robots: true,
            user_agent: None,
        }
    }
}

impl Config {
    /// Reads and validates `config.toml`. `known_sources` are the keys of the
    /// sources this build supports (see [`crate::domain::SourceKind::key`]).
    pub fn load(path: &Path, known_sources: &[&str]) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let config: Self = toml::from_str(&text).map_err(|err| ConfigError::Parse {
            path: path.to_path_buf(),
            message: err.message().to_string(),
        })?;
        config.validate(path, known_sources)?;
        Ok(config)
    }

    fn validate(&self, path: &Path, known_sources: &[&str]) -> Result<(), ConfigError> {
        let invalid = |message: String| ConfigError::Invalid {
            path: path.to_path_buf(),
            message,
        };

        if self.discord.token_env.trim().is_empty() {
            return Err(invalid(
                "`discord.token_env` must name an environment variable".into(),
            ));
        }

        if self.scanner.poll_interval < MIN_POLL_INTERVAL {
            return Err(invalid(format!(
                "`scanner.poll_interval` must be at least {} seconds",
                MIN_POLL_INTERVAL.as_secs()
            )));
        }
        if self.scanner.request_spacing.is_zero() {
            return Err(invalid(
                "`scanner.request_spacing` must be greater than zero".into(),
            ));
        }
        if self.scanner.seen_retention < Duration::from_secs(24 * 3600) {
            return Err(invalid(
                "`scanner.seen_retention` must be at least one day so listings are not reported twice"
                    .into(),
            ));
        }

        for (key, source) in &self.sources {
            if !known_sources.contains(&key.as_str()) {
                return Err(invalid(format!(
                    "`sources.{key}` is not a site this bot knows. Known sources: {}",
                    known_sources.join(", ")
                )));
            }
            if let Some(interval) = source.poll_interval
                && interval < MIN_POLL_INTERVAL
            {
                return Err(invalid(format!(
                    "`sources.{key}.poll_interval` must be at least {} seconds",
                    MIN_POLL_INTERVAL.as_secs()
                )));
            }
            if let Some(pages) = source.pages
                && !(1..=MAX_PAGES).contains(&pages)
            {
                return Err(invalid(format!(
                    "`sources.{key}.pages` must be between 1 and {MAX_PAGES}"
                )));
            }
            if source
                .user_agent
                .as_ref()
                .is_some_and(|agent| agent.trim().is_empty())
            {
                return Err(invalid(format!(
                    "`sources.{key}.user_agent` must not be empty; remove the line to use the default"
                )));
            }
        }

        Ok(())
    }

    /// Settings for a source, or its disabled defaults when it is not in the
    /// file.
    #[must_use]
    pub fn source(&self, key: &str) -> SourceConfig {
        self.sources.get(key).cloned().unwrap_or_default()
    }

    /// The interval a source is polled at.
    #[must_use]
    pub fn poll_interval_for(&self, key: &str) -> Duration {
        self.source(key)
            .poll_interval
            .unwrap_or(self.scanner.poll_interval)
    }

    /// Number of result pages to check for a source.
    #[must_use]
    pub fn pages_for(&self, key: &str) -> u8 {
        self.source(key).pages.unwrap_or(1).clamp(1, MAX_PAGES)
    }
}

/// The bot token: from the environment variable named in the config, or else
/// from the token file. The token is never logged.
pub fn resolve_token(config: &Config, base_dir: &Path) -> Result<String, ConfigError> {
    if let Ok(value) = std::env::var(&config.discord.token_env)
        && !value.trim().is_empty()
    {
        return Ok(value.trim().to_string());
    }
    if let Some(token_file) = &config.discord.token_file {
        let path = base_dir.join(token_file);
        let bytes = fs::read(&path).map_err(|source| ConfigError::Read {
            path: path.clone(),
            source,
        })?;
        let text = decode_text(&bytes);
        let token = text.trim();
        let problem = if token.is_empty() {
            "the token file is empty"
        } else if !token.chars().all(|c| c.is_ascii_graphic()) {
            // A token holds letters, digits, dots, dashes and underscores.
            "the token file must hold only the bot token, on one line"
        } else {
            return Ok(token.to_string());
        };
        return Err(ConfigError::Invalid {
            path,
            message: problem.into(),
        });
    }
    Err(ConfigError::Invalid {
        path: PathBuf::from("config.toml"),
        message: format!(
            "no bot token. Set the `{}` environment variable{}.",
            config.discord.token_env,
            if config.discord.token_file.is_some() {
                " or fill in the token file"
            } else {
                " (or set `discord.token_file` in config.toml and put the token in that file)"
            }
        ),
    })
}

/// Reads a text file the way Windows programs write one: PowerShell saves text
/// as UTF-16, and Notepad may put a marker in front of UTF-8.
fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| read(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn duration<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    let text = String::deserialize(deserializer)?;
    parse_duration(&text).map_err(serde::de::Error::custom)
}

fn optional_duration<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Duration>, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?;
    text.map(|text| parse_duration(&text).map_err(serde::de::Error::custom))
        .transpose()
}

fn parse_duration(text: &str) -> Result<Duration, String> {
    humantime::parse_duration(text.trim())
        .map_err(|_| format!("`{text}` is not a duration such as \"15m\", \"45s\" or \"1h 30m\""))
}

/// Formats a duration the way the config file writes it.
#[must_use]
pub fn format_duration(duration: Duration) -> String {
    humantime::format_duration(duration).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SourceKind;

    const KNOWN: &[&str] = &[SourceKind::GooNet.key(), SourceKind::CarSensor.key()];

    fn load(text: &str) -> Result<Config, ConfigError> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("config.toml");
        fs::write(&path, text).expect("write config");
        Config::load(&path, KNOWN)
    }

    fn error_of(text: &str) -> String {
        load(text)
            .expect_err("config should be rejected")
            .to_string()
    }

    #[test]
    fn an_empty_file_gives_defaults_and_no_enabled_sources() {
        let config = load("").expect("defaults");
        assert_eq!(config.discord.token_env, "JDM_RADAR_DISCORD_TOKEN");
        assert_eq!(config.storage.path, PathBuf::from("data/radar.db"));
        assert_eq!(config.scanner.poll_interval, Duration::from_secs(900));
        assert!(
            !config
                .sources
                .get("goo_net")
                .is_some_and(|source| source.enabled)
        );
        assert!(!config.source("car_sensor").enabled);
        assert_eq!(config.pages_for("goo_net"), 1);
        assert_eq!(
            config.poll_interval_for("car_sensor"),
            config.scanner.poll_interval
        );
    }

    #[test]
    fn a_realistic_file_parses() {
        let config = load(
            r#"
[discord]
token_file = "secrets/discord-token"

[storage]
path = "data/radar.db"

[scanner]
poll_interval = "20m"
request_spacing = "3s"
seen_retention = "30d"
announce_existing = true

[sources.goo_net]
enabled = true
poll_interval = "1h"
pages = 3

[sources.car_sensor]
enabled = true
"#,
        )
        .expect("valid config");
        assert!(config.discord.token_file.is_some());
        assert_eq!(config.scanner.poll_interval, Duration::from_secs(1200));
        assert!(config.scanner.announce_existing);
        assert!(config.source("goo_net").enabled);
        assert_eq!(
            config.poll_interval_for("goo_net"),
            Duration::from_secs(3600)
        );
        assert_eq!(config.pages_for("goo_net"), 3);
        assert!(config.source("car_sensor").enabled);
        assert_eq!(
            config.poll_interval_for("car_sensor"),
            Duration::from_secs(1200)
        );
    }

    #[test]
    fn unknown_keys_are_rejected_with_the_offending_key() {
        let message = error_of("[scanner]\npoll_intervall = \"10m\"\n");
        assert!(message.contains("poll_intervall"), "{message}");
        let message = error_of("[sources.goo_net]\nenabled = true\npages = 2\nretries = 3\n");
        assert!(message.contains("retries"), "{message}");
    }

    #[test]
    fn unknown_sources_are_rejected() {
        let message = error_of("[sources.jdm_hunter]\nenabled = true\n");
        assert!(message.contains("sources.jdm_hunter"), "{message}");
        assert!(message.contains("goo_net"), "{message}");
    }

    #[test]
    fn intervals_below_one_minute_are_rejected() {
        assert!(error_of("[scanner]\npoll_interval = \"30s\"\n").contains("poll_interval"));
        assert!(
            error_of("[sources.goo_net]\npoll_interval = \"10s\"\n")
                .contains("sources.goo_net.poll_interval")
        );
    }

    #[test]
    fn page_counts_outside_the_supported_range_are_rejected() {
        assert!(error_of("[sources.goo_net]\npages = 0\n").contains("pages"));
        assert!(error_of("[sources.goo_net]\npages = 6\n").contains("between 1 and 5"));
    }

    #[test]
    fn durations_must_be_written_in_a_form_humans_read() {
        assert!(error_of("[scanner]\npoll_interval = 900\n").contains("900"));
        assert!(error_of("[scanner]\npoll_interval = \"quarter hour\"\n").contains("quarter hour"));
    }

    #[test]
    fn empty_user_agent_override_is_rejected() {
        assert!(error_of("[sources.goo_net]\nuser_agent = \"   \"\n").contains("user_agent"));
    }

    #[test]
    fn token_comes_from_the_environment_first() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("token"), " file-token \n").expect("write token");
        let config = Config {
            discord: DiscordConfig {
                token_env: "JDM_RADAR_TEST_TOKEN_NEVER_SET".into(),
                token_file: Some(PathBuf::from("token")),
            },
            ..Config::default_for_test()
        };
        assert_eq!(
            resolve_token(&config, dir.path()).expect("file token"),
            "file-token"
        );
    }

    #[test]
    fn a_token_file_written_by_windows_programs_is_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let config = Config {
            discord: DiscordConfig {
                token_env: "JDM_RADAR_TEST_TOKEN_NEVER_SET".into(),
                token_file: Some(PathBuf::from("token")),
            },
            ..Config::default_for_test()
        };
        let read = |bytes: &[u8]| {
            fs::write(dir.path().join("token"), bytes).expect("write token");
            resolve_token(&config, dir.path()).map_err(|err| err.to_string())
        };
        // `echo` in Windows PowerShell writes UTF-16 with a marker.
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("abc.DEF-1\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(read(&utf16).as_deref(), Ok("abc.DEF-1"));
        assert_eq!(read(b"\xEF\xBB\xBFabc.DEF-1\n").as_deref(), Ok("abc.DEF-1"));
        assert!(read(b"abc.DEF-1\nsecond line").is_err());
        assert!(read(b"\xEF\xBB\xBF\n").is_err());
    }

    #[test]
    fn missing_token_explains_how_to_supply_it() {
        let config = Config {
            discord: DiscordConfig {
                token_env: "JDM_RADAR_TEST_TOKEN_NEVER_SET".into(),
                token_file: None,
            },
            ..Config::default_for_test()
        };
        let message = resolve_token(&config, Path::new("."))
            .expect_err("no token")
            .to_string();
        assert!(
            message.contains("JDM_RADAR_TEST_TOKEN_NEVER_SET"),
            "{message}"
        );
        assert!(message.contains("token_file"), "{message}");
    }

    impl Config {
        fn default_for_test() -> Self {
            Self {
                discord: DiscordConfig::default(),
                storage: StorageConfig::default(),
                scanner: ScannerConfig::default(),
                sources: BTreeMap::new(),
            }
        }
    }

    #[test]
    fn durations_format_for_display() {
        assert_eq!(format_duration(Duration::from_secs(900)), "15m");
        assert_eq!(format_duration(Duration::from_secs(5400)), "1h 30m");
    }
}
