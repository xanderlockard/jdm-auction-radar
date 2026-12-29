//! The polling loop: it turns watches into searches, reads the sites, works
//! out which listings are new, and hands the alerts to a notifier.
//!
//! The scanner knows nothing about Discord beyond the [`Notifier`] trait, so
//! it is tested against a local web server and a notifier that just collects
//! alerts.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::alert::{Alert, build};
use crate::catalog::Catalog;
use crate::config::Config;
use crate::domain::{Listing, SourceKind};
use crate::matching::{Search, passes, plan};
use crate::sources::{Fetcher, RobotsVerdict, Source, SourceError};
use crate::store::{GuildSettings, ScanOutcome, Store};

/// Why an alert could not be delivered.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// The bot can no longer post in the server's alert channel: it was
    /// removed from the server, lost permission, or the channel is gone.
    #[error("the alert channel is no longer available to the bot")]
    ChannelUnavailable,
    #[error("{0}")]
    Other(String),
}

/// Something that delivers an alert to a server.
#[async_trait::async_trait]
pub trait Notifier: Send + Sync {
    /// Posts the alert. An error means it was not posted.
    async fn send(&self, alert: &Alert) -> Result<(), SendError>;
}

/// A site to check, with everything the scanner needs to read it.
pub struct SiteSource {
    pub source: Box<dyn Source>,
    pub fetcher: Arc<Fetcher>,
    /// Pause between two requests to this site.
    pub pages: u8,
    pub respect_robots: bool,
}

impl std::fmt::Debug for SiteSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteSource")
            .field("source", &self.source.kind())
            .field("pages", &self.pages)
            .finish()
    }
}

/// What one visit to a site achieved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceReport {
    pub searches: u32,
    pub listings_seen: u32,
    pub new_listings: u32,
    pub alerts: u32,
    /// Set when the site, or at least one of its searches, could not be read.
    pub error: Option<String>,
}

/// Why one search returned nothing, and whether the others are worth trying.
struct SearchFailure {
    message: String,
    /// The site itself does not answer, so further searches would fail too.
    site_down: bool,
}

impl SearchFailure {
    /// A problem with this search only, such as a page that is gone.
    fn this_search(message: impl std::fmt::Display) -> Self {
        Self {
            message: message.to_string(),
            site_down: false,
        }
    }

    /// A problem that every other search on the site would run into as well.
    fn whole_site(message: impl std::fmt::Display) -> Self {
        Self {
            message: message.to_string(),
            site_down: true,
        }
    }
}

/// A visit to every enabled site.
pub type ScanReport = BTreeMap<SourceKind, SourceReport>;

/// Builds the sites to check from the configuration.
///
/// # Errors
///
/// Returns an error when a site's HTTP client cannot be built.
pub fn sites_from_config(config: &Config) -> Result<Vec<SiteSource>, String> {
    let mut sites = Vec::new();
    for source in crate::sources::all() {
        let kind = source.kind();
        let settings = config.source(kind.key());
        if !settings.enabled {
            continue;
        }
        let agent = settings
            .user_agent
            .clone()
            .unwrap_or_else(|| crate::sources::default_user_agent(kind).to_string());
        let fetcher = Fetcher::new(&agent, config.scanner.request_spacing)
            .map_err(|err| format!("{}: {err}", kind))?;
        sites.push(SiteSource {
            source,
            fetcher: Arc::new(fetcher),
            pages: config.pages_for(kind.key()),
            respect_robots: settings.respect_robots,
        });
    }
    Ok(sites)
}

/// Reads the sites and produces alerts.
pub struct Scanner {
    store: Store,
    catalog: Catalog,
    sites: Vec<SiteSource>,
    notifier: Arc<dyn Notifier>,
    announce_existing: bool,
    seen_retention: chrono::Duration,
    /// How long to wait between two visits to a site.
    intervals: BTreeMap<SourceKind, Duration>,
    /// When each site is next due for a visit.
    due: Mutex<BTreeMap<SourceKind, Instant>>,
}

/// The longest the scanner sleeps before looking at the clock again.
const MAX_SLEEP: Duration = Duration::from_secs(30);

