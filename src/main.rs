//! The command line entry point.
//!
//! ```text
//! jdm-auction-radar            start the bot (needs config.toml and a token)
//! jdm-auction-radar init       write a config.toml to edit
//! jdm-auction-radar doctor     check the setup, optionally against the sites
//! jdm-auction-radar scan       check every site once and print the alerts
//! jdm-auction-radar probe      look up one model on the sites
//! jdm-auction-radar catalog sync   rebuild the make/model catalogue
//! jdm-auction-radar watch add     add watches outside Discord, many at once
//! jdm-auction-radar watch list    print a server's watches
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::{Args, Parser, Subcommand};
use jdm_auction_radar::alert::Alert;
use jdm_auction_radar::catalog::Catalog;
use jdm_auction_radar::config::{Config, ConfigError};
use jdm_auction_radar::domain::{Listing, SourceKind};
use jdm_auction_radar::scanner::{Notifier, Scanner, SendError};
use jdm_auction_radar::sources::{
    FetchError, Fetcher, RobotsVerdict, SearchResults, Source, Target,
};
use jdm_auction_radar::store::Store;

#[derive(Parser)]
#[command(name = "jdm-auction-radar", version, about)]
struct Cli {
    /// The configuration file to use.
    #[arg(long, global = true, default_value = "config.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the bot.
    Run,
    /// Write a config.toml to edit (does not overwrite an existing file).
    Init,
    /// Check the setup; with --online, also the sites and the bot token.
    Doctor {
        /// Also contact every enabled site once, and Discord.
        #[arg(long)]
        online: bool,
    },
    /// Check every enabled site once and print the alerts instead of posting them.
    Scan,
    /// Look up one model on the sites and print what is listed.
    Probe(Probe),
    /// Build the make/model catalogue from the sites' model lists.
    Catalog {
        #[command(subcommand)]
        action: CatalogAction,
    },
    /// Add watches outside Discord, many at once, or list them.
    Watch {
        #[command(subcommand)]
        action: WatchAction,
    },
}

#[derive(Args)]
struct Probe {
    /// The make, e.g. Toyota.
    #[arg(long)]
    make: String,
    /// The model, e.g. Supra. Use "all" for every model of the make.
    #[arg(long, default_value = "all")]
    model: String,
    /// Only this site (car_sensor, car_from_japan, goo_net, yahoo_auctions).
    #[arg(long)]
    source: Vec<String>,
    /// Print the listings as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum CatalogAction {
    /// Download the model lists and write the catalogue.
    Sync {
        /// Where to write the catalogue.
        #[arg(long, default_value = "catalog/cars.toml")]
        out: PathBuf,
        /// Pause between two requests to the same site, e.g. `4s`.
        #[arg(long, default_value = "4s")]
        spacing: String,
        /// Also save the downloaded model lists here, as JSON.
        #[arg(long)]
        save_raw: Option<PathBuf>,
        /// Build from model lists saved with `--save-raw` instead of
        /// downloading them again.
        #[arg(long)]
        from_raw: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum WatchAction {
    /// Add a watch for each model given. Meant for adding many at once.
    Add(AddWatches),
    /// Print the watches of one server, or of every server.
    List {
        /// The Discord server (its ID). Left out: every server.
        #[arg(long)]
        server: Option<u64>,
    },
}

#[derive(Args)]
struct AddWatches {
    /// The Discord server to add the watches to (its ID).
    #[arg(long)]
    server: u64,
    /// The make, as the catalogue names it or as its identifier: Nissan, nissan.
    #[arg(long)]
    make: String,
    /// A model of the make, by name (Skyline GT-R) or by identifier (skyline_gt_r).
    /// Repeat the option for each model. `all` watches every model of the make.
    #[arg(long, required = true)]
    model: Vec<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The log goes to the error output, so that what a command prints, such
    // as the JSON of `probe`, can be passed on to another program.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("info,jdm_auction_radar=debug")
            }),
        )
        .init();
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Run);
    let result = match command {
        Command::Run => run(&cli.config).await,
        Command::Init => init(&cli.config),
        Command::Doctor { online } => doctor(&cli.config, online).await,
        Command::Scan => scan(&cli.config).await,
        Command::Probe(args) => run_probe(&cli.config, &args).await,
        Command::Catalog { action } => catalog(action).await,
        Command::Watch { action } => watch_command(&cli.config, action).await,
    };
    // Configuration problems are common and expected; print them plainly.
    match result {
        Err(err)
            if err.is::<ConfigError>()
                || err.root_cause().downcast_ref::<ConfigError>().is_some() =>
        {
            bail!("configuration problem: {}", err.root_cause())
        }
        other => other,
    }
}

