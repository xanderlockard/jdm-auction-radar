//! Building `catalog/cars.toml` from the model lists the sites publish.
//!
//! `jdm-auction-radar catalog sync` downloads every make's model list from each
//! site that has one, joins the lists model by model, applies the corrections
//! in `catalog/overrides.toml`, and writes the catalogue.
//!
//! The code here is deliberately boring: identifiers are taken from the
//! sites, names are derived by one rule, and everything a rule cannot join is
//! left as separate entries and reported, so a person can add an override.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use serde::Deserialize;
use url::Url;

use crate::domain::SourceKind;
use crate::sources::{Fetcher, RobotsVerdict, SiteModel, Source};

/// How `catalog sync` addresses a site.
#[derive(Debug, Clone)]
pub struct SyncSettings {
    /// Pause between two requests to the same site.
    pub request_spacing: Duration,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            request_spacing: Duration::from_secs(4),
        }
    }
}

/// A make as listed in `catalog/makes.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct MakeSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub ids: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
struct MakesFile {
    #[serde(default)]
    make: Vec<MakeSpec>,
}

/// A correction from `catalog/overrides.toml`. Site identifiers are written at
/// the top level of the entry (`goo_net = "MARK_II"`), so they are collected
/// with `flatten` and checked against the known sites.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Fix {
    pub make: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub hide: bool,
    #[serde(default, flatten)]
    ids: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
struct FixesFile {
    #[serde(default)]
    fix: Vec<Fix>,
}

/// The model lists of every make, per site.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Downloaded {
    /// Make id → (source key → models).
    pub makes: BTreeMap<String, BTreeMap<String, Vec<SiteModel>>>,
    /// Makes a site could not be read; (site, make, reason).
    pub problems: Vec<(String, String, String)>,
}

/// Reads `makes.toml` and `overrides.toml`.
///
/// # Errors
///
/// Returns an error describing the first problem in either file.
pub fn read_catalog_files(
    makes: &str,
    overrides: &str,
) -> Result<(Vec<MakeSpec>, Vec<Fix>), String> {
    let makes: MakesFile =
        toml::from_str(makes).map_err(|err| format!("makes.toml: {}", err.message()))?;
    if makes.make.is_empty() {
        return Err("makes.toml lists no make".to_string());
    }
    let fixes: FixesFile =
        toml::from_str(overrides).map_err(|err| format!("overrides.toml: {}", err.message()))?;
    let mut seen = std::collections::HashSet::new();
    for make in &makes.make {
        if !seen.insert(make.id.clone()) {
            return Err(format!("makes.toml: make `{}` is listed twice", make.id));
        }
        if make.ids.is_empty() {
            return Err(format!(
                "makes.toml: make `{}` has no site identifiers",
                make.id
            ));
        }
    }
    for fix in &fixes.fix {
        if fix.name.is_none() && !fix.hide {
            return Err(format!(
                "overrides.toml: the fix for make `{}` needs a name or `hide = true`",
                fix.make
            ));
        }
        if fix.ids.is_empty() {
            return Err(format!(
                "overrides.toml: the fix for make `{}` names no site identifier",
                fix.make
            ));
        }
        for key in fix.ids.keys() {
            if SourceKind::from_key(key).is_none() {
                return Err(format!(
                    "overrides.toml: `{key}` in the fix for make `{}` is not a site this bot knows",
                    fix.make
                ));
            }
        }
        if !makes.make.iter().any(|make| make.id == fix.make) {
            return Err(format!(
                "overrides.toml: the fix refers to make `{}` which makes.toml does not list",
                fix.make
            ));
        }
    }
    Ok((makes.make, fixes.fix))
}

