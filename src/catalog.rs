//! The make/model catalogue that drives the Discord dropdowns and maps every
//! model to the identifier each site uses in its URLs.
//!
//! The shipped catalogue lives in `catalog/cars.toml`. It is generated from the
//! model lists the sites publish themselves (run `jdm-auction-radar catalog
//! sync` to refresh it), so a model's name and identifiers are never guessed.
//!
//! ```toml
//! [[make]]
//! id = "toyota"
//! name = "Toyota"
//! source_ids = { goo_net = "TOYOTA", car_sensor = "TO" }
//!
//! [[make.model]]
//! id = "supra"
//! name = "Supra"
//! source_ids = { goo_net = "SUPRA", car_sensor = "S086" }
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::LazyLock;

use regex_lite::Regex;
use serde::Deserialize;

/// The catalogue shipped with the bot.
pub const BUILT_IN: &str = include_str!("../catalog/cars.toml");

/// A problem with a catalogue file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogError(String);

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CatalogError {}

/// A car manufacturer known to the bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Make {
    /// Stable identifier, e.g. `toyota`.
    pub id: String,
    /// Name shown in Discord, e.g. `Toyota`.
    pub name: String,
    /// Identifier per source, keyed by source key (e.g. `goo_net` → `TOYOTA`).
    pub source_ids: BTreeMap<String, String>,
    /// Models, alphabetical by name.
    pub models: Vec<Model>,
}

impl Make {
    /// The identifier a source uses for this make, if the site has it.
    #[must_use]
    pub fn source_id(&self, source_key: &str) -> Option<&str> {
        self.source_ids.get(source_key).map(String::as_str)
    }

    /// A model of this make by its identifier (`supra`), by its name in any
    /// letter case (`Supra`) or by another spelling of it (`GT R` for `GT-R`).
    #[must_use]
    pub fn find_model(&self, text: &str) -> Option<&Model> {
        let wanted = text.trim().to_lowercase();
        self.models
            .iter()
            .find(|model| model.id == wanted || model.spellings().contains(&wanted))
    }

    /// Models that at least one of the given sources can search.
    pub fn models_on_sources<'a>(
        &'a self,
        source_keys: &'a [&'a str],
    ) -> impl Iterator<Item = &'a Model> + 'a {
        self.models.iter().filter(move |model| {
            source_keys
                .iter()
                .any(|key| model.source_ids.contains_key(*key))
        })
    }
}

/// A model (or model series) known to the bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// Stable identifier, unique within its make, e.g. `supra`.
    pub id: String,
    /// Name shown in Discord, e.g. `Supra`.
    pub name: String,
    /// Identifier per source, keyed by source key (e.g. `car_sensor` → `S086`).
    pub source_ids: BTreeMap<String, String>,
    /// Extra spellings that also refer to this model.
    pub aliases: Vec<String>,
}

impl Model {
    /// The identifier a source uses for this model, if the site has it.
    #[must_use]
    pub fn source_id(&self, source_key: &str) -> Option<&str> {
        self.source_ids.get(source_key).map(String::as_str)
    }

    /// Every lower-case spelling of the model: its name, the variants derived
    /// from it (see [`spellings`]) and its aliases.
    #[must_use]
    pub fn spellings(&self) -> Vec<String> {
        let mut all = spellings(&self.name);
        for alias in &self.aliases {
            for variant in spellings(alias) {
                if !all.contains(&variant) {
                    all.push(variant);
                }
            }
        }
        all
    }
}