fn load_config(path: &Path) -> anyhow::Result<Config> {
    if !path.exists() {
        bail!(
            "configuration problem: {} was not found. Run `jdm-auction-radar init` to create it.",
            path.display()
        );
    }
    let known: Vec<&str> = SourceKind::ALL.iter().map(|kind| kind.key()).collect();
    Ok(Config::load(path, &known)?)
}

fn init(path: &Path) -> anyhow::Result<()> {
    if path.exists() {
        bail!("{} already exists; edit it directly", path.display());
    }
    std::fs::write(path, include_str!("../config.example.toml"))
        .with_context(|| format!("writing {}", path.display()))?;
    println!(
        "Wrote {}. Edit it, then set the bot token and run the bot again.",
        path.display()
    );
    Ok(())
}

fn token(config: &Config, base_dir: &Path) -> anyhow::Result<String> {
    Ok(jdm_auction_radar::config::resolve_token(config, base_dir)?)
}

async fn open_store(config: &Config, base_dir: &Path) -> anyhow::Result<Store> {
    let path = base_dir.join(&config.storage.path);
    let store = Store::open(&path).await?;
    println!("Database: {}", path.display());
    Ok(store)
}

async fn run(config_path: &Path) -> anyhow::Result<()> {
    let base_dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let config = load_config(config_path)?;
    let token = token(&config, base_dir)?;
    let catalog = Catalog::built_in();
    let store = open_store(&config, base_dir).await?;
    let sources = SourceKind::ALL
        .iter()
        .filter(|kind| config.source(kind.key()).enabled)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if sources.is_empty() {
        println!(
            "No site is enabled in {}. The bot will start, but it has nothing to check.",
            config_path.display()
        );
    } else {
        println!(
            "Checking {} every {}.",
            sources.join(", "),
            jdm_auction_radar::config::format_duration(config.scanner.poll_interval)
        );
    }
    let http = jdm_auction_radar::discord::http_client(&token, None);
    jdm_auction_radar::discord::run(http, store, catalog, config).await
}

/// Prints alerts to the terminal instead of posting them.
struct Console;

#[async_trait::async_trait]
impl Notifier for Console {
    async fn send(&self, alert: &Alert) -> Result<(), SendError> {
        println!(
            "{}\n  {}\n  {}",
            alert.text, alert.listing.title, alert.listing.url
        );
        Ok(())
    }
}

async fn scan(config_path: &Path) -> anyhow::Result<()> {
    let base_dir = base_dir(config_path);
    let config = load_config(config_path)?;
    let store = open_store(&config, &base_dir).await?;
    let scanner = Scanner::new(store, Catalog::built_in(), &config, Arc::new(Console));
    let report = scanner.scan().await;
    if report.is_empty() {
        println!("Nothing was checked: no site is enabled, or there is no watch yet.");
    }
    for (source, result) in report {
        match &result.error {
            Some(error) => println!("{source}: FAILED: {error}"),
            None => println!(
                "{source}: {} searches, {} listings seen, {} new, {} alerts",
                result.searches, result.listings_seen, result.new_listings, result.alerts
            ),
        }
    }
    Ok(())
}

