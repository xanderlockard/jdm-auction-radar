//! Adding many watches to a server at once, outside Discord.
//!
//! The Discord dropdowns suit one watch and are slow for fifty. This does
//! what `/watch add` does, as many times as asked: each model is looked up in
//! the catalogue, checked against the sites that are switched on, and saved
//! unless the server already watches it.

use std::fmt;

use crate::catalog::{Catalog, Make, Model};
use crate::domain::SourceKind;
use crate::matching::ANY_MODEL;
use crate::store::{NewWatch, Store, StoreError, Watch};

/// What became of one requested model.
#[derive(Debug)]
pub enum Outcome {
    /// The server did not watch the model before, so a watch was created.
    Created(Watch),
    /// The server already watches exactly this model.
    AlreadyWatched(Watch),
    /// Nothing was saved; the text says why.
    NotAdded(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created(watch) => write!(f, "Watch #{} created: {}", watch.id, watch.label()),
            Self::AlreadyWatched(watch) => {
                write!(f, "Already watched as #{}: {}", watch.id, watch.label())
            }
            Self::NotAdded(reason) => write!(f, "Not added: {reason}"),
        }
    }
}

/// Why watches could not be added.
#[derive(Debug)]
pub enum BatchError {
    /// No make of that name or identifier is in the catalogue.
    UnknownMake(String),
    /// The watches could not be read or saved.
    Store(StoreError),
}

impl fmt::Display for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownMake(name) => write!(f, "no make called `{name}` in the catalogue"),
            Self::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for BatchError {}

impl From<StoreError> for BatchError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Watches added outside Discord have no Discord member to name as the one
/// who created them, so they carry this ID instead.
pub const ADDED_OUTSIDE_DISCORD: u64 = 0;

/// How the model of a watch on every model of a make is named.
const ALL_MODELS: &str = "all models";

/// Adds a watch for each model of `make` that the server does not have yet.
///
/// Each entry of `models` names one model of the make, written as in the
/// catalogue (`Skyline GT-R`), as its identifier (`skyline_gt_r`), or as `all`
/// for every model of the make. A model that no site in `sources` lists is
/// not added, because it could never match a listing.
///
/// # Errors
///
/// Returns [`BatchError::UnknownMake`] when the make is not in the catalogue,
/// and [`BatchError::Store`] when the watches cannot be read or saved.
pub async fn add(
    store: &Store,
    catalog: &Catalog,
    sources: &[SourceKind],
    server: u64,
    make: &str,
    models: &[String],
) -> Result<Vec<Outcome>, BatchError> {
    let make = catalog
        .find(make)
        .ok_or_else(|| BatchError::UnknownMake(make.to_string()))?;
    let keys: Vec<&str> = sources.iter().map(|source| source.key()).collect();
    let mut known: Vec<Watch> = store.watches_for_guild(server).await?;
    let mut outcomes = Vec::with_capacity(models.len());
    for name in models {
        let wanted = name.trim();
        let every = wanted.eq_ignore_ascii_case("all");
        let model = if every { None } else { make.find_model(wanted) };
        if !every && model.is_none() {
            outcomes.push(Outcome::NotAdded(format!(
                "{} {wanted} is not in the catalogue",
                make.name
            )));
            continue;
        }
        let listed = match model {
            Some(model) => sources
                .iter()
                .any(|source| model.source_ids.contains_key(source.key())),
            None => make.models_on_sources(&keys).next().is_some(),
        };
        if !listed {
            let name = model.map_or_else(|| wanted.to_string(), |model| model.name.clone());
            outcomes.push(Outcome::NotAdded(format!(
                "no site that is switched on lists {} {name}",
                make.name
            )));
            continue;
        }
        let id = model.map_or_else(|| ANY_MODEL.to_string(), |model| model.id.clone());
        if let Some(existing) = known
            .iter()
            .find(|watch| watch.make_id == make.id && watch.model_id == id)
        {
            outcomes.push(Outcome::AlreadyWatched(existing.clone()));
            continue;
        }
        let watch = store.create_watch(&draft(server, make, model)).await?;
        known.push(watch.clone());
        outcomes.push(Outcome::Created(watch));
    }
    Ok(outcomes)
}