impl Scanner {
    #[must_use]
    pub fn new(
        store: Store,
        catalog: Catalog,
        config: &Config,
        notifier: Arc<dyn Notifier>,
    ) -> Self {
        let sites = sites_from_config(config).unwrap_or_else(|err| {
            tracing::error!(error = %err, "could not prepare the sites");
            Vec::new()
        });
        Self::with_sites(store, catalog, config, notifier, sites)
    }

    /// With an explicit list of sites, for tests.
    #[must_use]
    pub fn with_sites(
        store: Store,
        catalog: Catalog,
        config: &Config,
        notifier: Arc<dyn Notifier>,
        sites: Vec<SiteSource>,
    ) -> Self {
        let intervals = sites
            .iter()
            .map(|site| {
                (
                    site.source.kind(),
                    config.poll_interval_for(site.source.kind().key()),
                )
            })
            .collect();
        Self {
            store,
            catalog,
            sites,
            notifier,
            announce_existing: config.scanner.announce_existing,
            seen_retention: chrono::Duration::from_std(config.scanner.seen_retention)
                .unwrap_or(chrono::Duration::days(14)),
            intervals,
            due: Mutex::new(BTreeMap::new()),
        }
    }

    /// The sites this scanner checks.
    #[must_use]
    pub fn sources(&self) -> Vec<SourceKind> {
        self.sites.iter().map(|site| site.source.kind()).collect()
    }

    /// How many sites are checked.
    #[must_use]
    pub fn site_count(&self) -> usize {
        self.sites.len()
    }

    /// Checks every site now, whatever the schedule says, and restarts every
    /// site's waiting time. Returns what each visit achieved.
    pub async fn scan(&self) -> ScanReport {
        let report = self.scan_sites(None).await;
        let every: Vec<SourceKind> = self.sites.iter().map(|site| site.source.kind()).collect();
        self.restart_waits(&every, Instant::now()).await;
        report
    }

    /// Checks the sites whose waiting time is over and restarts their waiting
    /// time. Returns an empty map when no site is due.
    pub async fn tick(&self) -> ScanReport {
        let now = Instant::now();
        let due: Vec<SourceKind> = {
            let timers = self.due.lock().await;
            self.sites
                .iter()
                .map(|site| site.source.kind())
                .filter(|kind| {
                    // A site without a recorded time has never been visited and is due now.
                    timers.get(kind).is_none_or(|due| *due <= now)
                })
                .collect()
        };
        if due.is_empty() {
            return BTreeMap::new();
        }
        let report = self.scan_sites(Some(&due)).await;
        self.restart_waits(&due, now).await;
        report
    }

    /// How long until the next site is due (zero if one is due now).
    #[must_use]
    pub fn time_until_next_visit(&self) -> Duration {
        let now = Instant::now();
        let Ok(timers) = self.due.try_lock() else {
            return Duration::ZERO;
        };
        self.sites
            .iter()
            .map(|site| site.source.kind())
            .map(|kind| {
                timers
                    .get(&kind)
                    .map_or(Duration::ZERO, |due| due.saturating_duration_since(now))
            })
            .min()
            .unwrap_or(MAX_SLEEP)
            .min(MAX_SLEEP)
    }

    async fn restart_waits(&self, kinds: &[SourceKind], now: Instant) {
        let mut timers = self.due.lock().await;
        for kind in kinds {
            timers.insert(
                *kind,
                now + self.intervals.get(kind).copied().unwrap_or(MAX_SLEEP),
            );
        }
    }