/// Downloads the model lists of every make from every site that has a model
/// index. The three sites are read at the same time, each one make after the
/// other with its own pacing.
pub async fn download(makes: &[MakeSpec], settings: &SyncSettings) -> Downloaded {
    let sources = crate::sources::all();
    let pick = |kind: SourceKind| -> &dyn Source {
        sources
            .iter()
            .find(|source| source.kind() == kind)
            .expect("every site with a model index is compiled in")
            .as_ref()
    };
    let (goo_net, car_sensor, car_from_japan) = tokio::join!(
        read_site(pick(SourceKind::GooNet), makes, settings),
        read_site(pick(SourceKind::CarSensor), makes, settings),
        read_site(pick(SourceKind::CarFromJapan), makes, settings),
    );
    let mut result = Downloaded::default();
    for (site, lists, problems) in [goo_net, car_sensor, car_from_japan] {
        result.problems.extend(problems);
        for (make, models) in lists {
            result
                .makes
                .entry(make)
                .or_default()
                .insert(site.clone(), models);
        }
    }
    result
}

type SiteRead = (
    String,
    Vec<(String, Vec<SiteModel>)>,
    Vec<(String, String, String)>,
);

async fn read_site(source: &dyn Source, makes: &[MakeSpec], settings: &SyncSettings) -> SiteRead {
    let kind = source.kind();
    let key = kind.key().to_string();
    let agent = crate::sources::default_user_agent(kind);
    let Ok(fetcher) = Fetcher::new(agent, settings.request_spacing) else {
        return (
            key.clone(),
            Vec::new(),
            vec![(key, "*".into(), "could not build the HTTP client".into())],
        );
    };
    let mut lists = Vec::new();
    let mut problems = Vec::new();
    for make in makes.iter().filter(|make| make.ids.contains_key(&key)) {
        let site_id = &make.ids[&key];
        let url = match source.index_url(site_id) {
            Ok(url) => url,
            Err(err) => {
                problems.push((key.clone(), make.id.clone(), err.to_string()));
                continue;
            }
        };
        let models = match read_models(&fetcher, source, &url).await {
            Ok(models) => models,
            Err(err) => {
                problems.push((key.clone(), make.id.clone(), err));
                continue;
            }
        };
        println!("  {kind}: {} models of {}", models.len(), make.name);
        lists.push((make.id.clone(), models));
    }
    (key, lists, problems)
}

async fn read_models(
    fetcher: &Fetcher,
    source: &dyn Source,
    url: &Url,
) -> Result<Vec<SiteModel>, String> {
    if matches!(
        fetcher.robots_verdict(url).await.ok(),
        Some(RobotsVerdict::Disallowed { .. })
    ) {
        return Err(format!("robots.txt forbids fetching {}", url.path()));
    }
    let page = fetcher.get(url).await.map_err(|err| err.to_string())?;
    if !page.is_ok() {
        return Err(format!("HTTP {}", page.status));
    }
    source
        .parse_index(&page.text)
        .map_err(|err| err.to_string())
}