/// `watch add` and `watch list`: watches outside Discord.
async fn watch_command(config_path: &Path, action: WatchAction) -> anyhow::Result<()> {
    let base_dir = base_dir(config_path);
    let config = load_config(config_path)?;
    let store = open_store(&config, &base_dir).await?;
    match action {
        WatchAction::Add(args) => {
            let enabled: Vec<SourceKind> = SourceKind::ALL
                .iter()
                .copied()
                .filter(|kind| config.source(kind.key()).enabled)
                .collect();
            let outcomes = jdm_auction_radar::batch::add(
                &store,
                &Catalog::built_in(),
                &enabled,
                args.server,
                &args.make,
                &args.model,
            )
            .await?;
            let mut missing = 0usize;
            for outcome in &outcomes {
                println!("{outcome}");
                if matches!(outcome, jdm_auction_radar::batch::Outcome::NotAdded(_)) {
                    missing += 1;
                }
            }
            if missing > 0 {
                bail!("{missing} of {} models could not be added", outcomes.len());
            }
        }
        WatchAction::List { server } => {
            let servers: Vec<u64> = match server {
                Some(server) => vec![server],
                None => store.servers().await?,
            };
            if servers.is_empty() {
                println!("No server has watches yet.");
            }
            for server in servers {
                let watches = store.watches_for_guild(server).await?;
                println!("Server {server}: {} watches", watches.len());
                for watch in &watches {
                    let state = if watch.enabled { "" } else { " (paused)" };
                    println!(
                        "  #{}  {}{state}  {} found",
                        watch.id,
                        watch.label(),
                        watch.match_count
                    );
                }
            }
        }
    }
    Ok(())
}

fn base_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