    /// Visits every site, or only the ones named. Sites are visited one after
    /// the other, so the bot never hits two sites at once.
    async fn scan_sites(&self, only: Option<&[SourceKind]>) -> ScanReport {
        if let Err(err) = self
            .store
            .prune_seen_listings(Utc::now() - self.seen_retention)
            .await
        {
            tracing::warn!(error = %err, "could not forget old listings");
        }
        let watches = match self.store.enabled_watches().await {
            Ok(watches) => watches,
            Err(err) => {
                tracing::error!(error = %err, "could not read the watches; nothing to search for");
                return BTreeMap::new();
            }
        };
        let mut report = BTreeMap::new();
        for site in self
            .sites
            .iter()
            .filter(|site| only.is_none_or(|only| only.contains(&site.source.kind())))
        {
            let result = self.visit(site, &watches).await;
            let outcome = match &result.error {
                None => ScanOutcome::Success {
                    listings: result.listings_seen,
                },
                Some(error) => ScanOutcome::Failure {
                    error: error.clone(),
                },
            };
            if let Err(err) = self
                .store
                .record_scan(site.source.kind(), &outcome, Utc::now())
                .await
            {
                tracing::warn!(error = %err, "could not record the visit");
            }
            report.insert(site.source.kind(), result);
        }
        report
    }

    async fn visit(&self, site: &SiteSource, watches: &[crate::store::Watch]) -> SourceReport {
        let kind = site.source.kind();
        let mut report = SourceReport::default();
        let searches = plan(watches, &[kind], &self.catalog);
        if searches.is_empty() {
            return report;
        }
        if site.respect_robots {
            let first = match site.source.page_urls(&searches[0].target, 1) {
                Ok(mut urls) => urls.remove(0),
                Err(err) => {
                    report.error = Some(err.to_string());
                    return report;
                }
            };
            match site.fetcher.robots_verdict(&first).await {
                Ok(RobotsVerdict::Disallowed { rule }) => {
                    report.error = Some(format!(
                        "skipped: the site's robots.txt forbids {} (rule `{rule}`)",
                        first.path()
                    ));
                    tracing::warn!(site = %kind, rule, "robots.txt forbids the listing pages; site skipped");
                    return report;
                }
                Ok(RobotsVerdict::Allowed) => {}
                Err(err) => {
                    report.error = Some(format!("could not read robots.txt: {err}"));
                    return report;
                }
            }
        }

        let mut visit = Visit {
            settings: BTreeMap::new(),
            alerts: Vec::new(),
            report: SourceReport::default(),
        };
        // A search that fails must not cost the others their results: the
        // listings found so far are already remembered as seen, so an alert
        // that is not sent now would never be sent.
        let mut failures: Vec<String> = Vec::new();
        for search in searches {
            visit.report.searches += 1;
            match self.search(site, &search).await {
                Err(failure) => {
                    tracing::error!(site = %kind, search = %search.label, error = %failure.message, "search failed");
                    failures.push(format!("{}: {}", search.label, failure.message));
                    if failure.site_down {
                        break;
                    }
                }
                Ok(listings) => {
                    visit.report.listings_seen += u32::try_from(listings.len()).unwrap_or(u32::MAX);
                    self.find_new(&search, listings, &mut visit).await;
                }
            }
        }
        let Visit {
            alerts, mut report, ..
        } = visit;
        report.error = match failures.as_slice() {
            [] => None,
            [only] => Some(only.clone()),
            [first, ..] => Some(format!(
                "{} of {} searches failed, the first one {first}",
                failures.len(),
                report.searches
            )),
        };
        for alert in &alerts {
            if let Err(err) = self.notifier.send(alert).await {
                match err {
                    SendError::ChannelUnavailable => {
                        // Stop trying until the server picks an alert channel again.
                        let _ = self
                            .store
                            .set_guild_setting(
                                alert.guild_id,
                                crate::store::GuildSetting::AlertChannel(None),
                            )
                            .await;
                        tracing::warn!(
                            guild = alert.guild_id,
                            "the bot can no longer post in the alert channel; alerts are paused until /config channel is set again"
                        );
                    }
                    SendError::Other(ref message) => {
                        tracing::warn!(site = %kind, watch = alert.watch_id, error = %message, "alert was not delivered");
                    }
                }
                continue;
            }
            report.alerts += 1;
        }
        report
    }