/// Lower-case spellings of a model name used to recognise it in listing text.
/// `Mark II` yields `mark ii`, `mark 2`, `markii` and `mark2`; `GT-R` yields
/// `gt-r`, `gtr` and `gt r`; `Land Cruiser 70` yields `landcruiser 70`.
pub fn spellings(name: &str) -> Vec<String> {
    fn digit(word: &str) -> &str {
        match word {
            "ii" => "2",
            "iii" => "3",
            "iv" => "4",
            "vi" => "6",
            "viii" => "8",
            other => other,
        }
    }

    let plain: Vec<String> = name
        .trim()
        .to_lowercase()
        .replace('_', " ")
        .split(|c: char| c.is_whitespace())
        .flat_map(|word| word.split('-').map(str::to_string).collect::<Vec<_>>())
        .filter(|word| !word.is_empty())
        .collect();
    let with_digits: Vec<String> = plain.iter().map(|word| digit(word).to_string()).collect();

    // Words run together, numbers stay apart: `land cruiser 70` → `landcruiser 70`.
    let run_words_together = |words: &[String]| -> String {
        let mut out = String::new();
        for word in words {
            let apart = word.chars().next().is_some_and(|c| c.is_ascii_digit());
            if !out.is_empty() && (apart || out.ends_with(|c: char| c.is_ascii_digit())) {
                out.push(' ');
            }
            out.push_str(word);
        }
        out
    };

    // The name as written, with hyphens, is a spelling too.
    let hyphenated: String = name
        .trim()
        .to_lowercase()
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let candidates = [
        hyphenated,
        plain.join(" "),
        with_digits.join(" "),
        run_words_together(&plain),
        run_words_together(&with_digits),
        plain.concat(),
        with_digits.concat(),
    ];
    let mut out: Vec<String> = Vec::new();
    for candidate in candidates {
        if !candidate.is_empty() && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// A catalogue file: a list of makes, written as `[[make]]` tables.
#[derive(Debug, Deserialize)]
struct RawCatalog {
    make: Vec<RawMake>,
}

/// One make with its models, as written in a catalogue file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMake {
    id: String,
    name: String,
    #[serde(default)]
    source_ids: BTreeMap<String, String>,
    #[serde(default, rename = "model")]
    models: Vec<RawModel>,
}

/// One model as written in a catalogue file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModel {
    id: String,
    name: String,
    #[serde(default)]
    source_ids: BTreeMap<String, String>,
    #[serde(default)]
    aliases: Vec<String>,
}

static ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]*$").expect("valid regex"));

fn check_id(kind: &str, id: &str, context: &str) -> Result<(), CatalogError> {
    if !ID_PATTERN.is_match(id) {
        return Err(CatalogError(format!(
            "{context}: the {kind} id `{id}` must use only lower-case letters, digits, `-` and `_`"
        )));
    }
    Ok(())
}

/// All makes and models the bot can watch.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    makes: Vec<Make>,
    make_index: HashMap<String, usize>,
}

impl Catalog {
    /// Parses and validates a catalogue in TOML form.
    ///
    /// # Errors
    ///
    /// Returns a description of the first problem found (bad identifiers,
    /// duplicate entries, empty names).
    pub fn from_toml(text: &str) -> Result<Self, CatalogError> {
        let raw: RawCatalog = toml::from_str(text).map_err(|err| {
            CatalogError(format!(
                "the catalogue is not valid TOML: {}",
                err.message()
            ))
        })?;
        Self::from_raw(raw.make)
    }

    fn from_raw(raw: Vec<RawMake>) -> Result<Self, CatalogError> {
        let mut makes: Vec<Make> = Vec::with_capacity(raw.len());

        for make in raw {
            check_id("make", &make.id, "catalogue")?;
            if make.name.trim().is_empty() {
                return Err(CatalogError(format!(
                    "make `{}` has an empty name",
                    make.id
                )));
            }
            if makes.iter().any(|other| other.id == make.id) {
                return Err(CatalogError(format!("make `{}` is listed twice", make.id)));
            }
            for (source, id) in &make.source_ids {
                if id.trim().is_empty() {
                    return Err(CatalogError(format!(
                        "make `{}` has an empty identifier for `{source}`",
                        make.id
                    )));
                }
            }

            let mut models: Vec<Model> = Vec::with_capacity(make.models.len());
            for model in make.models {
                let context = format!("make `{}`, model `{}`", make.id, model.id);
                check_id("model", &model.id, &context)?;
                if model.name.trim().is_empty() {
                    return Err(CatalogError(format!("{context}: the name is empty")));
                }
                if models.iter().any(|other| other.id == model.id) {
                    return Err(CatalogError(format!("{context}: listed twice")));
                }
                for (source, id) in &model.source_ids {
                    if id.trim().is_empty() {
                        return Err(CatalogError(format!(
                            "{context}: the identifier for `{source}` is empty"
                        )));
                    }
                }
                models.push(Model {
                    id: model.id,
                    name: model.name.trim().to_string(),
                    source_ids: model.source_ids,
                    aliases: model
                        .aliases
                        .into_iter()
                        .filter(|alias| !alias.trim().is_empty())
                        .map(|alias| alias.trim().to_string())
                        .collect(),
                });
            }
            // Discord menus are alphabetical, so the file's order does not matter.
            models.sort_by_key(|a| a.name.to_lowercase());

            makes.push(Make {
                id: make.id,
                name: make.name.trim().to_string(),
                source_ids: make.source_ids,
                models,
            });
        }

        makes.sort_by_key(|a| a.name.to_lowercase());
        let make_index = makes
            .iter()
            .enumerate()
            .map(|(position, make)| (make.id.clone(), position))
            .collect();

        Ok(Self { makes, make_index })
    }

