//! Site adapters: one module per site, plus the HTTP client they share.
//!
//! An adapter does three things and nothing else:
//!
//! 1. turn a make/model into the URLs of the site's result pages,
//! 2. read the listings out of a result page, and
//! 3. read the site's own make/model index (used to build the catalogue).
//!
//! Adapters never talk to the network themselves. That keeps their parsing
//! code pure, so it is tested against saved copies of real pages.

mod car_from_japan;
mod car_sensor;
mod goo_net;
mod html;
pub mod http;
/// Helpers for reading data that pages embed in scripts. Public so the
/// fixture-capture tool can use the same decoders as the adapters.
pub mod js_string;
mod robots;
mod yahoo_auctions;

pub use car_from_japan::{CarFromJapan, decode_page_data};
pub use car_sensor::CarSensor;
pub use goo_net::GooNet;
pub use http::{FetchError, Fetcher};
pub use robots::{Robots, RobotsVerdict};
pub use yahoo_auctions::YahooAuctions;

use async_trait::async_trait;
use url::Url;

pub use crate::domain::SourceKind;

/// A make and model in the spelling one site uses in its URLs, e.g.
/// (`TOYOTA`, `SUPRA`) on Goo-net or (`TO`, `S086`) on CARSENSOR. Sites that
/// search by keyword use only the model field.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub make: String,
    pub model: String,
}

/// The listings found on one result page.
#[derive(Debug, Default)]
pub struct SearchResults {
    pub listings: Vec<crate::domain::Listing>,
    /// How many results the site reports for the search, when it shows it.
    pub total: Option<u32>,
}

/// One model as a site's make/model index lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SiteModel {
    /// The identifier the site uses in result URLs.
    pub id: String,
    /// The name the site shows (may be Japanese).
    pub name: String,
    /// A second name, such as the English catalogue slug CARSENSOR links to.
    pub alt_name: Option<String>,
    /// How many listings the site currently has for the model.
    pub count: Option<u32>,
}

/// Why an adapter could not do its job.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// The page does not look like a result page any more: the site changed
    /// its layout, or returned a block or error page instead of results.
    #[error(
        "{site}: the page does not look like a search result page; the site's layout may have changed or it blocked the request"
    )]
    LayoutChanged { site: &'static str },
    /// The site's identifiers stored for this model do not fit the site's URL
    /// rules (for example a Goo-net slug used as a CARSENSOR code).
    #[error("{site}: `{identifier}` is not a valid {thing} for this site")]
    BadIdentifier {
        site: &'static str,
        thing: &'static str,
        identifier: String,
    },
    /// The site has no page that lists the models of a make, so it cannot
    /// help build the catalogue.
    #[error("{site} does not publish a make/model index")]
    NoCatalogIndex { site: &'static str },
}

/// A site the bot can read.
///
/// Because adapters are plain data plus pure functions, tests drive them
/// with saved pages and never need the network.
#[async_trait]
pub trait Source: Send + Sync {
    fn kind(&self) -> SourceKind;
    /// Where the site lives. Tests point this at a local server.
    fn base_url(&self) -> Url;
    /// The result pages to request for a search, most relevant first.
    fn page_urls(&self, target: &Target, pages: u8) -> Result<Vec<Url>, SourceError>;
    /// Reads the listings on one result page. `page_url` is the address the
    /// page was fetched from, used to resolve relative links.
    fn parse_page(&self, page_url: &Url, body: &str) -> Result<SearchResults, SourceError>;
    /// The page that lists every model of one make, for catalogue maintenance.
    fn index_url(&self, make: &str) -> Result<Url, SourceError>;
    /// Reads the models of one make out of that page.
    fn parse_index(&self, body: &str) -> Result<Vec<SiteModel>, SourceError>;
}

/// Every source this build supports.
#[must_use]
pub fn all() -> Vec<Box<dyn Source>> {
    vec![
        Box::new(GooNet::new()),
        Box::new(CarSensor::new()),
        Box::new(CarFromJapan::new()),
        Box::new(YahooAuctions::new()),
    ]
}

/// How a site is told who is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    /// The bot's own name.
    OwnName,
    /// A common desktop browser.
    Browser,
    /// Whatever `user_agent` in the configuration says.
    Custom,
}

/// Classifies a User-Agent string as one of the bot's two identities or a
/// custom one from the configuration.
#[must_use]
pub fn classify_user_agent(agent: &str) -> Identity {
    let known: Vec<(Identity, &str)> = SourceKind::ALL
        .iter()
        .map(|kind| default_user_agent(*kind))
        .map(|agent| {
            (
                if agent.starts_with("Mozilla/5.0 (compatible;") {
                    Identity::OwnName
                } else {
                    Identity::Browser
                },
                agent,
            )
        })
        .collect();
    for (identity, known_agent) in known {
        if agent == known_agent {
            return identity;
        }
    }
    Identity::Custom
}

/// Returns the user agent a source should send by default. Sites served by a
/// CDN that refuses unknown clients get a browser identification; the others
/// get the bot's own name. See `docs/sources.md` for the reasoning.
#[must_use]
pub fn default_user_agent(kind: SourceKind) -> &'static str {
    const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
    const BOT: &str = concat!(
        "Mozilla/5.0 (compatible; jdm-auction-radar/",
        env!("CARGO_PKG_VERSION"),
        "; +personal Discord alert bot)"
    );
    match kind {
        SourceKind::GooNet | SourceKind::CarFromJapan => BROWSER,
        SourceKind::CarSensor | SourceKind::YahooAuctions => BOT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_identifier_in_the_shipped_catalogue_makes_a_valid_address() {
        let catalog = crate::catalog::Catalog::built_in();
        let mut problems = Vec::new();
        for source in all() {
            let key = source.kind().key();
            for make in catalog.makes() {
                for model in &make.models {
                    let Some(id) = model.source_id(key) else {
                        continue;
                    };
                    let target = Target {
                        make: make.source_id(key).unwrap_or_default().to_string(),
                        model: id.to_string(),
                    };
                    if let Err(err) = source.page_urls(&target, 2) {
                        problems.push(format!("{} {}: {err}", make.name, model.name));
                    }
                }
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn the_two_identities_are_told_apart() {
        let own = default_user_agent(SourceKind::CarSensor);
        let browser = default_user_agent(SourceKind::GooNet);
        assert_ne!(own, browser, "each identity has its own string");
        assert_eq!(classify_user_agent(own), Identity::OwnName);
        assert_eq!(classify_user_agent(browser), Identity::Browser);
        assert_eq!(classify_user_agent("something else"), Identity::Custom);
        assert!(
            own.contains("jdm-auction-radar/"),
            "the bot names itself: {own}"
        );
        assert!(own.contains(env!("CARGO_PKG_VERSION")));
    }
}