/// The spelling-independent key two sites' entries share when they list the
/// same model: lower case, letters and digits only (so `D:5`, `D 5` and `D-5`
/// agree), shortened words spelled out, roman numerals as digits (so
/// `MARK_II`, `MARKII` and `MARK2` agree), and without the make's own name in
/// front (so Lexus `lexus_rx` and `rx` are the same model).
#[must_use]
pub fn join_key(slug: &str, make_id: &str) -> String {
    /// Words the way some sites shorten them, spelled out.
    fn spelled_out(word: &str) -> &str {
        match word {
            "ii" => "2",
            "iii" => "3",
            "iv" => "4",
            "vi" => "6",
            "viii" => "8",
            "wgn" => "wagon",
            "sed" => "sedan",
            "hyb" => "hybrid",
            "track" => "truck",
            "hatch" => "hatchback",
            "conv" => "convertible",
            other => other,
        }
    }

    /// `midgetii` becomes `midget2`, so a glued roman numeral matches a split
    /// one. Only a letter may sit in front of the numeral.
    fn with_roman_suffix(word: &str) -> String {
        for (numeral, digit) in [
            ("viii", "8"),
            ("iii", "3"),
            ("ii", "2"),
            ("iv", "4"),
            ("vi", "6"),
        ] {
            if word.len() > numeral.len() && word.ends_with(numeral) {
                let stem = &word[..word.len() - numeral.len()];
                if stem.ends_with(|c: char| c.is_ascii_alphabetic()) {
                    return format!("{stem}{digit}");
                }
            }
        }
        word.to_string()
    }

    let make_words: Vec<&str> = make_id.split('-').collect();
    let mut words: Vec<String> = slug
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| with_roman_suffix(spelled_out(word)))
        .collect();

    // Drop the make's own name in front of the model, written as its own word
    // (`lexus_rx`) or glued to it (`mazda6`). A model that is only the make's
    // name keeps it.
    while let Some(first) = words.first().cloned() {
        let glued = make_words.iter().find_map(|make_word| {
            first
                .strip_prefix(make_word)
                .filter(|rest| !rest.is_empty())
        });
        let own_word = words.len() > 1 && make_words.contains(&first.as_str());
        let Some(rest) = glued.or(own_word.then_some("")) else {
            break;
        };
        if rest.is_empty() {
            words.remove(0);
        } else {
            words[0] = rest.to_string();
        }
    }
    words.concat()
}

/// Whether a site's entry stands for "everything else" rather than a model.
#[must_use]
pub fn is_other(model: &SiteModel) -> bool {
    let is_other_word = |word: &str| word == "other" || word == "others";
    model
        .id
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(is_other_word)
        || model
            .name
            .trim()
            .to_lowercase()
            .split_whitespace()
            .any(is_other_word)
}

/// One model of the generated catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub source_ids: BTreeMap<String, String>,
}

/// The generated catalogue, ready to be written.
#[derive(Debug, Default)]
pub struct Generated {
    /// (make spec, models)
    pub makes: Vec<(MakeSpec, Vec<Entry>)>,
    /// Fixes in `overrides.toml` that matched no model.
    pub unmatched_fixes: Vec<String>,
    /// Identifiers in `overrides.toml` that the site's own list does not
    /// have. They are left out of the catalogue.
    pub unlisted_ids: Vec<String>,
    /// Models only one site lists; useful when reviewing a new catalogue.
    pub single_site: Vec<String>,
    /// Models that received a suffix because another model already used
    /// their identifier.
    pub renamed: Vec<String>,
}

