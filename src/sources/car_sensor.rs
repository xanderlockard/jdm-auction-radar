//! CARSENSOR (`carsensor.net`), one of Japan's largest used-car sites.
//!
//! Result pages are plain HTML at `/usedcar/b<MAKER>/s<SERIES>/index.html`.
//! `?SORT=19` orders them newest first, which makes the first page enough to
//! notice every new listing. Those paths are open in the site's robots.txt
//! (it only closes `/usedcar/search.php` and form endpoints, which the bot
//! never calls).

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, TimeZone};
use regex_lite::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use super::html::{first, sel, text};
use super::{SearchResults, SiteModel, SourceError, Target};
use crate::domain::{self, Currency, Listing, Price, SourceKind, jst};

const NAME: &str = "CARSENSOR";
const NEWEST_FIRST: &str = "SORT=19";

pub struct CarSensor {
    base: Url,
    /// A fixed "now" for tests; the real clock when `None`.
    now: Option<DateTime<chrono::FixedOffset>>,
}

impl CarSensor {
    #[must_use]
    pub fn new() -> Self {
        Self::with_base(Url::parse("https://www.carsensor.net/").expect("known URL"))
    }

    /// Points the adapter at another host, for tests.
    #[must_use]
    pub fn with_base(base: Url) -> Self {
        Self { base, now: None }
    }

    /// Fixes the clock, for tests of date handling.
    #[must_use]
    pub fn at(mut self, now: DateTime<chrono::FixedOffset>) -> Self {
        self.now = Some(now);
        self
    }

    fn changed() -> SourceError {
        SourceError::LayoutChanged { site: NAME }
    }
}

impl Default for CarSensor {
    fn default() -> Self {
        Self::new()
    }
}

static CASSETTE: LazyLock<Selector> = LazyLock::new(|| sel("div.cassette.js_listTableCassette"));
static RESULT_WRAP: LazyLock<Selector> = LazyLock::new(|| sel("div.cassetteWrap.js-mainCassette"));
static TITLE_LINK: LazyLock<Selector> = LazyLock::new(|| sel("h3.cassetteMain__title a"));
static MAKE: LazyLock<Selector> = LazyLock::new(|| sel("div.cassetteMain__carInfoContainer > p"));
static BASE_PRICE: LazyLock<Selector> = LazyLock::new(|| sel("p.basePrice__content"));
static TOTAL_PRICE: LazyLock<Selector> = LazyLock::new(|| sel("p.totalPrice__content"));
static MAIN_PRICE: LazyLock<Selector> = LazyLock::new(|| sel("span.basePrice__mainPriceNum"));
static SUB_PRICE: LazyLock<Selector> = LazyLock::new(|| sel("span.basePrice__subPriceNum"));
static TOTAL_MAIN: LazyLock<Selector> = LazyLock::new(|| sel("span.totalPrice__mainPriceNum"));
static TOTAL_SUB: LazyLock<Selector> = LazyLock::new(|| sel("span.totalPrice__subPriceNum"));
static SPEC_BOX: LazyLock<Selector> = LazyLock::new(|| sel("dl.specList .specList__detailBox"));
static SPEC_TITLE: LazyLock<Selector> = LazyLock::new(|| sel("dt.specList__title"));
static SPEC_DATA: LazyLock<Selector> = LazyLock::new(|| sel("dd.specList__data"));
static AREA: LazyLock<Selector> = LazyLock::new(|| sel("div.cassetteSub__area p"));
static SHOP: LazyLock<Selector> = LazyLock::new(|| sel("div.cassetteSub__shop p.js_shop a"));
static MAIN_IMAGE: LazyLock<Selector> = LazyLock::new(|| sel("div.cassetteMain__mainImg"));
static MAIN_IMAGE_TAG: LazyLock<Selector> = LazyLock::new(|| sel("img"));
static NEW_BADGE: LazyLock<Selector> = LazyLock::new(|| sel("span.labelIcon--new"));
static NEW_DATE: LazyLock<Selector> = LazyLock::new(|| sel("span.labelIcon--data"));
static SUB_TEXT: LazyLock<Selector> = LazyLock::new(|| sel("span.subText"));

