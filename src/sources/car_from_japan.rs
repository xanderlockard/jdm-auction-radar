//! Car From Japan (`carfromjapan.com`), an exporter marketplace.
//!
//! Search results are server-rendered Next.js pages. and the page's HTML
//! also carries every listing as a JSON record inside the framework's
//! initial-data script. Those records are richer than the visible cards (yen
//! prices, kilometres, and the moment the listing was created), so the
//! adapter reads them out of the script.
//!
//! `?sort=-createdAt` orders results newest first and `page=` (1-based)
//! pages through them, so the first page is enough to notice new listings.
//! The search URLs are open in the site's robots.txt.

use std::sync::LazyLock;

use regex_lite::Regex;
use scraper::{Html, Selector};
use serde::Deserialize;
use url::Url;

use super::js_string::{decode_js_string, typed_objects};
use super::{SearchResults, SiteModel, SourceError, Target};
use crate::domain::{Currency, Listing, Price, SourceKind};

const NAME: &str = "Car From Japan";
/// Listings per page; the site accepts 25, 50 or 100.
const PAGE_LIMIT: u8 = 50;

pub struct CarFromJapan {
    base: Url,
}

impl CarFromJapan {
    #[must_use]
    pub fn new() -> Self {
        Self::with_base(Url::parse("https://carfromjapan.com/").expect("known URL"))
    }

    /// Points the adapter at another host, for tests.
    #[must_use]
    pub fn with_base(base: Url) -> Self {
        Self { base }
    }

    fn changed() -> SourceError {
        SourceError::LayoutChanged { site: NAME }
    }
}

impl Default for CarFromJapan {
    fn default() -> Self {
        Self::new()
    }
}

static VALID_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]*$").expect("valid regex"));
static TOTAL_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("\"totalCount\":([0-9]+)").expect("valid regex"));
static PUSH_START: &str = "self.__next_f.push(";

fn search_path(make: &str, model: &str) -> String {
    format!("cheap-used-{make}-{model}-for-sale")
}

fn check(key: &str, thing: &'static str) -> Result<(), SourceError> {
    if VALID_KEY.is_match(key) {
        Ok(())
    } else {
        Err(SourceError::BadIdentifier {
            site: NAME,
            thing,
            identifier: key.to_string(),
        })
    }
}

/// Decodes the initial-data scripts of a Next.js page into one text.
/// Returns `None` when a script uses an escape this decoder cannot read.
#[must_use]
pub fn decode_page_data(body: &str) -> Option<String> {
    let mut decoded = String::new();
    let mut rest = body;
    while let Some(start) = rest.find(PUSH_START) {
        rest = &rest[start + PUSH_START.len()..];
        let quote = rest.find('"')?;
        let literal = &rest[quote + 1..];
        let mut end = None;
        let mut escaped = false;
        for (index, ch) in literal.char_indices() {
            match ch {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    end = Some(index);
                    break;
                }
                _ => escaped = false,
            }
        }
        let end = end?;
        decoded.push_str(&decode_js_string(&literal[..end])?);
        rest = &literal[end..];
    }
    Some(decoded)
}

/// A listing record as the page embeds it. Fields the record does not always
/// carry are optional; fields that are missing from an otherwise valid record
/// would be a layout change and fail the parse loudly.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Car {
    id: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    price: Option<u64>,
    #[serde(default)]
    currency_key: Option<String>,
    #[serde(default)]
    mileage: Option<u32>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    car_url: Option<String>,
    #[serde(default)]
    make_name: Option<String>,
    #[serde(default)]
    model_name: Option<String>,
    /// The stock reference shown to customers, e.g. `CFJ3839076`.
    #[serde(default, rename = "cfjNo")]
    reference: Option<String>,
    #[serde(default)]
    year: Option<i16>,
    #[serde(default)]
    transmission_key: Option<String>,
    #[serde(default)]
    displacement: Option<u32>,
    #[serde(default)]
    color_key: Option<String>,
    #[serde(default)]
    drive_type_key: Option<String>,
    #[serde(default)]
    fuel_key: Option<String>,
    /// `{"display":"5"}`. Some copies of a record hold only a reference to it
    /// (`"$a9:props:..."`), so anything is accepted and inspected afterwards.
    #[serde(default)]
    inspection_grade: Option<serde_json::Value>,
    /// `{"filename":"..."}`, with the same caveat as the grade.
    #[serde(default)]
    image_preview: Option<serde_json::Value>,
}