/// Joins the downloaded model lists into the catalogue.
#[must_use]
pub fn generate(downloaded: &Downloaded, makes: &[MakeSpec], fixes: &[Fix]) -> Generated {
    let mut out = Generated::default();
    let mut used_fixes = vec![false; fixes.len()];

    for make in makes {
        let per_source = downloaded.makes.get(&make.id).cloned().unwrap_or_default();
        // Each site's entries, in a stable order.
        let mut entries: Vec<(String, SiteModel)> = Vec::new();
        for (key, models) in &per_source {
            for model in models {
                entries.push((key.clone(), model.clone()));
            }
        }

        let make_fixes: Vec<usize> = fixes
            .iter()
            .enumerate()
            .filter(|(_, fix)| fix.make == make.id)
            .map(|(index, _)| index)
            .collect();

        // First pass: group the entries of all sites by a spelling-
        // independent key. Group key → (site key → the site's entry).
        let mut groups: BTreeMap<String, BTreeMap<String, SiteModel>> = BTreeMap::new();
        let mut placed: Vec<(String, String, String)> = Vec::new();
        for (source_key, model) in &entries {
            if is_other(model) {
                continue;
            }
            let slug: String = match SourceKind::from_key(source_key) {
                Some(SourceKind::CarSensor) => {
                    model.alt_name.clone().unwrap_or_else(|| model.id.clone())
                }
                _ => model.id.clone(),
            };
            let group = join_key(&slug, &make.id);
            placed.push((source_key.clone(), model.id.clone(), group.clone()));
            // A site may list a model twice under one key; the first entry is kept.
            groups
                .entry(group)
                .or_default()
                .entry(source_key.clone())
                .or_insert_with(|| model.clone());
        }

        // Second pass: each correction merges every group its identifiers
        // appear in, so sites that spell a model differently end up together.
        for index in &make_fixes {
            let fix = &fixes[*index];
            let targets: BTreeMap<String, ()> = placed
                .iter()
                .filter(|(source_key, id, _)| {
                    fix.ids
                        .get(source_key)
                        .is_some_and(|wanted| wanted.eq_ignore_ascii_case(id))
                })
                .map(|(_, _, group)| (group.clone(), ()))
                .collect();
            if targets.is_empty() {
                continue;
            }
            used_fixes[*index] = true;
            let mut merged: BTreeMap<String, SiteModel> = BTreeMap::new();
            for target in targets.keys() {
                if let Some(members) = groups.remove(target) {
                    for (key, model) in members {
                        merged.entry(key).or_insert(model);
                    }
                }
            }
            groups.insert(format!("fix:{index}"), merged);
        }

        let mut models: Vec<Entry> = Vec::new();
        for (group, members) in groups {
            let fix_index: Option<usize> = group
                .strip_prefix("fix:")
                .and_then(|rest| rest.parse().ok());
            let fix = fix_index.map(|index| &fixes[index]);
            if fix.is_some_and(|fix| fix.hide) {
                continue;
            }

            let goonet = members.get(SourceKind::GooNet.key());
            let carsensor = members.get(SourceKind::CarSensor.key());
            let cfj = members.get(SourceKind::CarFromJapan.key());

            let mut source_ids: BTreeMap<String, String> = members
                .iter()
                .map(|(key, model)| (key.clone(), model.id.clone()))
                .collect();
            // Yahoo! is searched by keyword: the model's Japanese name.
            if let Some(japanese) =
                carsensor.and_then(|model| (!model.name.is_empty()).then(|| model.name.clone()))
            {
                source_ids
                    .entry(SourceKind::YahooAuctions.key().to_string())
                    .or_insert(japanese);
            }
            if let Some(fix) = fix {
                for (key, id) in &fix.ids {
                    // A site without a model list, such as a keyword search,
                    // or one that could not be read cannot confirm the
                    // identifier, so it is taken as written.
                    let unlisted = per_source.get(key).is_some_and(|models| {
                        !models.iter().any(|model| model.id.eq_ignore_ascii_case(id))
                    });
                    if unlisted {
                        out.unlisted_ids
                            .push(format!("make `{}`: {key} does not list `{id}`", make.id));
                    } else {
                        source_ids.insert(key.clone(), id.clone());
                    }
                }
            }

            let (id, name) = match (goonet, carsensor, cfj) {
                (Some(model), _, _) => (
                    model.id.to_lowercase().replace('-', "_"),
                    crate::catalog::display_from_upper(&model.name),
                ),
                (None, Some(model), _) => {
                    let slug = model
                        .alt_name
                        .clone()
                        .unwrap_or_else(|| model.id.to_lowercase());
                    (
                        slug.replace('-', "_"),
                        crate::catalog::display_from_upper(&slug.replace('_', " ").to_uppercase()),
                    )
                }
                (None, None, Some(model)) => (model.id.replace('-', "_"), model.name.clone()),
                // A group has at least one member.
                _ => continue,
            };
            let name = fix.and_then(|fix| fix.name.clone()).unwrap_or(name);
            models.push(Entry {
                id: normalize_id(&id),
                name,
                source_ids,
            });

            if members.len() == 1 {
                let (key, model) = members.iter().next().expect("one member");
                let site =
                    SourceKind::from_key(key).map_or_else(|| key.clone(), |kind| kind.to_string());
                let name = model.alt_name.as_deref().unwrap_or(&model.id);
                out.single_site
                    .push(format!("{} {} ({})", make.name, name, site));
            }
        }
        models.sort_by_key(|a| a.name.to_lowercase());
        // Two groups can end up with the same identifier when sites split a
        // model differently; keep both searchable by telling them apart.
        let mut seen = std::collections::HashSet::new();
        for model in &mut models {
            let base = model.id.clone();
            let mut candidate = base.clone();
            let mut attempt = 2;
            while !seen.insert(candidate.clone()) {
                candidate = format!("{base}_{}", attempt);
                attempt += 1;
            }
            if candidate != base {
                out.renamed
                    .push(format!("{} `{}` became `{}`", make.name, base, candidate));
            }
            model.id = candidate;
        }
        out.makes.push((make.clone(), models));
    }

    // A make no site lists a single model for cannot be searched.
    out.makes.retain(|(_, models)| !models.is_empty());

    out.unmatched_fixes = fixes
        .iter()
        .enumerate()
        .filter(|(index, _)| !used_fixes[*index])
        .map(|(_, fix)| format!("make `{}` ids {:?}", fix.make, fix.ids))
        .collect();
    out
}

