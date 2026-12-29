//! The Discord side of the bot: slash commands, the make/model dropdowns
//! and the connection to Discord's gateway.

mod bot;
mod commands;
pub mod notifier;
pub mod wizard;

use std::sync::Arc;

pub use bot::{Servers, http_client, run, run_until};
pub use notifier::DiscordNotifier;

use crate::catalog::Catalog;
use crate::config::Config;
use crate::domain::SourceKind;
use crate::scanner::Scanner;
use crate::store::Store;

/// Everything a command needs to do its job.
pub struct App {
    pub store: Store,
    pub catalog: Catalog,
    pub scanner: Arc<Scanner>,
    pub notifier: Arc<DiscordNotifier>,
    pub config: Config,
    /// The servers Discord has said the bot is a member of.
    pub servers: Arc<Servers>,
}

impl App {
    /// The sites switched on in the configuration.
    #[must_use]
    pub fn sources(&self) -> Vec<SourceKind> {
        SourceKind::ALL
            .iter()
            .copied()
            .filter(|source| self.config.source(source.key()).enabled)
            .collect()
    }
}

/// Errors raised because the user asked for something that is not possible.
#[derive(Debug)]
pub struct Refusal(pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

pub use commands::commands;

/// Shorthand for the command context.
pub type Context<'a> = poise::Context<'a, Arc<App>, Box<dyn std::error::Error + Send + Sync>>;