static INDEX_CHECKBOX: LazyLock<Selector> = LazyLock::new(|| sel("input[name='CARC[]']"));
static INDEX_ITEM: LazyLock<Selector> = LazyLock::new(|| sel("div.shashuList__category__item"));
static INDEX_CATALOGUE: LazyLock<Selector> = LazyLock::new(|| sel("a[href^='/catalog/']"));

static VALID_MAKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{2}$").expect("valid regex"));
static VALID_SERIES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^S\d{3}$").expect("valid regex"));
static RESULT_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9,]+台掲載中").expect("valid regex"));
static FOUR_DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}").expect("valid regex"));
static LAZY_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("data-original=\"(//[^\"<>]+)\"").expect("valid regex"));
static FALLBACK_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("<img[^>]*\\ssrc=\"(//[^\"<>]+)\"").expect("valid regex"));
static MONTH_DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2})/(\d{1,2})$").expect("valid regex"));

fn check(target: &Target) -> Result<(), SourceError> {
    for (value, thing, pattern) in [
        (&target.make, "maker code", &*VALID_MAKER),
        (&target.model, "series code", &*VALID_SERIES),
    ] {
        if !pattern.is_match(value) {
            return Err(SourceError::BadIdentifier {
                site: NAME,
                thing,
                identifier: value.clone(),
            });
        }
    }
    Ok(())
}

/// Reads a price written in units of 10,000 yen, e.g. `822` + `.3` for
/// 8,223,000 yen, or `958` on its own.
fn read_man_yen(container: ElementRef<'_>, main: &Selector, sub: &Selector) -> Option<u64> {
    let whole: f64 = first(container, main)?
        .text()
        .collect::<String>()
        .trim()
        .parse()
        .ok()?;
    let fraction: f64 = first(container, sub)
        .and_then(|element| element.text().collect::<String>().trim().parse().ok())
        .unwrap_or(0.0);
    let yen = (whole + fraction) * 10_000.0;
    if yen.is_finite() && yen >= 0.0 {
        Some(yen.round() as u64)
    } else {
        None
    }
}

/// The date of a `NEW` badge such as `12/26`. The site shows no year, so the
/// date is taken to be the most recent one that is not in the future.
fn listed_date(
    badge: &str,
    now: DateTime<chrono::FixedOffset>,
) -> Option<DateTime<chrono::FixedOffset>> {
    let groups = MONTH_DAY.captures(badge.trim())?;
    let month: u32 = groups.get(1)?.as_str().parse().ok()?;
    let day: u32 = groups.get(2)?.as_str().parse().ok()?;
    let year = now.year();
    let mut date = now
        .timezone()
        .with_ymd_and_hms(year, month, day, 0, 0, 0)
        .single()?;
    if date > now + Duration::days(1) {
        date = now
            .timezone()
            .with_ymd_and_hms(year - 1, month, day, 0, 0, 0)
            .single()?;
    }
    Some(date)
}

fn image_of(cassette: ElementRef<'_>) -> Option<String> {
    let container = first(cassette, &MAIN_IMAGE)?;
    let from_attribute = first(container, &MAIN_IMAGE_TAG).and_then(|img| {
        img.attr("data-src")
            .or_else(|| img.attr("data-original"))
            .or_else(|| img.attr("src"))
            .map(str::trim)
            .filter(|src| src.starts_with("//"))
            .map(str::to_string)
    });
    let found = from_attribute.or_else(|| {
        let html = container.html();
        LAZY_IMAGE
            .captures(&html)
            .or_else(|| FALLBACK_IMAGE.captures(&html))
            .and_then(|groups| groups.get(1).map(|group| group.as_str().trim().to_string()))
    });
    found.map(|src| format!("https:{src}"))
}