/// Catalogue identifiers: lower case, `_` between words, no leading digits
/// problems (digits are fine), nothing but letters, digits, `-` and `_`.
fn normalize_id(id: &str) -> String {
    let cleaned: String = id
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let collapsed = cleaned
        .split('_')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    if collapsed.is_empty() {
        "model".to_string()
    } else {
        collapsed
    }
}

/// Writes the catalogue in the TOML form the bot loads.
#[must_use]
pub fn to_toml(generated: &Generated) -> String {
    fn quote(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// Site keys are plain identifiers, so they are written without quotes.
    fn bare_key(text: &str) -> String {
        if text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            text.to_string()
        } else {
            quote(text)
        }
    }

    let mut out = String::new();
    let date = chrono::Utc::now().format("%Y-%m-%d");
    let _ = writeln!(
        out,
        "# Generated by `jdm-auction-radar catalog sync` on {date} from the model lists the sites publish.\n# Do not edit by hand: put corrections in catalog/overrides.toml and run the command again.\n"
    );
    for (make, models) in &generated.makes {
        let _ = writeln!(out, "[[make]]");
        let _ = writeln!(out, "id = {}", quote(&make.id));
        let _ = writeln!(out, "name = {}", quote(&make.name));
        let ids: Vec<String> = make
            .ids
            .iter()
            .map(|(key, id)| format!("{} = {}", bare_key(key), quote(id)))
            .collect();
        let _ = writeln!(out, "source_ids = {{ {} }}\n", ids.join(", "));
        for model in models {
            let _ = writeln!(out, "[[make.model]]");
            let _ = writeln!(out, "id = {}", quote(&model.id));
            let _ = writeln!(out, "name = {}", quote(&model.name));
            let ids: Vec<String> = model
                .source_ids
                .iter()
                .map(|(key, id)| format!("{} = {}", bare_key(key), quote(id)))
                .collect();
            let _ = writeln!(out, "source_ids = {{ {} }}\n", ids.join(", "));
        }
    }
    out
}

/// A hand-built download, for tests of the joining logic. Each row is
/// (make id, site key, [(site id, site name, alternative name, count)]).
pub type DownloadedRow<'a> = (
    &'a str,
    &'a str,
    &'a [(&'a str, &'a str, Option<&'a str>, Option<u32>)],
);