    /// The catalogue shipped with the bot.
    ///
    /// # Panics
    ///
    /// Tests cover the shipped file, so a failure here is a build problem and
    /// not something a user can trigger.
    #[must_use]
    pub fn built_in() -> Self {
        Self::from_toml(BUILT_IN).expect("the shipped catalogue must be valid")
    }

    /// All makes, alphabetical by name.
    #[must_use]
    pub fn makes(&self) -> &[Make] {
        &self.makes
    }

    /// A make by identifier.
    #[must_use]
    pub fn make(&self, make_id: &str) -> Option<&Make> {
        self.make_index
            .get(make_id)
            .map(|&position| &self.makes[position])
    }

    /// A make by identifier (`toyota`) or by its name in any letter case
    /// (`Toyota`, `TOYOTA`).
    #[must_use]
    pub fn find(&self, text: &str) -> Option<&Make> {
        let wanted = text.trim();
        self.makes
            .iter()
            .find(|make| make.id == wanted || make.name.eq_ignore_ascii_case(wanted))
    }

    /// A make and one of its models.
    #[must_use]
    pub fn model(&self, make_id: &str, model_id: &str) -> Option<(&Make, &Model)> {
        let make = self.make(make_id)?;
        make.models
            .iter()
            .find(|model| model.id == model_id)
            // A model that was joined with another one keeps its old
            // identifier as an alias, so existing watches still find it.
            .or_else(|| {
                make.models
                    .iter()
                    .find(|model| model.aliases.iter().any(|alias| alias == model_id))
            })
            .map(|model| (make, model))
    }

    /// Models of one make (or of every make) whose spellings contain all words
    /// of `needle`, ignoring case. Used for type-ahead search.
    #[must_use]
    pub fn search(&self, make_id: Option<&str>, needle: &str) -> Vec<(&Make, &Model)> {
        let words: Vec<String> = needle
            .split_whitespace()
            .filter(|word| !word.is_empty())
            .map(|word| word.to_lowercase())
            .collect();
        let makes: Vec<&Make> = match make_id {
            Some(make_id) => self.make(make_id).into_iter().collect(),
            None => self.makes.iter().collect(),
        };
        makes
            .iter()
            .flat_map(|make| make.models.iter().map(move |model| (*make, model)))
            .filter(|(_, model)| {
                let spellings = model.spellings();
                words
                    .iter()
                    .all(|word| spellings.iter().any(|spelling| spelling.contains(word)))
            })
            .collect()
    }
}

/// Upper-case words that are model codes rather than ordinary words, so
/// [`display_from_upper`] leaves them alone.
const CODE_WORDS: &[&str] = &[
    "AMG", "AWD", "B4", "CP", "CS", "CT", "DI", "DOHC", "DX", "EK", "ES", "EV", "EX", "FJ", "FR",
    "FT", "G", "GL", "GP", "GR", "GRMN", "GS", "GSR", "GT", "GTA", "GTF", "GTI", "GTL", "GTP",
    "GTS", "GTV", "GX", "GXL", "HF", "HR", "HS", "II", "III", "ILX", "IS", "IV", "JB", "LBX", "LC",
    "LFA", "LHD", "LM", "LS", "LT", "LX", "MDX", "MU", "NA", "NISMO", "NSX", "NX", "PHV", "PHEV",
    "R", "RDX", "RLX", "RM", "RS", "RT", "RV", "RVR", "RX", "RZ", "S", "SC", "SI", "SOHC", "SP",
    "SPG", "SQ", "SR", "SS", "ST", "STI", "SV", "SZ", "TD", "TL", "TLX", "TRD", "TS", "TSI", "TZ",
    "U", "UX", "V", "VI", "VIII", "VTEC", "VTI", "WRC", "WRX", "XL", "XR", "XT", "XV", "XX", "Z",
    "ZS", "ZR", "ZX",
];