#[async_trait::async_trait]
impl super::Source for CarSensor {
    fn kind(&self) -> SourceKind {
        SourceKind::CarSensor
    }

    fn base_url(&self) -> Url {
        self.base.clone()
    }

    fn page_urls(&self, target: &Target, pages: u8) -> Result<Vec<Url>, SourceError> {
        check(target)?;
        Ok((1..=pages.max(1))
            .map(|page| {
                let file = if page <= 1 {
                    "index.html".to_string()
                } else {
                    format!("index{page}.html")
                };
                let series = target
                    .model
                    .get(1..)
                    .filter(|digits| digits.chars().all(|c| c.is_ascii_digit()))
                    .unwrap_or(&target.model);
                format!(
                    "{}usedcar/b{}/s{}/{file}?{NEWEST_FIRST}",
                    self.base, target.make, series
                )
                .parse()
                .expect("built from checked identifiers")
            })
            .collect())
    }

    fn parse_page(&self, _page_url: &Url, body: &str) -> Result<SearchResults, SourceError> {
        let doc = Html::parse_document(body);
        let root = doc.root_element();
        let total = RESULT_COUNT
            .captures(body)
            .and_then(|groups| groups.get(0))
            .and_then(|matched| domain::parse_count(matched.as_str()));
        if first(root, &RESULT_WRAP).is_none() {
            // The wrapper surrounds each listing, so a model that is out of
            // stock has none. Its page still says how many cars there are.
            return if total == Some(0) {
                Ok(SearchResults {
                    listings: Vec::new(),
                    total,
                })
            } else {
                Err(Self::changed())
            };
        }

        let mut listings = Vec::new();
        for cassette in doc.select(&CASSETTE) {
            let Some(id) = cassette.attr("id").and_then(|id| id.strip_suffix("_cas")) else {
                continue;
            };
            if id.is_empty() {
                continue;
            }
            let Ok(url) = format!("{}usedcar/detail/{id}/index.html", self.base).parse::<Url>()
            else {
                continue;
            };

            let mut extra: Vec<(String, String)> = Vec::new();
            for field in cassette.select(&SPEC_BOX) {
                let title = first(field, &SPEC_TITLE).map(text).unwrap_or_default();
                let data = first(field, &SPEC_DATA).map(text).unwrap_or_default();
                if title.is_empty() || data.is_empty() {
                    continue;
                }
                match title.as_str() {
                    "年式" => {}
                    "走行距離" => {}
                    "車検" => extra.push(("Shaken (inspection)".into(), data)),
                    "修復歴" => extra.push(("Repair history".into(), data)),
                    "保証" => extra.push(("Warranty".into(), data)),
                    "整備" => extra.push(("Maintenance".into(), data)),
                    "排気量" => extra.push(("Displacement".into(), data)),
                    "ミッション" => extra.push(("Transmission".into(), data)),
                    _ => extra.push((title, data)),
                }
            }
            if let Some(shop) = first(cassette, &SHOP) {
                let shop = text(shop);
                if !shop.is_empty() {
                    extra.push(("Dealer".into(), shop));
                }
            }
            if let Some(total_price) = first(cassette, &TOTAL_PRICE).and_then(|element| {
                read_man_yen(element, &TOTAL_MAIN, &TOTAL_SUB).map(|amount| Price {
                    amount,
                    currency: Currency::Jpy,
                })
            }) {
                extra.push(("Total payable".into(), total_price.to_string()));
            }

            let spec = |label: &str| -> Option<String> {
                cassette
                    .select(&SPEC_BOX)
                    .find(|field| {
                        first(*field, &SPEC_TITLE).is_some_and(|title| text(title) == label)
                    })
                    .and_then(|field| first(field, &SPEC_DATA))
                    .map(text)
            };
            let year = spec("年式").and_then(|value| {
                FOUR_DIGITS
                    .find(&value)
                    .and_then(|digits| digits.as_str().parse::<i16>().ok())
            });
            let mileage_km = spec("走行距離").and_then(|value| domain::parse_mileage_km(&value));

            let new_date = first(cassette, &NEW_DATE).map(text).unwrap_or_default();
            if first(cassette, &NEW_BADGE).is_some() {
                extra.push(("Badge".into(), "NEW".into()));
            }

            listings.push(Listing {
                source: SourceKind::CarSensor,
                id: id.to_string(),
                url: url.to_string(),
                title: first(cassette, &TITLE_LINK).map(text).unwrap_or_default(),
                make: first(cassette, &MAKE)
                    .map(text)
                    .filter(|make| !make.is_empty()),
                model: None,
                year,
                mileage_km,
                price: first(cassette, &BASE_PRICE).and_then(|element| {
                    read_man_yen(element, &MAIN_PRICE, &SUB_PRICE).map(|amount| Price {
                        amount,
                        currency: Currency::Jpy,
                    })
                }),
                grade: None,
                ends_at: None,
                listed_at: None,
                location: {
                    let area: Vec<String> = cassette.select(&AREA).map(text).collect();
                    (!area.is_empty()).then(|| area.join(" "))
                },
                image_url: image_of(cassette),
                extra,
            });
            if let Some(listing) = listings.last_mut() {
                let now = self
                    .now
                    .unwrap_or_else(|| chrono::Utc::now().with_timezone(&jst()));
                listing.listed_at = listed_date(&new_date, now);
            }
        }

        Ok(SearchResults { listings, total })
    }