/// A hand-built download, for tests of the joining logic.
#[must_use]
pub fn downloaded_from(map: &[DownloadedRow<'_>]) -> Downloaded {
    let mut downloaded = Downloaded::default();
    for (make, source_key, models) in map {
        let list: Vec<SiteModel> = models
            .iter()
            .map(|(id, name, alt, count)| SiteModel {
                id: (*id).to_string(),
                name: (*name).to_string(),
                alt_name: alt.map(|alt| alt.to_string()),
                count: (*count),
            })
            .collect();
        downloaded
            .makes
            .entry((*make).to_string())
            .or_default()
            .insert((*source_key).to_string(), list);
    }
    downloaded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn makes() -> Vec<MakeSpec> {
        read_catalog_files(
            include_str!("../catalog/makes.toml"),
            include_str!("../catalog/overrides.toml"),
        )
        .expect("catalog files")
        .0
    }

    fn fixes() -> Vec<Fix> {
        read_catalog_files(
            include_str!("../catalog/makes.toml"),
            include_str!("../catalog/overrides.toml"),
        )
        .expect("catalog files")
        .1
    }

    #[test]
    fn the_shipped_catalog_files_are_valid() {
        assert!(makes().len() >= 15);
        assert!(fixes().iter().any(|fix| fix.hide));
    }

    #[test]
    fn join_keys_ignore_spelling_differences_that_are_not_real() {
        assert_eq!(
            join_key("LAND_CRUISER_70", "toyota"),
            join_key("land-cruiser-70", "toyota")
        );
        assert_eq!(join_key("MARK_II", "toyota"), join_key("mark2", "toyota"));
        assert_eq!(
            join_key("MARKII_BLIT", "toyota"),
            join_key("mark-ii-blit", "toyota")
        );
        assert_eq!(join_key("C-HR", "toyota"), join_key("c_hr", "toyota"));
        assert_eq!(
            join_key("DELICA_D:5", "mitsubishi"),
            join_key("delica_d_5", "mitsubishi")
        );
        assert_eq!(
            join_key("MIDGET_II", "daihatsu"),
            join_key("midgetii", "daihatsu")
        );
        assert_eq!(
            join_key("CEDRIC_WAGON", "nissan"),
            join_key("cedric_wgn", "nissan")
        );
        assert_eq!(
            join_key("DELICA_TRUCK", "mitsubishi"),
            join_key("delica_track", "mitsubishi")
        );
        assert_ne!(
            join_key("LAND_CRUISER_70", "toyota"),
            join_key("LAND_CRUISER_80", "toyota")
        );
    }

    #[test]
    fn join_keys_drop_the_makes_own_name_in_front_of_the_model() {
        assert_eq!(join_key("lexus_rx", "lexus"), join_key("RX", "lexus"));
        assert_eq!(
            join_key("mercedes-benz-c-class", "mercedes-benz"),
            join_key("C_CLASS", "mercedes-benz")
        );
        assert_eq!(
            join_key("mazda6-sedan", "mazda"),
            join_key("mazda6_sedan", "mazda")
        );
        assert_eq!(
            join_key("lexus", "lexus"),
            "lexus",
            "a model with the make's name alone keeps it"
        );
    }

    #[test]
    fn entries_that_stand_for_everything_else_are_recognised() {
        let other = |id: &str, name: &str| SiteModel {
            id: id.into(),
            name: name.into(),
            alt_name: None,
            count: None,
        };
        assert!(is_other(&other("TOYOTA_OTHER", "OTHER")));
        assert!(is_other(&other("toyota-others", "Others")));
        assert!(!is_other(&other("LAND_CRUISER_70", "LAND CRUISER 70")));
        assert!(!is_other(&other("Another", "SOME")));
    }

    #[test]
    fn models_listed_by_every_site_become_one_entry_searched_everywhere() {
        let downloaded = downloaded_from(&[
            ("toyota", "goo_net", &[("SUPRA", "SUPRA", None, Some(127))]),
            (
                "toyota",
                "car_sensor",
                &[("S086", "スープラ", Some("supra"), Some(210))],
            ),
            (
                "toyota",
                "car_from_japan",
                &[("supra", "Supra", None, Some(135))],
            ),
        ]);
        let generated = generate(&downloaded, &makes(), &fixes());
        let (make, models) = generated
            .makes
            .iter()
            .find(|(make, _)| make.id == "toyota")
            .expect("toyota");
        assert_eq!(make.name, "Toyota");
        assert_eq!(models.len(), 1);
        let supra = &models[0];
        assert_eq!(supra.id, "supra");
        assert_eq!(supra.name, "Supra");
        assert_eq!(supra.source_ids["goo_net"], "SUPRA");
        assert_eq!(supra.source_ids["car_sensor"], "S086");
        assert_eq!(supra.source_ids["car_from_japan"], "supra");
        assert_eq!(supra.source_ids["yahoo_auctions"], "スープラ");
        assert!(generated.single_site.is_empty());
    }

    #[test]
    fn a_model_one_site_spells_differently_stays_separate_until_an_override_joins_it() {
        let downloaded = downloaded_from(&[
            (
                "nissan",
                "goo_net",
                &[
                    ("SKYLINE_STATION_WAGON", "SKYLINE STATION WAGON", None, None),
                    ("SILVIA", "SILVIA", None, None),
                ],
            ),
            (
                "nissan",
                "car_sensor",
                &[
                    ("S117", "スカイラインワゴン", Some("skyline_wagon"), None),
                    ("S051", "シルビア", Some("silvia"), None),
                ],
            ),
        ]);
        let generated = generate(&downloaded, &makes(), &[]);
        let models = &generated
            .makes
            .iter()
            .find(|(make, _)| make.id == "nissan")
            .unwrap()
            .1;
        // Without the override, the wagon is two entries; a model every site spells the same is one.
        assert_eq!(
            models
                .iter()
                .filter(|model| model.id.contains("skyline"))
                .count(),
            2
        );
        assert!(models.iter().any(|model| model.id == "silvia"
            && model.source_ids.contains_key("goo_net")
            && model.source_ids.contains_key("car_sensor")));

        let generated = generate(&downloaded, &makes(), &fixes());
        let models = &generated
            .makes
            .iter()
            .find(|(make, _)| make.id == "nissan")
            .unwrap()
            .1;
        let wagon = models
            .iter()
            .find(|model| model.name == "Skyline Wagon")
            .expect("joined");
        assert_eq!(wagon.source_ids["goo_net"], "SKYLINE_STATION_WAGON");
        assert_eq!(wagon.source_ids["car_sensor"], "S117");
        assert_eq!(
            models
                .iter()
                .filter(|model| model.id.contains("skyline"))
                .count(),
            1,
            "the separate spelling is gone"
        );
    }

    #[test]
    fn hidden_models_are_left_out() {
        let downloaded = downloaded_from(&[(
            "toyota",
            "goo_net",
            &[
                ("TOYOTA_OTHER", "OTHER", None, None),
                ("SUPRA", "SUPRA", None, None),
            ],
        )]);
        let generated = generate(&downloaded, &makes(), &fixes());
        let models = &generated
            .makes
            .iter()
            .find(|(make, _)| make.id == "toyota")
            .unwrap()
            .1;
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "supra");
    }

    #[test]
    fn overrides_that_match_nothing_are_reported() {
        let downloaded =
            downloaded_from(&[("toyota", "goo_net", &[("SUPRA", "SUPRA", None, None)])]);
        let generated = generate(&downloaded, &makes(), &fixes());
        assert!(!generated.unmatched_fixes.is_empty());
        assert!(
            generated
                .unmatched_fixes
                .iter()
                .any(|text| text.contains("MARK_II"))
        );
    }

    #[test]
    fn an_override_cannot_add_an_identifier_the_site_does_not_list() {
        let fixes = read_catalog_files(
            include_str!("../catalog/makes.toml"),
            "[[fix]]\nmake = \"toyota\"\nname = \"GR Yaris\"\ngoo_net = \"GR_YARIS\"\n\
             car_from_japan = \"gr-yaris\"\nyahoo_auctions = \"GRヤリス\"\n",
        )
        .expect("valid")
        .1;
        let downloaded = downloaded_from(&[
            ("toyota", "goo_net", &[("GR_YARIS", "GR YARIS", None, None)]),
            (
                "toyota",
                "car_from_japan",
                &[("yaris", "Yaris", None, None)],
            ),
        ]);
        let generated = generate(&downloaded, &makes(), &fixes);
        let models = &generated.makes[0].1;
        let yaris = models
            .iter()
            .find(|model| model.name == "GR Yaris")
            .expect("GR Yaris");
        assert_eq!(yaris.source_ids["goo_net"], "GR_YARIS");
        assert_eq!(
            yaris.source_ids["yahoo_auctions"], "GRヤリス",
            "a keyword cannot be checked, so it is kept"
        );
        assert!(!yaris.source_ids.contains_key("car_from_japan"));
        assert_eq!(generated.unlisted_ids.len(), 1);
        assert!(generated.unlisted_ids[0].contains("gr-yaris"));
    }

    #[test]
    fn the_written_catalogue_loads_back_and_makes_are_in_name_order() {
        let downloaded = downloaded_from(&[
            (
                "nissan",
                "goo_net",
                &[
                    ("SKYLINE", "SKYLINE", None, None),
                    ("FAIRLADY_Z", "FAIRLADY Z", None, None),
                ],
            ),
            (
                "toyota",
                "car_from_japan",
                &[("supra", "Supra", None, None)],
            ),
        ]);
        let generated = generate(&downloaded, &makes(), &[]);
        let text = to_toml(&generated);
        let catalog = crate::catalog::Catalog::from_toml(&text).expect("valid catalogue");
        let names: Vec<&str> = catalog
            .makes()
            .iter()
            .map(|make| make.name.as_str())
            .collect();
        assert_eq!(names, ["Nissan", "Toyota"]);
        let (_, supra) = catalog.model("toyota", "supra").expect("supra");
        assert_eq!(supra.name, "Supra");
        assert_eq!(supra.source_id("car_from_japan"), Some("supra"));
        let (_, z) = catalog.model("nissan", "fairlady_z").expect("fairlady z");
        assert_eq!(z.name, "Fairlady Z");
    }

    #[test]
    fn identifiers_are_cleaned_for_urls_and_custom_ids() {
        assert_eq!(normalize_id("C+pod"), "c_pod");
        assert_eq!(normalize_id("2000GT"), "2000gt");
        assert_eq!(normalize_id("bZ4X"), "bz4x");
        assert_eq!(normalize_id("___"), "model");
    }

    #[test]
    fn bad_catalog_files_are_rejected_with_a_reason() {
        let error =
            read_catalog_files("[[make]]\nid = \"a\"\nname = \"A\"\n", "").expect_err("no ids");
        assert!(error.contains("no site identifiers"), "{error}");
        let error = read_catalog_files(
            "[[make]]\nid = \"a\"\nname = \"A\"\nids = { goo_net = \"A\" }\n",
            "[[fix]]\nmake = \"a\"\n",
        )
        .expect_err("empty fix");
        assert!(error.contains("needs a name"), "{error}");
        let error = read_catalog_files(
            "[[make]]\nid = \"a\"\nname = \"A\"\nids = { goo_net = \"A\" }\n[[make]]\nid = \"a\"\nname = \"A\"\nids = { goo_net = \"A\" }\n",
            "",
        )
        .expect_err("twice");
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn a_fix_may_be_hidden_without_a_name() {
        let fixes = read_catalog_files(
            "[[make]]\nid = \"a\"\nname = \"A\"\nids = { goo_net = \"A\" }\n",
            "[[fix]]\nmake = \"a\"\nhide = true\ngoo_net = \"OTHER\"\n",
        )
        .expect("valid")
        .1;
        assert!(fixes[0].hide);
    }
}