async fn doctor(config_path: &Path, online: bool) -> anyhow::Result<()> {
    let base_dir = base_dir(config_path);
    let mut problems = 0u32;
    println!("Config: {}", config_path.display());
    let config = match load_config(config_path) {
        Ok(config) => config,
        Err(err) => {
            println!("  problem: {err}");
            return Ok(());
        }
    };
    let enabled: Vec<SourceKind> = SourceKind::ALL
        .iter()
        .copied()
        .filter(|kind| config.source(kind.key()).enabled)
        .collect();
    println!(
        "Sites enabled: {}",
        if enabled.is_empty() {
            "none".to_string()
        } else {
            enabled
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    if enabled.is_empty() {
        println!("  problem: enable at least one site under [sources]");
        problems += 1;
    }
    let token = match token(&config, &base_dir) {
        Ok(token) => token,
        Err(err) => {
            println!("Bot token: not found\n  problem: {err}");
            problems += 1;
            String::new()
        }
    };
    if !token.is_empty() {
        println!("Bot token: found");
    }
    if let Err(err) = open_store(&config, &base_dir).await {
        println!("  problem: {err}");
        problems += 1;
    }
    if !online {
        println!("Run with --online to also contact Discord and every enabled site once.");
        return finish(problems);
    }
    if !token.is_empty() {
        let http = jdm_auction_radar::discord::http_client(&token, None);
        match http.get_current_application_info().await {
            Ok(app) => println!("Discord: bot `#{}` can connect", app.id),
            Err(err) => {
                println!("Discord: problem: the token was not accepted ({err})");
                problems += 1;
            }
        }
    }
    let catalog = Catalog::built_in();
    for kind in enabled {
        let source = jdm_auction_radar::sources::all()
            .into_iter()
            .find(|s| s.kind() == kind)
            .expect("known source");
        let settings = config.source(kind.key());
        let agent = settings
            .user_agent
            .clone()
            .unwrap_or_else(|| jdm_auction_radar::sources::default_user_agent(kind).to_string());
        let identity = match jdm_auction_radar::sources::classify_user_agent(&agent) {
            jdm_auction_radar::sources::Identity::OwnName => "the bot's own name".to_string(),
            jdm_auction_radar::sources::Identity::Browser => "a desktop browser's".to_string(),
            jdm_auction_radar::sources::Identity::Custom => {
                "a custom one from config.toml".to_string()
            }
        };
        println!("{kind}: identifies itself with {identity}");
        let Ok(fetcher) = Fetcher::new(&agent, config.scanner.request_spacing) else {
            println!("{kind}: problem: could not build the HTTP client");
            problems += 1;
            continue;
        };
        // robots.txt rules are per page, so check a real listing page.
        let sample = catalog
            .makes()
            .iter()
            .flat_map(|make| make.models.iter().map(move |model| (make, model)))
            .find_map(|(make, model)| {
                // Keyword-searched sites know models but not makes.
                let make_id = make.source_id(kind.key()).unwrap_or_default();
                let model_id = model.source_id(kind.key())?;
                source
                    .page_urls(
                        &Target {
                            make: make_id.to_string(),
                            model: model_id.to_string(),
                        },
                        1,
                    )
                    .ok()?
                    .into_iter()
                    .next()
            });
        let Some(sample) = sample else {
            println!("{kind}: problem: the catalogue has no model for this site");
            problems += 1;
            continue;
        };
        let verdict = match fetcher.robots_verdict(&sample).await {
            Ok(verdict) => verdict,
            Err(err) => {
                println!("{kind}: problem: {err}");
                problems += 1;
                continue;
            }
        };
        match verdict {
            RobotsVerdict::Disallowed { rule } => {
                println!("{kind}: skipped, robots.txt forbids the listing pages (`{rule}`)");
                problems += 1;
            }
            RobotsVerdict::Allowed => println!("{kind}: robots.txt allows the listing pages"),
        }
    }
    finish(problems)
}

fn finish(problems: u32) -> anyhow::Result<()> {
    if problems == 0 {
        println!("Everything looks ready.");
    } else {
        println!("{problems} problem(s) found.");
    }
    Ok(())
}

async fn run_probe(config_path: &Path, probe: &Probe) -> anyhow::Result<()> {
    // Trying a site needs no configuration, but one that exists counts.
    let config = if config_path.exists() {
        Some(load_config(config_path)?)
    } else {
        None
    };
    let spacing = config.as_ref().map_or(Duration::from_secs(4), |config| {
        config.scanner.request_spacing
    });
    let catalog = Catalog::built_in();
    let make = catalog
        .find(&probe.make)
        .with_context(|| format!("no make called `{}` in the catalogue", probe.make))?;
    let model: Option<&jdm_auction_radar::catalog::Model> =
        if probe.model.eq_ignore_ascii_case("all") {
            None
        } else {
            Some(
                make.find_model(&probe.model)
                    .with_context(|| format!("no {} model called `{}`", make.name, probe.model))?,
            )
        };
    let models: Vec<&jdm_auction_radar::catalog::Model> = model.into_iter().collect();
    let models = if models.is_empty() {
        make.models.iter().collect()
    } else {
        models
    };
    let wanted: Vec<SourceKind> = if probe.source.is_empty() {
        SourceKind::ALL.to_vec()
    } else {
        probe
            .source
            .iter()
            .map(|key| SourceKind::from_key(key).with_context(|| format!("unknown site `{key}`")))
            .collect::<Result<_, _>>()?
    };
    let mut everything: Vec<Listing> = Vec::new();
    let mut failures = 0usize;
    for kind in wanted {
        let source = jdm_auction_radar::sources::all()
            .into_iter()
            .find(|s| s.kind() == kind)
            .expect("known source");
        let agent = config
            .as_ref()
            .and_then(|config| config.source(kind.key()).user_agent)
            .unwrap_or_else(|| jdm_auction_radar::sources::default_user_agent(kind).to_string());
        let fetcher = Fetcher::new(&agent, spacing)?;
        let mut found: Vec<Listing> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        for model in &models {
            let Some(model_id) = model.source_id(kind.key()) else {
                notes.push(format!("{}: not listed on this site", model.name));
                continue;
            };
            let make_id = make.source_id(kind.key()).unwrap_or_default();
            let target = Target {
                make: make_id.to_string(),
                model: model_id.to_string(),
            };
            // One model that fails says nothing about the next one.
            match probe_model(source.as_ref(), &fetcher, &target).await {
                Ok(parsed) => {
                    if let Some(total_on_site) = parsed.total {
                        notes.push(format!(
                            "{}: {} listed on the site",
                            model.name, total_on_site
                        ));
                    }
                    found.extend(parsed.listings);
                }
                Err(err) => {
                    failures += 1;
                    notes.push(format!("{}: FAILED: {err}", model.name));
                    // The client has retried already, so the site is down.
                    if err.is::<FetchError>() {
                        break;
                    }
                }
            }
        }
        if probe.json {
            for note in &notes {
                eprintln!("{kind}: {note}");
            }
            everything.extend(found);
            continue;
        }
        println!("== {kind} ==");
        for note in &notes {
            println!("  {note}");
        }
        println!("  {} listings read:", found.len());
        for listing in found.iter().take(30) {
            let year = listing
                .year
                .map_or("?".to_string(), |year| year.to_string());
            let price = listing
                .price
                .as_ref()
                .map_or("?".to_string(), ToString::to_string);
            let mileage = listing.mileage_km.map_or("?".to_string(), |km| {
                format!(
                    "{} km",
                    jdm_auction_radar::domain::group_thousands(u64::from(km))
                )
            });
            println!("  {year}  {price:>12}  {mileage:>12}  {}", listing.title);
            println!("        {}", listing.url);
        }
        everything.extend(found);
    }
    if probe.json {
        println!("{}", serde_json::to_string_pretty(&everything)?);
    }
    if failures > 0 {
        bail!("{failures} lookup(s) failed");
    }
    if !probe.json && everything.is_empty() {
        bail!("no listings were read");
    }
    Ok(())
}

/// Reads the first result page of one model on one site.
async fn probe_model(
    source: &dyn Source,
    fetcher: &Fetcher,
    target: &Target,
) -> anyhow::Result<SearchResults> {
    let url = source.page_urls(target, 1)?.remove(0);
    if let RobotsVerdict::Disallowed { rule } = fetcher.robots_verdict(&url).await? {
        bail!("robots.txt forbids the listing pages (`{rule}`)");
    }
    let page = fetcher.get(&url).await?;
    if !page.is_ok() {
        bail!("{} answered HTTP {}", url.path(), page.status);
    }
    Ok(source.parse_page(&page.url, &page.text)?)
}

async fn catalog(action: CatalogAction) -> anyhow::Result<()> {
    let CatalogAction::Sync {
        out,
        spacing,
        save_raw,
        from_raw,
    } = action;
    let spacing = humantime::parse_duration(&spacing)?;
    let makes =
        std::fs::read_to_string("catalog/makes.toml").context("run this in the project folder")?;
    let overrides = std::fs::read_to_string("catalog/overrides.toml")?;
    let (makes, fixes) = jdm_auction_radar::catalog_sync::read_catalog_files(&makes, &overrides)
        .map_err(|err| anyhow::anyhow!(err))?;
    let downloaded = match from_raw {
        Some(path) => serde_json::from_str(&std::fs::read_to_string(path)?)?,
        None => {
            println!("Reading model lists from the sites...");
            let downloaded = jdm_auction_radar::catalog_sync::download(
                &makes,
                &jdm_auction_radar::catalog_sync::SyncSettings {
                    request_spacing: spacing,
                },
            )
            .await;
            if let Some(path) = save_raw {
                std::fs::write(&path, serde_json::to_string_pretty(&downloaded)?)?;
                println!("Saved the model lists to {}", path.display());
            }
            downloaded
        }
    };
    for (site, make, problem) in &downloaded.problems {
        println!("  could not read {make} on {site}: {problem}");
    }
    let generated = jdm_auction_radar::catalog_sync::generate(&downloaded, &makes, &fixes);
    let total: usize = generated.makes.iter().map(|(_, models)| models.len()).sum();
    println!("{} makes, {total} models", generated.makes.len());
    for text in &generated.unmatched_fixes {
        println!("  override matched nothing: {text}");
    }
    for text in &generated.renamed {
        println!("  identifier taken twice: {text}");
    }
    std::fs::write(&out, jdm_auction_radar::catalog_sync::to_toml(&generated))?;
    // The catalogue is compiled into the bot, so the new one needs a build.
    if out == Path::new("catalog/cars.toml") {
        println!(
            "Wrote {}. Run `cargo build --release` to use it in the bot.",
            out.display()
        );
    } else {
        println!("Wrote {}", out.display());
    }
    Ok(())
}