/// The watch to save for one model of a make, or for every model of it.
fn draft(server: u64, make: &Make, model: Option<&Model>) -> NewWatch {
    NewWatch {
        guild_id: server,
        make_id: make.id.clone(),
        make_name: make.name.clone(),
        model_id: model.map_or_else(|| ANY_MODEL.to_string(), |model| model.id.clone()),
        model_name: model.map_or_else(|| ALL_MODELS.to_string(), |model| model.name.clone()),
        role_id: None,
        message: None,
        filters: Default::default(),
        created_by: ADDED_OUTSIDE_DISCORD,
    }
}

#[cfg(test)]
mod tests {
    use super::add;
    use crate::catalog::Catalog;
    use crate::domain::SourceKind::{self, CarSensor, GooNet, YahooAuctions};
    use crate::store::Store;

    /// The two sites that list most of the shipped catalogue.
    const SITES: [SourceKind; 2] = [CarSensor, YahooAuctions];

    async fn lines(
        store: &Store,
        sources: &[SourceKind],
        server: u64,
        make: &str,
        models: &[&str],
    ) -> Vec<String> {
        let wanted: Vec<String> = models.iter().map(|model| (*model).to_string()).collect();
        add(store, &Catalog::built_in(), sources, server, make, &wanted)
            .await
            .expect("the make is in the catalogue")
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[tokio::test]
    async fn each_model_is_watched_once_per_server() {
        let store = Store::open_in_memory().await.expect("database");
        let added = lines(
            &store,
            &SITES,
            7,
            "Nissan",
            &["Skyline GT-R", "skyline_gt_r", "Skyline", "GT-R"],
        )
        .await;
        assert_eq!(
            added,
            [
                "Watch #1 created: Nissan Skyline GT-R",
                "Already watched as #1: Nissan Skyline GT-R",
                "Watch #2 created: Nissan Skyline",
                "Watch #3 created: Nissan GT-R",
            ]
        );

        // A later call sees what an earlier one saved.
        let again = lines(&store, &SITES, 7, "nissan", &["GT-R"]).await;
        assert_eq!(again, ["Already watched as #3: Nissan GT-R"]);

        // Another server has watches of its own.
        let elsewhere = lines(&store, &SITES, 8, "nissan", &["GT-R"]).await;
        assert_eq!(elsewhere, ["Watch #4 created: Nissan GT-R"]);
    }

    #[tokio::test]
    async fn what_the_switched_on_sites_cannot_search_is_left_out_with_the_reason() {
        let store = Store::open_in_memory().await.expect("database");
        let added = lines(&store, &SITES, 7, "Nissan", &["Aura", "Delorean", "Figaro"]).await;
        assert_eq!(
            added,
            [
                "Not added: no site that is switched on lists Nissan Aura",
                "Not added: Nissan Delorean is not in the catalogue",
                "Watch #1 created: Nissan Figaro",
            ]
        );
        assert_eq!(store.watches_for_guild(7).await.expect("watches").len(), 1);

        // The same model goes in once a site that lists it is switched on.
        let with_goo = lines(&store, &[GooNet], 7, "Nissan", &["Aura"]).await;
        assert_eq!(with_goo, ["Watch #2 created: Nissan Aura"]);

        // One site listing it is enough.
        let yahoo_only = lines(&store, &SITES, 7, "Honda", &["Integra Type R"]).await;
        assert_eq!(yahoo_only, ["Watch #3 created: Honda Integra Type R"]);
    }

    #[tokio::test]
    async fn all_covers_every_model_of_the_make() {
        let store = Store::open_in_memory().await.expect("database");
        let added = lines(&store, &SITES, 7, "Toyota", &["all"]).await;
        assert_eq!(added, ["Watch #1 created: All Toyota models"]);

        // A single model next to it is still a watch of its own, and `all`
        // is not added twice.
        let more = lines(&store, &SITES, 7, "Toyota", &["Supra", "ALL"]).await;
        assert_eq!(
            more,
            [
                "Watch #2 created: Toyota Supra",
                "Already watched as #1: All Toyota models",
            ]
        );
    }

    #[tokio::test]
    async fn a_make_that_is_not_in_the_catalogue_is_an_error() {
        let store = Store::open_in_memory().await.expect("database");
        let result = add(
            &store,
            &Catalog::built_in(),
            &SITES,
            7,
            "DeLorean",
            &["DMC-12".to_string()],
        )
        .await;
        assert_eq!(
            result.expect_err("no such make").to_string(),
            "no make called `DeLorean` in the catalogue"
        );
    }
}