    /// Reads every result page of one search and returns its listings.
    async fn search(
        &self,
        site: &SiteSource,
        search: &Search,
    ) -> Result<Vec<Listing>, SearchFailure> {
        let urls = site
            .source
            .page_urls(&search.target, site.pages)
            .map_err(SearchFailure::this_search)?;
        let mut listings = Vec::new();
        let mut seen = HashSet::new();
        for url in &urls {
            // The fetcher has already retried, so the site is down or busy.
            let page = site
                .fetcher
                .get(url)
                .await
                .map_err(SearchFailure::whole_site)?;
            if !page.is_ok() {
                return Err(SearchFailure::this_search(format!(
                    "{} answered HTTP {}",
                    url.path(),
                    page.status
                )));
            }
            let parsed = site
                .source
                .parse_page(&page.url, &page.text)
                .map_err(|err: SourceError| SearchFailure::this_search(err))?;
            for listing in parsed.listings {
                if seen.insert(listing.id.clone()) {
                    listings.push(listing);
                }
            }
        }
        Ok(listings)
    }

    /// Remembers the listings, finds the new ones, and builds an alert for
    /// every watch a new listing fits.
    async fn find_new(&self, search: &Search, listings: Vec<Listing>, visit: &mut Visit) {
        let now = Utc::now();
        let key = search.key();
        let already_ran = self.store.is_search_seeded(&key).await.unwrap_or(true);
        let ids: Vec<String> = listings.iter().map(|listing| listing.id.clone()).collect();
        let fresh = match self.store.remember_listings(search.source, &ids, now).await {
            Ok(fresh) => fresh,
            Err(err) => {
                tracing::warn!(error = %err, "could not remember the listings");
                return;
            }
        };
        if !already_ran {
            if let Err(err) = self.store.mark_search_seeded(&key, now).await {
                tracing::warn!(error = %err, "could not record the search");
            }
            if !self.announce_existing {
                tracing::info!(
                    search = %search.label,
                    listings = listings.len(),
                    "first check of this search: remembering what is listed, no alerts"
                );
                return;
            }
        }
        visit.report.new_listings += u32::try_from(fresh.len()).unwrap_or(u32::MAX);

        let mut matched: Vec<i64> = Vec::new();
        for listing in listings
            .iter()
            .filter(|listing| fresh.contains(&listing.id))
        {
            for watch in search
                .watches
                .iter()
                .filter(|watch| passes(listing, &watch.filters))
            {
                let settings = match visit.settings.entry(watch.guild_id) {
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        Some(entry.get().clone())
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        match self.store.guild_settings(watch.guild_id).await {
                            Ok(found) => {
                                entry.insert(found.clone());
                                Some(found)
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "could not read the server's settings");
                                None
                            }
                        }
                    }
                };
                // The match counts even when the server has no alert channel
                // yet; the watch is doing its job, the server is not listening.
                matched.push(watch.id);
                if let Some(alert) = settings.and_then(|settings| build(watch, &settings, listing))
                {
                    visit.alerts.push(alert);
                }
            }
        }
        if let Err(err) = self.store.record_matches(&matched, now).await {
            tracing::warn!(error = %err, "could not record the matches");
        }
    }
}

/// What one visit to a site collects along the way.
struct Visit {
    settings: BTreeMap<u64, GuildSettings>,
    alerts: Vec<Alert>,
    report: SourceReport,
}

/// Paces messages so a burst of alerts does not hit Discord's rate limit:
/// at most one message per channel in each `window`.
#[derive(Debug)]
pub struct MessagePacer {
    window: Duration,
    last: Mutex<BTreeMap<u64, tokio::time::Instant>>,
}