/// Shortened words some sites use in model names, spelled out.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("WGN", "Wagon"),
    ("SED", "Sedan"),
    ("HYB", "Hybrid"),
    ("TRACK", "Truck"),
    ("HATCH", "Hatchback"),
    ("CONV", "Convertible"),
];

/// Turns a site's upper-case model name into a readable one: `MARK_II` becomes
/// `Mark II`, `LAND_CRUISER_70` becomes `Land Cruiser 70`, while codes such as
/// `GT-R`, `GT`, `NSX` and `86` keep their spelling.
#[must_use]
pub fn display_from_upper(name: &str) -> String {
    fn is_code(word: &str) -> bool {
        word.chars().any(|c| c.is_ascii_digit() || c == '-')
            || word.chars().count() == 1
            || CODE_WORDS.contains(&word)
    }

    fn capitalize(word: &str) -> String {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => {
                first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
            }
            None => String::new(),
        }
    }

    fn read_word(word: &str) -> String {
        // `MARKII` and `GTV8` style names: split a roman-numeral suffix off.
        for suffix in ["VIII", "III", "II", "IV", "VI"] {
            if word.len() > suffix.len() && word.ends_with(suffix) && is_code(suffix) {
                let (stem, _) = word.split_at(word.len() - suffix.len());
                if !stem.chars().any(|c| c.is_ascii_digit()) {
                    return format!("{} {}", capitalize(stem), suffix);
                }
            }
        }
        if let Some((_, spelled_out)) = ABBREVIATIONS.iter().find(|(short, _)| *short == word) {
            return (*spelled_out).to_string();
        }
        if is_code(word) {
            word.to_string()
        } else {
            capitalize(word)
        }
    }

    name.split(['_', ' '])
        .filter(|word| !word.is_empty())
        .map(read_word)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> &'static str {
        r#"
[[make]]
id = "toyota"
name = "Toyota"
source_ids = { goo_net = "TOYOTA", car_sensor = "TO" }

[[make.model]]
id = "mark-ii"
name = "Mark II"
source_ids = { goo_net = "MARK_II", car_sensor = "S131" }
aliases = ["Mark 2"]

[[make.model]]
id = "supra"
name = "Supra"
source_ids = { goo_net = "SUPRA", car_sensor = "S086" }

[[make.model]]
id = "trd-86"
name = "TRD 86"
source_ids = { goo_net = "TRD_86" }

[[make]]
id = "nissan"
name = "Nissan"
source_ids = { goo_net = "NISSAN", car_sensor = "NI" }