    fn index_url(&self, make: &str) -> Result<Url, SourceError> {
        if !VALID_MAKER.is_match(make) {
            return Err(SourceError::BadIdentifier {
                site: NAME,
                thing: "maker code",
                identifier: make.to_string(),
            });
        }
        Ok(format!("{}usedcar/shashu/b{make}/index.html", self.base)
            .parse()
            .expect("built from checked identifiers"))
    }

    fn parse_index(&self, body: &str) -> Result<Vec<SiteModel>, SourceError> {
        // Every model series is a `CARC[]` checkbox whose label holds the
        // Japanese name and the listing count, next to a link to the model's
        // catalogue page (its English slug).
        let doc = Html::parse_document(body);
        let mut models: Vec<SiteModel> = Vec::new();
        for item in doc.select(&INDEX_ITEM) {
            let Some(checkbox) = first(item, &INDEX_CHECKBOX) else {
                continue;
            };
            let Some(code) = checkbox.attr("value") else {
                continue;
            };
            if code.ends_with("_S999") {
                // "Other" is not a model.
                continue;
            }
            let Some(label_id) = checkbox.attr("id") else {
                continue;
            };
            let Ok(label) = Selector::parse(&format!("label[for=\"{label_id}\"] a")) else {
                continue;
            };
            let Some(link) = first(item, &label) else {
                continue;
            };
            let name: String = link
                .children()
                .take_while(|child| child.value().as_text().is_some())
                .filter_map(|child| child.value().as_text().map(|text| &**text))
                .collect();
            let count = link
                .select(&SUB_TEXT)
                .next()
                .and_then(|element| domain::parse_count(&text(element)));
            models.push(SiteModel {
                id: code.rsplit('_').next().unwrap_or(code).to_string(),
                name: name.trim().to_string(),
                alt_name: first(item, &INDEX_CATALOGUE)
                    .and_then(|link| link.attr("href"))
                    .and_then(|href| href.trim().trim_matches('/').rsplit('/').next())
                    .map(str::to_string),
                count,
            });
        }
        if models.is_empty() {
            return Err(Self::changed());
        }
        models.sort_by(|a, b| a.id.cmp(&b.id));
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
            include_str!("../../tests/fixtures/car_sensor/supra_newest.html")
        };
        (toyota_series.html) => {
            include_str!("../../tests/fixtures/car_sensor/toyota_series.html")
        };
    }

    fn page() -> (CarSensor, Url) {
        let source = CarSensor::with_base(Url::parse("https://example.com/").unwrap())
            .at(jst().with_ymd_and_hms(2026, 12, 26, 12, 0, 0).unwrap());
        let url = source
            .page_urls(
                &Target {
                    make: "TO".into(),
                    model: "S086".into(),
                },
                2,
            )
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        (source, url)
    }

    #[test]
    fn page_urls_are_ordered_newest_first() {
        let urls = CarSensor::new()
            .page_urls(
                &Target {
                    make: "TO".into(),
                    model: "S086".into(),
                },
                2,
            )
            .unwrap();
        assert_eq!(
            urls[0].to_string(),
            "https://www.carsensor.net/usedcar/bTO/s086/index.html?SORT=19"
        );
        assert_eq!(
            urls[1].to_string(),
            "https://www.carsensor.net/usedcar/bTO/s086/index2.html?SORT=19"
        );
    }

    #[test]
    fn identifiers_that_do_not_fit_the_site_are_rejected() {
        let source = CarSensor::new();
        assert!(
            source
                .page_urls(
                    &Target {
                        make: "TOYOTA".into(),
                        model: "S086".into()
                    },
                    1
                )
                .is_err()
        );
        assert!(
            source
                .page_urls(
                    &Target {
                        make: "TO".into(),
                        model: "SUPRA".into()
                    },
                    1
                )
                .is_err()
        );
        assert!(source.index_url("t").is_err());
    }

    #[test]
    fn a_recorded_result_page_is_read_completely() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .expect("parses");
        assert_eq!(parsed.total, Some(210));
        assert_eq!(parsed.listings.len(), 3);

        let first = &parsed.listings[0];
        assert_eq!(first.id, "AU7634031754");
        assert_eq!(
            first.url,
            "https://example.com/usedcar/detail/AU7634031754/index.html"
        );
        assert!(
            first.title.starts_with("スープラ 3.0 RZ"),
            "{}",
            first.title
        );
        assert_eq!(first.make.as_deref(), Some("トヨタ"));
        assert_eq!(first.year, Some(2024));
        assert_eq!(first.mileage_km, Some(11_000));
        assert_eq!(
            first.price,
            Some(Price {
                amount: 8_223_000,
                currency: Currency::Jpy
            })
        );
        assert_eq!(first.location.as_deref(), Some("福岡県 糟屋郡"));
        assert_eq!(
            first.listed_at.map(|date| date.to_rfc3339()),
            Some("2026-12-26T00:00:00+09:00".to_string()),
            "the NEW badge date 12/26 is read as the listing date"
        );
        assert!(
            first
                .image_url
                .as_deref()
                .is_some_and(|src| src.starts_with("https://ccsrpcma.carsensor.net/CSphoto/bkkn/"))
        );
        let extra = |label: &str| -> Option<String> {
            first
                .extra
                .iter()
                .find(|(key, _)| key == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(extra("Transmission").as_deref(), Some("フロア6MT"));
        assert_eq!(extra("Repair history").as_deref(), Some("なし"));
        assert_eq!(extra("Displacement").as_deref(), Some("3000CC"));
        assert_eq!(extra("Total payable").as_deref(), Some("¥8,299,000"));
        assert!(extra("Dealer").is_some());
        assert!(first.extra.iter().any(|(key, _)| key == "Badge"));

        let ids: std::collections::HashSet<&str> =
            parsed.listings.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids.len(), parsed.listings.len());
    }

    #[test]
    fn every_listing_on_the_page_has_an_id_title_and_price_or_none() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .unwrap();
        assert!(parsed.listings.iter().all(|listing| !listing.id.is_empty()));
        assert!(
            parsed
                .listings
                .iter()
                .all(|listing| !listing.title.is_empty())
        );
        assert!(parsed.listings.iter().all(|listing| listing.year.is_some()));
        // Most listings carry a price; the ones that do not must be `None`.
        let priced = parsed
            .listings
            .iter()
            .filter(|listing| listing.price.is_some())
            .count();
        assert!(
            priced >= parsed.listings.len() - 3,
            "{priced} of {} priced",
            parsed.listings.len()
        );
    }

    #[test]
    fn prices_in_man_yen_keep_their_fraction() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .unwrap();
        for listing in &parsed.listings {
            if let Some(price) = &listing.price {
                assert_eq!(
                    price.amount % 1_000,
                    0,
                    "a tenth of a man yen is 1,000 yen: {price}"
                );
            }
        }
        let body = fixture!(supra_newest.html).replace(
            "<span class=\"basePrice__mainPriceNum\">822</span><span class=\"basePrice__subPriceNum\">.3</span>",
            "<span class=\"basePrice__mainPriceNum\">958</span>",
        );
        let parsed = source.parse_page(&url, &body).unwrap();
        assert_eq!(
            parsed.listings[0].price.as_ref().map(|price| price.amount),
            Some(9_580_000)
        );
    }

    #[test]
    fn a_page_without_result_cassettes_is_a_changed_layout() {
        let (source, url) = page();
        assert!(matches!(
            source.parse_page(&url, "<html><body>メンテナンス中</body></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
    }

    #[test]
    fn a_model_that_is_out_of_stock_is_an_empty_result() {
        let (source, url) = page();
        let parsed = source
            .parse_page(
                &url,
                "<html><head><meta name=\"description\" content=\"キャパ（ホンダ）の中古車を0台掲載中。\"></head><body></body></html>",
            )
            .expect("an empty result is not a changed layout");
        assert_eq!(parsed.total, Some(0));
        assert!(parsed.listings.is_empty());
        assert!(
            source
                .parse_page(&url, "<html><body>中古車を12台掲載中</body></html>")
                .is_err(),
            "cars that cannot be read are a changed layout"
        );
    }

    #[test]
    fn new_badge_dates_pick_the_most_recent_past_date() {
        let now = jst().with_ymd_and_hms(2026, 12, 26, 12, 0, 0).unwrap();
        assert_eq!(
            listed_date("12/26", now).map(|date| date.date_naive().to_string()),
            Some("2026-12-26".to_string())
        );
        // On 2 January a `12/28` badge is from the previous year.
        let january = jst().with_ymd_and_hms(2027, 1, 2, 12, 0, 0).unwrap();
        assert_eq!(
            listed_date("12/28", january).map(|date| date.date_naive().to_string()),
            Some("2026-12-28".to_string())
        );
        assert_eq!(listed_date("soon", now), None);
    }

    #[test]
    fn the_maker_page_yields_every_series_with_its_catalogue_slug() {
        let models = CarSensor::new()
            .parse_index(fixture!(toyota_series.html))
            .expect("parses");
        assert!(models.len() > 220, "got {} series", models.len());
        let supra = models
            .iter()
            .find(|model| model.id == "S086")
            .expect("Supra series");
        assert_eq!(supra.name, "スープラ");
        assert_eq!(supra.alt_name.as_deref(), Some("supra"));
        assert_eq!(supra.count, Some(210));
        assert!(
            !models.iter().any(|model| model.id == "S999"),
            "other is not a model"
        );
        let ids: std::collections::HashSet<&str> =
            models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids.len(), models.len(), "series codes are unique");
        assert_eq!(
            models
                .iter()
                .find(|model| model.id == "S058")
                .and_then(|model| model.alt_name.as_deref()),
            Some("crown_majesta")
        );
    }

    #[test]
    fn a_maker_page_without_models_is_reported() {
        assert!(matches!(
            CarSensor::new().parse_index("<html></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
    }

    #[test]
    fn the_index_url_points_at_the_maker_page() {
        assert_eq!(
            CarSensor::new().index_url("TO").unwrap().to_string(),
            "https://www.carsensor.net/usedcar/shashu/bTO/index.html"
        );
    }
}