impl Car {
    fn grade(&self) -> Option<String> {
        self.inspection_grade
            .as_ref()?
            .get("display")?
            .as_str()
            .filter(|grade| !grade.is_empty())
            .map(str::to_string)
    }

    fn preview_filename(&self) -> Option<&str> {
        self.image_preview.as_ref()?.get("filename")?.as_str()
    }

    /// Whether this copy of the record carries the optional details.
    fn is_detailed(&self) -> bool {
        self.preview_filename().is_some() || self.grade().is_some()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelIndex {
    name: String,
    key: String,
    #[serde(default)]
    car_count: Option<u32>,
}

/// Turns an upper-case key such as `MANUAL` into `Manual`. Codes with digits
/// (`2WD`, `B4`) stay as they are.
#[must_use]
fn title_key(key: &str) -> String {
    let is_code = key.chars().any(|c| c.is_ascii_digit());
    if is_code {
        return key.to_string();
    }
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// Keys that carry no information when shown to a person.
fn is_placeholder(value: &str) -> bool {
    const PLACEHOLDERS: &[&str] = &[
        "OTHER",
        "UNKNOWN",
        "NONE",
        "N/A",
        "NOT_SPECIFIED",
        "UNSPECIFIED",
    ];
    PLACEHOLDERS.contains(&value.to_ascii_uppercase().trim())
}

fn currency(key: Option<&str>) -> Currency {
    match key {
        Some("JPY") => Currency::Jpy,
        Some("USD") => Currency::Usd,
        Some(other) => Currency::Other(other.to_string()),
        None => Currency::Jpy,
    }
}

#[async_trait::async_trait]
impl super::Source for CarFromJapan {
    fn kind(&self) -> SourceKind {
        SourceKind::CarFromJapan
    }

    fn base_url(&self) -> Url {
        self.base.clone()
    }

    fn page_urls(&self, target: &Target, pages: u8) -> Result<Vec<Url>, SourceError> {
        check(&target.make, "make key")?;
        check(&target.model, "model key")?;
        let path = search_path(&target.make, &target.model);
        Ok((1..=pages.max(1))
            .map(|page| {
                let mut url = self
                    .base
                    .join(&path)
                    .expect("keys are checked, so the URL is valid");
                url.query_pairs_mut()
                    .append_pair("sort", "-createdAt")
                    .append_pair("limit", &PAGE_LIMIT.to_string());
                // The site's first page is the address without `page`; asking
                // for `page=1` explicitly returns an error page.
                if page > 1 {
                    url.query_pairs_mut().append_pair("page", &page.to_string());
                }
                url
            })
            .collect())
    }

    fn parse_page(&self, page_url: &Url, body: &str) -> Result<SearchResults, SourceError> {
        let Some(decoded) = decode_page_data(body) else {
            return Err(Self::changed());
        };
        let total = TOTAL_COUNT
            .captures(&decoded)
            .and_then(|groups| groups.get(1))
            .and_then(|digits| digits.as_str().parse::<u32>().ok());

        let doc = Html::parse_document(body);
        let mut listings: Vec<Listing> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut detailed = std::collections::HashSet::new();
        for record in typed_objects(&decoded, "CarSchema") {
            let Ok(car) = serde_json::from_str::<Car>(&record) else {
                let start = record.chars().take(120).collect::<String>();
                tracing::debug!(record = %start, "skipping a listing record I could not read");
                continue;
            };
            if car.car_url.is_none() {
                continue;
            }
            // The page repeats records: a short copy, then one with the photo
            // and grade. The most complete copy is the one kept.
            if seen.contains(&car.id) {
                let upgrade = car.is_detailed() && !detailed.contains(&car.id);
                if !upgrade {
                    continue;
                }
                listings.retain(|listing| listing.id != car.id);
            }
            seen.insert(car.id.clone());
            if car.is_detailed() {
                detailed.insert(car.id.clone());
            }
            let image = car
                .preview_filename()
                .and_then(|filename| Selector::parse(&format!("img[src*=\"{filename}\"]")).ok())
                .and_then(|selector| doc.select(&selector).next())
                .and_then(|img| img.attr("src"))
                .map(|src| {
                    if src.starts_with("//") {
                        format!("https:{src}")
                    } else {
                        src.to_string()
                    }
                });

            let mut extra: Vec<(String, String)> = Vec::new();
            let mut push = |label: &'static str, value: Option<String>| {
                if let Some(value) = value
                    && !value.is_empty()
                    && !is_placeholder(&value)
                {
                    extra.push((label.to_string(), value));
                }
            };
            push("Reference", car.reference.clone());
            push(
                "Transmission",
                car.transmission_key.as_deref().map(title_key),
            );
            push("Displacement", car.displacement.map(|cc| format!("{cc}cc")));
            push("Colour", car.color_key.as_deref().map(title_key));
            push("Drive", car.drive_type_key.as_deref().map(title_key));
            push("Fuel", car.fuel_key.as_deref().map(title_key));

            let grade = car.grade();
            listings.push(Listing {
                source: SourceKind::CarFromJapan,
                id: car.id,
                url: car
                    .car_url
                    .as_deref()
                    .and_then(|href| page_url.join(href).ok())
                    .map(|url| url.to_string())
                    .unwrap_or_default(),
                title: car.title.unwrap_or_default(),
                make: car.make_name,
                model: car.model_name,
                year: car.year,
                mileage_km: car.mileage,
                // Nobody gives a car away: 0 means that no price is stated.
                price: car.price.filter(|amount| *amount > 0).map(|amount| Price {
                    amount,
                    currency: currency(car.currency_key.as_deref()),
                }),
                grade,
                ends_at: None,
                listed_at: car
                    .created_at
                    .as_deref()
                    .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok()),
                location: None,
                image_url: image,
                extra,
            });
        }

        if listings.is_empty() && total.is_none() {
            return Err(Self::changed());
        }
        Ok(SearchResults { listings, total })
    }

    fn index_url(&self, make: &str) -> Result<Url, SourceError> {
        check(make, "make key")?;
        Ok(self
            .base
            .join(&format!("cheap-used-{make}-for-sale"))
            .expect("the key is checked, so the URL is valid"))
    }

    fn parse_index(&self, body: &str) -> Result<Vec<SiteModel>, SourceError> {
        let Some(decoded) = decode_page_data(body) else {
            return Err(Self::changed());
        };
        let mut models: Vec<SiteModel> = Vec::new();
        for record in typed_objects(&decoded, "ModelSchema") {
            if let Ok(model) = serde_json::from_str::<ModelIndex>(&record) {
                models.push(SiteModel {
                    id: model.key,
                    name: model.name,
                    alt_name: None,
                    count: model.car_count,
                });
            }
        }
        if models.is_empty() {
            return Err(Self::changed());
        }
        models.sort_by(|a, b| a.name.cmp(&b.name));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Source;

    macro_rules! fixture {
        (supra_newest.html) => {
            include_str!("../../tests/fixtures/car_from_japan/supra_newest.html")
        };
        (toyota_models.html) => {
            include_str!("../../tests/fixtures/car_from_japan/toyota_models.html")
        };
    }

    fn page() -> (CarFromJapan, Url) {
        let source = CarFromJapan::with_base(Url::parse("https://example.com/").unwrap());
        let url = source
            .page_urls(
                &Target {
                    make: "toyota".into(),
                    model: "supra".into(),
                },
                1,
            )
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        (source, url)
    }

    #[test]
    fn page_urls_are_ordered_newest_first() {
        let urls = CarFromJapan::new()
            .page_urls(
                &Target {
                    make: "toyota".into(),
                    model: "supra".into(),
                },
                2,
            )
            .unwrap();
        assert_eq!(
            urls[0].to_string(),
            "https://carfromjapan.com/cheap-used-toyota-supra-for-sale?sort=-createdAt&limit=50"
        );
        assert_eq!(
            urls[1].to_string(),
            "https://carfromjapan.com/cheap-used-toyota-supra-for-sale?sort=-createdAt&limit=50&page=2"
        );
    }

    #[test]
    fn identifiers_that_do_not_fit_the_site_are_rejected() {
        let source = CarFromJapan::new();
        assert!(
            source
                .page_urls(
                    &Target {
                        make: "Toyota".into(),
                        model: "supra".into()
                    },
                    1
                )
                .is_err()
        );
        assert!(
            source
                .page_urls(
                    &Target {
                        make: "toyota".into(),
                        model: "sup ra".into()
                    },
                    1
                )
                .is_err()
        );
        assert!(source.index_url("toyota/cars").is_err());
    }

    #[test]
    fn a_recorded_result_page_is_read_from_the_embedded_records() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .expect("parses");
        assert_eq!(parsed.total, Some(135));
        assert_eq!(parsed.listings.len(), 3);

        let first = &parsed.listings[0];
        assert_eq!(first.id, "6b286098c00fd8063fc7a1d1");
        assert_eq!(
            first.url,
            "https://example.com/cheap-used-toyota-supra-2022-for-sale-6b286098c00fd8063fc7a1d1"
        );
        assert_eq!(first.title, "Toyota Supra 2022");
        assert_eq!(first.make.as_deref(), Some("Toyota"));
        assert_eq!(first.model.as_deref(), Some("Supra"));
        assert_eq!(first.year, Some(2022));
        assert_eq!(first.mileage_km, Some(25_843));
        assert_eq!(
            first.price,
            Some(Price {
                amount: 8_943_001,
                currency: Currency::Jpy
            })
        );
        assert_eq!(
            first.listed_at.map(|date| date.to_rfc3339()),
            Some("2026-12-20T23:11:20.166+00:00".to_string())
        );
        assert!(
            first
                .image_url
                .as_deref()
                .is_some_and(|src| src.starts_with("https://static.carfromjapan.com/car_")),
            "the card image for the first record is read from the page"
        );
        let extra = |label: &str| -> Option<String> {
            first
                .extra
                .iter()
                .find(|(key, _)| key == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(extra("Reference").as_deref(), Some("CFJ3907978"));
        assert_eq!(extra("Transmission").as_deref(), Some("Automatic"));
        assert_eq!(extra("Displacement").as_deref(), Some("3000cc"));
        assert_eq!(
            extra("Colour"),
            None,
            "a colour the site does not name is left out"
        );
        assert_eq!(extra("Drive").as_deref(), Some("2WD"));
        assert_eq!(extra("Fuel").as_deref(), Some("Petrol"));
        assert_eq!(
            first.grade.as_deref(),
            Some("5"),
            "the inspection grade is read"
        );

        let ids: std::collections::HashSet<&str> =
            parsed.listings.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(
            ids.len(),
            parsed.listings.len(),
            "records repeat on the page and are de-duplicated"
        );
    }

    #[test]
    fn listings_are_newest_first() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .unwrap();
        let stamps: Vec<i64> = parsed
            .listings
            .iter()
            .filter_map(|listing| listing.listed_at.map(|date| date.timestamp_millis()))
            .collect();
        assert!(
            stamps.windows(2).all(|pair| pair[0] >= pair[1]),
            "{stamps:?}"
        );
    }

    #[test]
    fn pages_without_embedded_data_are_a_changed_layout() {
        let (source, url) = page();
        assert!(matches!(
            source.parse_page(&url, "<html><body>Request blocked</body></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
    }

    #[test]
    fn the_most_complete_copy_of_a_repeated_record_is_kept() {
        let (source, url) = page();
        let short = r#"{"id":"abc","year":1994,"price":100,"mileage":1000,"title":"Toyota Supra 1994","carUrl":"/cheap-used-toyota-supra-1994-for-sale-abc","makeName":"Toyota","modelName":"Supra","imagePreview":"$a9:props:images","inspectionGrade":"$a9:props:grade","__typename":"CarSchema"}"#;
        let detailed = r#"{"id":"abc","year":1994,"price":100,"mileage":1000,"title":"Toyota Supra 1994","carUrl":"/cheap-used-toyota-supra-1994-for-sale-abc","makeName":"Toyota","modelName":"Supra","imagePreview":{"filename":"car_x","cdnUri":"static.carfromjapan.com"},"inspectionGrade":{"display":"4.5"},"__typename":"CarSchema"}"#;
        let payload = format!(
            "0:{{\"cars\":[{short},{detailed},{short}],\"totalCount\":1,\"__typename\":\"CarListResultSchema\"}}"
        );
        let body = format!(
            "<html><body><img src=\"//static.carfromjapan.com/car_x_259_170\"><script>self.__next_f.push([1,{}])</script></body></html>",
            serde_json::to_string(&payload).unwrap()
        );
        let parsed = source.parse_page(&url, &body).expect("parses");
        assert_eq!(parsed.listings.len(), 1);
        let listing = &parsed.listings[0];
        assert_eq!(listing.grade.as_deref(), Some("4.5"));
        assert_eq!(
            listing.image_url.as_deref(),
            Some("https://static.carfromjapan.com/car_x_259_170")
        );
    }

    #[test]
    fn a_price_of_zero_is_no_price() {
        let (source, url) = page();
        let body = r#"<script>self.__next_f.push([1,"1:{\"cars\":[{\"id\":\"abc\",\"price\":0,\"carUrl\":\"/abc\",\"__typename\":\"CarSchema\"}],\"totalCount\":1}"])</script>"#;
        let parsed = source.parse_page(&url, body).expect("parses");
        assert_eq!(parsed.listings.len(), 1);
        assert_eq!(parsed.listings[0].price, None);
    }

    #[test]
    fn an_empty_search_result_is_not_an_error() {
        let (source, url) = page();
        let body = r#"<script>self.__next_f.push([1,"1:{\"cars\":[],\"totalCount\":0,\"__typename\":\"CarListResultSchema\"}"])</script>"#;
        let parsed = source
            .parse_page(&url, body)
            .expect("an empty search is valid");
        assert_eq!(parsed.total, Some(0));
        assert!(parsed.listings.is_empty());
    }

    #[test]
    fn the_make_page_yields_every_model_with_its_key() {
        let models = CarFromJapan::new()
            .parse_index(fixture!(toyota_models.html))
            .expect("parses");
        assert!(!models.is_empty());
        let supra = models
            .iter()
            .find(|model| model.id == "supra")
            .expect("Supra is listed");
        assert_eq!(supra.name, "Supra");
        assert!(supra.count.is_some_and(|count| count > 100));
        let keys: std::collections::HashSet<&str> =
            models.iter().map(|model| model.id.as_str()).collect();
        for expected in [
            "chaser",
            "mark-ii",
            "land-cruiser",
            "hiace-wagon",
            "crown",
            "supra",
        ] {
            assert!(
                keys.contains(expected),
                "{expected} missing: has {:?}",
                keys.iter().take(40).collect::<Vec<_>>()
            );
        }
        assert_eq!(keys.len(), models.len());
    }

    #[test]
    fn the_index_url_points_at_the_make_page() {
        assert_eq!(
            CarFromJapan::new().index_url("toyota").unwrap().to_string(),
            "https://carfromjapan.com/cheap-used-toyota-for-sale"
        );
    }

    #[test]
    fn the_page_data_decoder_copes_with_real_pages() {
        let decoded = decode_page_data(fixture!(supra_newest.html)).expect("decodes");
        assert!(decoded.contains("CarListResultSchema"));
        assert_eq!(decode_page_data("no scripts here"), Some(String::new()));
        assert_eq!(
            decode_page_data(r#"<script>self.__next_f.push([1,"bad \q"])</script>"#),
            None
        );
    }
}