impl MessagePacer {
    #[must_use]
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last: Mutex::new(BTreeMap::new()),
        }
    }

    /// Waits until a message may be sent to the channel.
    pub async fn wait_turn(&self, channel: u64) {
        let next = {
            let mut last = self.last.lock().await;
            let now = tokio::time::Instant::now();
            let next = last.get(&channel).map_or(now, |last| *last + self.window);
            last.insert(channel, next.max(now));
            next
        };
        let wait = next.saturating_duration_since(tokio::time::Instant::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Filters, NewWatch};
    use std::sync::Mutex as StdMutex;
    use url::Url;

    /// A notifier that keeps what it was given.
    #[derive(Default)]
    struct Collect(StdMutex<Vec<Alert>>);

    #[async_trait::async_trait]
    impl Notifier for Collect {
        async fn send(&self, alert: &Alert) -> Result<(), SendError> {
            self.0.lock().unwrap().push(alert.clone());
            Ok(())
        }
    }

    /// A notifier that lost access to every channel.
    struct LockedOut;

    #[async_trait::async_trait]
    impl Notifier for LockedOut {
        async fn send(&self, _alert: &Alert) -> Result<(), SendError> {
            Err(SendError::ChannelUnavailable)
        }
    }

    /// Serves one listing so that the first check has something to remember.
    async fn seeded(announce_existing: bool, notifier: Arc<dyn Notifier>) -> (Harness, i64) {
        let server = wiremock::MockServer::start().await;
        let base = Url::parse(&server.uri()).unwrap().join("/").unwrap();
        let store = Store::open_in_memory().await.unwrap();
        store
            .set_guild_setting(1, crate::store::GuildSetting::AlertChannel(Some(500)))
            .await
            .unwrap();
        let fetcher = Arc::new(Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::ZERO,
        ));
        let sites = vec![SiteSource {
            source: Box::new(crate::sources::GooNet::with_base(base)),
            fetcher,
            pages: 1,
            respect_robots: true,
        }];
        let scanner = Scanner::with_sites(
            store.clone(),
            catalog(),
            &config(announce_existing),
            notifier,
            sites,
        );
        let h = Harness {
            server,
            store,
            notifier: Arc::new(Collect::default()),
            scanner,
        };
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1"])),
        )
        .await;
        let watch = watch(&h.store, None).await;
        h.scanner.scan().await;
        (h, watch)
    }

    fn config(announce_existing: bool) -> Config {
        Config {
            discord: Default::default(),
            storage: Default::default(),
            scanner: crate::config::ScannerConfig {
                announce_existing,
                ..Default::default()
            },
            sources: Default::default(),
        }
    }

    fn catalog() -> Catalog {
        Catalog::from_toml(
            r#"
[[make]]
id = "toyota"
name = "Toyota"
source_ids = { goo_net = "TOYOTA" }

[[make.model]]
id = "altezza"
name = "Altezza"
source_ids = { goo_net = "ALTEZZA" }

[[make.model]]
id = "vitz"
name = "Vitz"
source_ids = { goo_net = "VITZ" }

[[make.model]]
id = "supra"
name = "Supra"
source_ids = { goo_net = "SUPRA" }
"#,
        )
        .unwrap()
    }

    /// A listing page in the layout the Goo-net adapter reads.
    fn page(urls: &[&str]) -> String {
        let items: Vec<String> = urls
            .iter()
            .map(|url| {
                let id = url.trim_matches('/').rsplit('/').next().unwrap();
                format!(
                    "<li><a class=\"spread_link_new_tab\" href=\"{url}\"><h3 class=\"title\">TOYOTA SUPRA {id}</h3>\
                     <p class=\"location\">Aichi Japan</p><p class=\"car-price\">¥3,000,000</p>\
                     <ul class=\"details\"><li>1998.1</li><li>BLACK</li><li>50,000 km</li></ul>\
                     <div class=\"photo\"><img data-src=\"https://pictures.example/{id}.jpg\"></div></a></li>"
                )
            })
            .collect();
        format!(
            "<html><body><h1 class=\"title-page\">Used TOYOTA SUPRA for sale</h1>\
             <div class=\"title-page\"><p><span>{}</span>&nbsp;(Showing 1 - 1)</p></div>\
             <ul class=\"list-listview\">{}</ul></body></html>",
            items.len(),
            items.join("")
        )
    }

    struct Harness {
        server: wiremock::MockServer,
        store: Store,
        notifier: Arc<Collect>,
        scanner: Scanner,
    }

    async fn harness(announce_existing: bool) -> Harness {
        let server = wiremock::MockServer::start().await;
        let base = Url::parse(&server.uri()).unwrap().join("/").unwrap();
        let store = Store::open_in_memory().await.unwrap();
        store
            .set_guild_setting(1, crate::store::GuildSetting::AlertChannel(Some(500)))
            .await
            .unwrap();
        let notifier = Arc::new(Collect::default());
        let fetcher = Arc::new(Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::ZERO,
        ));
        let sites = vec![
            SiteSource {
                source: Box::new(crate::sources::GooNet::with_base(base.clone())),
                fetcher: fetcher.clone(),
                pages: 1,
                respect_robots: true,
            },
            SiteSource {
                source: Box::new(crate::sources::CarSensor::with_base(base)),
                fetcher,
                pages: 1,
                respect_robots: true,
            },
        ];
        no_robots(&server).await;
        let scanner = Scanner::with_sites(
            store.clone(),
            catalog(),
            &config(announce_existing),
            notifier.clone(),
            sites,
        );
        Harness {
            server,
            store,
            notifier,
            scanner,
        }
    }

    /// Serves a listing page. Whatever was served before is forgotten, so a
    /// test can change what the site shows between two scans.
    /// A site without a robots.txt file, which allows everything.
    async fn no_robots(server: &wiremock::MockServer) {
        wiremock::Mock::given(wiremock::matchers::path("/robots.txt"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(server)
            .await;
    }
    async fn serve(h: &Harness, path: &str, listing_urls: &[&str]) {
        h.server.reset().await;
        no_robots(&h.server).await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(path))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(page(listing_urls)))
            .mount(&h.server)
            .await;
    }

    fn listing_urls(ids: &[&str]) -> Vec<String> {
        ids.iter()
            .map(|id| format!("/usedcars/TOYOTA/SUPRA/{id}/"))
            .collect()
    }

    fn urls_as_str(urls: &[String]) -> Vec<&str> {
        urls.iter().map(String::as_str).collect()
    }

    async fn watch(store: &Store, price_limit: Option<u64>) -> i64 {
        store
            .create_watch(&NewWatch {
                guild_id: 1,
                make_id: "toyota".into(),
                model_id: "supra".into(),
                make_name: "Toyota".into(),
                model_name: "Supra".into(),
                role_id: Some(42),
                message: None,
                filters: Filters {
                    max_price_jpy: price_limit,
                    ..Filters::default()
                },
                created_by: 7,
            })
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn a_new_listing_is_announced_once_with_the_right_details() {
        let h = harness(false).await;
        let first = listing_urls(&["111"]);
        serve(&h, "/usedcars/TOYOTA/SUPRA/", &urls_as_str(&first)).await;
        watch(&h.store, None).await;

        // The first check only remembers what is listed.
        let report = h.scanner.scan().await;
        assert_eq!(
            report[&SourceKind::GooNet],
            SourceReport {
                searches: 1,
                listings_seen: 1,
                new_listings: 0,
                alerts: 0,
                error: None
            }
        );
        assert!(h.notifier.0.lock().unwrap().is_empty());

        // A listing that appears afterwards is announced.
        let both = listing_urls(&["222", "111"]);
        serve(&h, "/usedcars/TOYOTA/SUPRA/", &urls_as_str(&both)).await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].new_listings, 1, "{report:?}");
        assert_eq!(report[&SourceKind::GooNet].alerts, 1);
        let alerts = h.notifier.0.lock().unwrap().clone();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].listing.id, "222");
        assert_eq!(
            alerts[0].listing.url,
            format!("{}/usedcars/TOYOTA/SUPRA/222/", h.server.uri())
        );
        assert_eq!(alerts[0].listing.year, Some(1998));
        assert_eq!(
            alerts[0].listing.price.as_ref().map(|price| price.amount),
            Some(3_000_000)
        );
        assert_eq!(alerts[0].channel_id, 500);
        assert_eq!(alerts[0].role_id, Some(42));
        assert_eq!(
            alerts[0].text,
            "New Toyota Supra listed on Goo-net Exchange!"
        );
        assert!(
            alerts[0]
                .listing
                .image_url
                .as_deref()
                .is_some_and(|url| url.ends_with("222.jpg"))
        );

        // The same page again announces nothing.
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].alerts, 0);
        assert_eq!(h.notifier.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn limits_are_applied_and_matches_are_counted() {
        let h = harness(false).await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1"])),
        )
        .await;
        let watch = watch(&h.store, Some(2_000_000)).await;
        h.scanner.scan().await;

        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1", "2"])),
        )
        .await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].new_listings, 1, "{report:?}");
        assert_eq!(
            report[&SourceKind::GooNet].alerts,
            0,
            "the listing costs 3,000,000 yen, over the limit"
        );
        assert!(h.notifier.0.lock().unwrap().is_empty());
        let saved = h.store.watch(watch).await.unwrap().unwrap();
        assert_eq!(saved.match_count, 0);
    }

    #[tokio::test]
    async fn alerts_existing_when_configured() {
        let h = harness(true).await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["9"])),
        )
        .await;
        watch(&h.store, None).await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].alerts, 1);
        assert_eq!(h.notifier.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_site_that_changes_its_page_is_reported_and_not_announced() {
        let h = harness(false).await;
        watch(&h.store, None).await;
        no_robots(&h.server).await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/usedcars/TOYOTA/SUPRA/"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_string("<html>maintenance</html>"),
            )
            .mount(&h.server)
            .await;
        let report = h.scanner.scan().await;
        assert!(report[&SourceKind::GooNet].error.is_some());
        let health = h
            .store
            .source_health()
            .await
            .unwrap()
            .into_iter()
            .find(|health| health.source == SourceKind::GooNet)
            .expect("the visit was recorded");
        assert_eq!(health.consecutive_failures, 1);
        assert!(health.last_error.is_some());
    }

    #[tokio::test]
    async fn a_failing_search_does_not_cost_the_others_their_alerts() {
        let h = harness(false).await;
        for model in ["altezza", "supra", "vitz"] {
            h.store
                .create_watch(&NewWatch {
                    guild_id: 1,
                    make_id: "toyota".into(),
                    model_id: model.into(),
                    make_name: "Toyota".into(),
                    model_name: model.into(),
                    role_id: None,
                    message: None,
                    filters: Filters::default(),
                    created_by: 7,
                })
                .await
                .unwrap();
        }
        // Supra sits between the two that work, and its page is gone.
        for ids in [&["1"][..], &["2", "1"][..]] {
            h.server.reset().await;
            no_robots(&h.server).await;
            for model in ["ALTEZZA", "VITZ"] {
                let urls: Vec<String> = ids
                    .iter()
                    .map(|id| format!("/usedcars/TOYOTA/{model}/{model}{id}/"))
                    .collect();
                wiremock::Mock::given(wiremock::matchers::path(format!(
                    "/usedcars/TOYOTA/{model}/"
                )))
                .respond_with(
                    wiremock::ResponseTemplate::new(200).set_body_string(page(&urls_as_str(&urls))),
                )
                .mount(&h.server)
                .await;
            }
            let report = h.scanner.scan().await;
            let report = &report[&SourceKind::GooNet];
            assert_eq!(report.searches, 3);
            assert!(
                report
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("Supra") && error.contains("404")),
                "{report:?}"
            );
        }
        let found: Vec<String> = h
            .notifier
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|alert| alert.listing.id.clone())
            .collect();
        assert_eq!(found, ["ALTEZZA2", "VITZ2"]);
    }

    #[tokio::test]
    async fn robots_txt_forbidding_the_pages_skips_the_site() {
        let server = wiremock::MockServer::start().await;
        let base = Url::parse(&server.uri()).unwrap().join("/").unwrap();
        wiremock::Mock::given(wiremock::matchers::path("/robots.txt"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_string("User-agent: *\nDisallow: /usedcars/\n"),
            )
            .mount(&server)
            .await;
        let store = Store::open_in_memory().await.unwrap();
        watch(&store, None).await;
        let notifier = Arc::new(Collect::default());
        let sites = vec![SiteSource {
            source: Box::new(crate::sources::GooNet::with_base(base)),
            fetcher: Arc::new(Fetcher::with_client(
                reqwest::Client::new(),
                "radar-test/1",
                Duration::ZERO,
            )),
            pages: 1,
            respect_robots: true,
        }];
        let scanner =
            Scanner::with_sites(store, catalog(), &config(false), notifier.clone(), sites);
        let report = scanner.scan().await;
        assert!(
            report[&SourceKind::GooNet]
                .error
                .as_deref()
                .is_some_and(|error| error.contains("robots.txt"))
        );
        assert!(notifier.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn servers_without_an_alert_channel_receive_nothing() {
        let h = harness(false).await;
        h.store
            .set_guild_setting(1, crate::store::GuildSetting::AlertChannel(None))
            .await
            .unwrap();
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1"])),
        )
        .await;
        watch(&h.store, None).await;
        h.scanner.scan().await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1", "2"])),
        )
        .await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].new_listings, 1, "{report:?}");
        assert_eq!(report[&SourceKind::GooNet].alerts, 0);
        assert!(h.notifier.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn two_watches_for_one_model_share_one_search() {
        let h = harness(false).await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1"])),
        )
        .await;
        watch(&h.store, None).await;
        watch(&h.store, Some(100)).await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].searches, 1);
    }

    #[tokio::test]
    async fn losing_access_to_the_alert_channel_pauses_alerts_for_that_server() {
        let (h, _) = seeded(false, Arc::new(LockedOut)).await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1", "2"])),
        )
        .await;
        let report = h.scanner.scan().await;
        assert_eq!(report[&SourceKind::GooNet].alerts, 0);
        let settings = h.store.guild_settings(1).await.unwrap();
        assert_eq!(
            settings.alert_channel_id, None,
            "the server stops receiving alerts until it picks a channel again"
        );
        assert_eq!(
            h.store.watch(1).await.unwrap().unwrap().match_count,
            1,
            "the match is still counted"
        );
    }

    #[tokio::test]
    async fn sites_are_visited_on_their_own_schedule() {
        let (mut h, _) = seeded(false, Arc::new(Collect::default())).await;
        // Give the site a two-second schedule.
        let mut quick = config(false);
        quick.scanner.poll_interval = Duration::from_secs(2);
        h.scanner = Scanner::with_sites(
            h.store.clone(),
            catalog(),
            &quick,
            h.notifier.clone(),
            vec![SiteSource {
                source: Box::new(crate::sources::GooNet::with_base(
                    Url::parse(&h.server.uri()).unwrap().join("/").unwrap(),
                )),
                fetcher: Arc::new(Fetcher::with_client(
                    reqwest::Client::new(),
                    "radar-test/1",
                    Duration::ZERO,
                )),
                pages: 1,
                respect_robots: true,
            }],
        );
        // The first tick visits the site while it still shows the old listing.
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1"])),
        )
        .await;
        h.scanner.tick().await;
        serve(
            &h,
            "/usedcars/TOYOTA/SUPRA/",
            &urls_as_str(&listing_urls(&["1", "2"])),
        )
        .await;
        let wait = h.scanner.time_until_next_visit();
        assert!(
            wait > Duration::from_millis(1500) && wait <= Duration::from_secs(2),
            "{wait:?}"
        );
        assert!(h.scanner.tick().await.is_empty(), "nothing is due yet");
        tokio::time::sleep(Duration::from_millis(2100)).await;
        let report = h.scanner.tick().await;
        assert_eq!(report[&SourceKind::GooNet].new_listings, 1);
        assert_eq!(report[&SourceKind::GooNet].alerts, 1);
        assert!(
            h.scanner.tick().await.is_empty(),
            "the waiting time restarted"
        );
    }
    #[tokio::test(start_paused = true)]
    async fn messages_to_a_channel_are_spaced_and_channels_do_not_wait_for_each_other() {
        let pacer = MessagePacer::new(Duration::from_secs(2));
        let start = tokio::time::Instant::now();
        pacer.wait_turn(10).await;
        assert_eq!(
            start.elapsed(),
            Duration::ZERO,
            "the first message to a channel goes out at once"
        );
        pacer.wait_turn(20).await;
        assert_eq!(
            start.elapsed(),
            Duration::ZERO,
            "another channel is not held up"
        );
        pacer.wait_turn(10).await;
        assert_eq!(
            start.elapsed(),
            Duration::from_secs(2),
            "a second message to a channel waits"
        );
        pacer.wait_turn(20).await;
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }
}