[[make.model]]
id = "gt-r"
name = "Skyline GT-R"
aliases = ["GT-R", "GTR"]
source_ids = { goo_net = "SKYLINE_GT-R", car_sensor = "S001" }
"#
    }

    #[test]
    fn catalogues_parse_and_sort_alphabetically() {
        let catalog = Catalog::from_toml(sample()).expect("valid catalogue");
        let names: Vec<&str> = catalog
            .makes()
            .iter()
            .map(|make| make.name.as_str())
            .collect();
        assert_eq!(names, ["Nissan", "Toyota"]);

        let toyota = catalog.make("toyota").expect("toyota");
        let names: Vec<&str> = toyota
            .models
            .iter()
            .map(|model| model.name.as_str())
            .collect();
        assert_eq!(names, ["Mark II", "Supra", "TRD 86"]);
    }

    #[test]
    fn identifiers_resolve_per_source() {
        let catalog = Catalog::from_toml(sample()).expect("valid catalogue");
        let (_, supra) = catalog.model("toyota", "supra").expect("supra");
        assert_eq!(supra.source_id("goo_net"), Some("SUPRA"));
        assert_eq!(supra.source_id("car_sensor"), Some("S086"));
        assert_eq!(supra.source_id("unknown"), None);

        let (_, trd) = catalog.model("toyota", "trd-86").expect("trd 86");
        assert_eq!(trd.source_id("car_sensor"), None);

        let searchable: Vec<&str> = catalog
            .make("toyota")
            .expect("toyota")
            .models_on_sources(&["car_sensor"])
            .map(|model| model.name.as_str())
            .collect();
        assert_eq!(searchable, ["Mark II", "Supra"]);
    }

    #[test]
    fn search_matches_names_and_aliases_in_any_casing() {
        let catalog = Catalog::from_toml(sample()).expect("valid catalogue");
        let hits = catalog.search(Some("toyota"), "MARK 2");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.name, "Mark II");

        let hits = catalog.search(None, "gtr");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.id, "gt-r");

        assert!(catalog.search(None, "  ").len() == 4);
    }

    #[test]
    fn search_ignores_underscores_and_extra_spaces() {
        let catalog = Catalog::from_toml(sample()).expect("valid catalogue");
        assert_eq!(catalog.search(None, "markii").len(), 1);
        assert_eq!(catalog.search(None, "skyline  gt-r").len(), 1);
    }

    #[test]
    fn the_shipped_catalogue_is_valid_and_has_the_popular_jdm_models() {
        let catalog = Catalog::built_in();
        assert!(
            catalog.makes().len() >= 15,
            "the shipped catalogue has the main makes"
        );
        // (make, the model's name on Goo-net, the model's series on CARSENSOR)
        for (make_id, goo_net, car_sensor) in [
            ("toyota", "SUPRA", "S086"),
            ("toyota", "LAND_CRUISER_70", "S149"),
            ("toyota", "CHASER", "S102"),
            ("nissan", "SKYLINE", "S030"),
            ("nissan", "GT-R", "S154"),
            ("nissan", "SILVIA", "S051"),
            ("nissan", "FAIRLADY_Z", "S026"),
            ("mazda", "RX-7", "S022"),
            ("honda", "NSX", "S042"),
            ("honda", "S2000", "S013"),
            ("subaru", "IMPREZA", "S003"),
            ("subaru", "LEGACY_B4", "S014"),
            ("suzuki", "JIMNY", "S010"),
            ("mitsubishi", "PAJERO", "S012"),
            ("daihatsu", "COPEN", "S005"),
        ] {
            let make = catalog
                .make(make_id)
                .unwrap_or_else(|| panic!("{make_id} is in the catalogue"));
            let model = make
                .models
                .iter()
                .find(|model| model.source_id("goo_net") == Some(goo_net))
                .unwrap_or_else(|| panic!("{make_id} {goo_net} cannot be searched on Goo-net"));
            assert_eq!(
                model.source_id("car_sensor"),
                Some(car_sensor),
                "{make_id} {goo_net} is also searched on CARSENSOR"
            );
            assert!(
                model.source_ids.contains_key("car_from_japan"),
                "{make_id} {goo_net} on Car From Japan"
            );
            assert!(
                model.source_ids.contains_key("yahoo_auctions"),
                "{make_id} {goo_net} on Yahoo! Auctions"
            );
        }
        let (_, supra) = catalog
            .model("toyota", "supra")
            .expect("Toyota Supra is in the catalogue");
        assert_eq!(supra.name, "Supra");
        assert_eq!(supra.source_id("car_sensor"), Some("S086"));
        assert_eq!(supra.source_id("yahoo_auctions"), Some("スープラ"));
    }

    #[test]
    fn popular_models_are_searched_on_every_site_under_one_name() {
        let catalog = Catalog::built_in();
        for (make, model, old_id) in [
            ("porsche", "Cayenne", "cayene"),
            ("porsche", "911", "911_serise"),
            ("nissan", "Tiida", "tida"),
            ("mitsubishi", "Challenger", "chalenger"),
        ] {
            let found = catalog
                .make(make)
                .and_then(|make| make.find_model(model))
                .unwrap_or_else(|| panic!("{make} {model}"));
            for site in ["goo_net", "car_sensor", "car_from_japan", "yahoo_auctions"] {
                assert!(found.source_id(site).is_some(), "{model} on {site}");
            }
            let (_, by_old_id) = catalog.model(make, old_id).expect("the old identifier");
            assert_eq!(by_old_id.id, found.id, "existing watches keep working");
        }
    }

    #[test]
    fn entries_with_misleading_names_are_corrected() {
        let catalog = Catalog::built_in();
        for (old_id, name, car_sensor) in [("81", "90", "S012"), ("82", "S6", "S018")] {
            let (_, model) = catalog.model("audi", old_id).expect("the old identifier");
            assert_eq!(model.name, name);
            assert_eq!(model.source_id("car_sensor"), Some(car_sensor));
        }
        let copen = |make| {
            let (_, model) = catalog.model(make, "copen").expect("copen");
            model.source_id("yahoo_auctions").map(str::to_string)
        };
        assert_ne!(copen("toyota"), copen("daihatsu"));
        assert!(
            catalog
                .makes()
                .iter()
                .all(|make| make.models.iter().all(|model| model.name != "その他")),
            "`other` is not a model"
        );
    }

    #[test]
    fn spellings_cover_the_ways_sites_write_a_model() {
        assert_eq!(
            spellings("Mark II"),
            ["mark ii", "mark 2", "markii", "mark2"]
        );
        let gt_r = spellings("GT-R");
        assert!(gt_r.contains(&"gt-r".to_string()));
        assert!(gt_r.contains(&"gtr".to_string()));
        assert!(gt_r.contains(&"gt r".to_string()));
        let land_cruiser = spellings("Land Cruiser 70");
        assert!(land_cruiser.contains(&"landcruiser 70".to_string()));
        assert!(land_cruiser.contains(&"land cruiser 70".to_string()));
    }

    #[test]
    fn display_names_read_naturally_but_keep_codes() {
        assert_eq!(display_from_upper("SUPRA"), "Supra");
        assert_eq!(display_from_upper("MARK_II"), "Mark II");
        assert_eq!(display_from_upper("MARKII_BLIT"), "Mark II Blit");
        assert_eq!(display_from_upper("LAND_CRUISER_70"), "Land Cruiser 70");
        assert_eq!(display_from_upper("SKYLINE GT-R"), "Skyline GT-R");
        assert_eq!(display_from_upper("SKYLINE_GT-R"), "Skyline GT-R");
        assert_eq!(display_from_upper("CIVIC_TYPE_R"), "Civic Type R");
        assert_eq!(display_from_upper("LANCER EVOLUTION"), "Lancer Evolution");
        assert_eq!(display_from_upper("COROLLA_WGN"), "Corolla Wagon");
        assert_eq!(display_from_upper("ALPHARD_PHEV"), "Alphard PHEV");
        assert_eq!(display_from_upper("LAND_CRUISER_FJ"), "Land Cruiser FJ");
        assert_eq!(display_from_upper("GR_YARIS"), "GR Yaris");
        assert_eq!(display_from_upper("NSX"), "NSX");
        assert_eq!(display_from_upper("86"), "86");
        assert_eq!(display_from_upper("MR-S"), "MR-S");
        assert_eq!(display_from_upper("RX-7"), "RX-7");
        assert_eq!(display_from_upper("ESTIMA"), "Estima");
        assert_eq!(display_from_upper("HIACE_VAN"), "Hiace Van");
        assert_eq!(display_from_upper("S2000"), "S2000");
        assert_eq!(display_from_upper("B4"), "B4");
        assert_eq!(display_from_upper("CT"), "CT");
        assert_eq!(display_from_upper("GT"), "GT");
    }

    #[test]
    fn bad_catalogues_are_rejected_with_a_useful_message() {
        let error = |text: &str| Catalog::from_toml(text).expect_err("rejected").to_string();

        assert!(error("[[make]]\nid = \"Toyota\"\nname = \"Toyota\"\n").contains("Toyota"));
        assert!(error("[[make]]\nid = \"toyota\"\nname = \" \"\n").contains("empty name"));
        let twice = "[[make]]\nid = \"toyota\"\nname = \"Toyota\"\n[[make.model]]\nid = \"supra\"\nname = \"Supra\"\n[[make.model]]\nid = \"supra\"\nname = \"Supra again\"\n";
        assert!(error(twice).contains("listed twice"));
        let no_id = "[[make]]\nid = \"toyota\"\nname = \"Toyota\"\n[[make.model]]\nid = \"supra\"\nname = \"Supra\"\nsource_ids = { goo_net = \" \" }\n";
        assert!(error(no_id).contains("goo_net"));
    }
}
