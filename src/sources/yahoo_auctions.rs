//! Yahoo! Auctions Japan (`auctions.yahoo.co.jp`), passenger vehicles.
//!
//! This is the public auction venue the sites of Japanese car dealers and
//! private sellers list on. Search results arrive as JSON embedded in the page
//! (`#__NEXT_DATA__`), with start and end times for every auction.
//!
//! `/carsearch/<keyword>?auccat=26360` searches vehicle titles, and
//! `s1=new&o1=d` orders the results newest first. robots.txt closes sorted
//! results under `/category/list/` but not under `/carsearch`, so the keyword
//! route is the one the bot uses.

use std::sync::LazyLock;

use chrono::FixedOffset;
use regex_lite::Regex;
use scraper::{Html, Selector};
use serde::Deserialize;
use url::Url;

use super::html::sel;
use super::{SearchResults, SiteModel, SourceError, Target};
use crate::domain::{Currency, Listing, Price, SourceKind};

const NAME: &str = "Yahoo! Auctions Japan";
/// Yahoo's category for used and new passenger cars (中古車・新車).
const CAR_CATEGORY: &str = "26360";
/// Results per page.
const PAGE_SIZE: u32 = 50;
const LISTING_POINTER: &str = "/props/pageProps/initialState/search/items/listing";

pub struct YahooAuctions {
    base: Url,
}

impl YahooAuctions {
    #[must_use]
    pub fn new() -> Self {
        Self::with_base(Url::parse("https://auctions.yahoo.co.jp/").expect("known URL"))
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

impl Default for YahooAuctions {
    fn default() -> Self {
        Self::new()
    }
}

static NEXT_DATA: LazyLock<Selector> = LazyLock::new(|| sel("script#__NEXT_DATA__"));
static KEYWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\s]").expect("valid regex"));

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResultPage {
    items: Vec<Item>,
    #[serde(default)]
    total_results_available: Option<u64>,
    #[serde(default)]
    metadata: Metadata,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    /// No title contains the keyword, so the page shows thousands of loosely
    /// related cars instead.
    #[serde(default)]
    is_vector_search: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    auction_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    price: Option<u64>,
    #[serde(default)]
    buy_now_price: Option<u64>,
    #[serde(default)]
    bid_count: Option<u64>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    end_time: Option<String>,
    #[serde(default)]
    car_spec: Option<CarSpec>,
    #[serde(default)]
    category: Option<Named>,
    #[serde(default)]
    prefecture_code: Option<String>,
    #[serde(default)]
    seller: Option<Seller>,
    #[serde(default)]
    image_url: Option<String>,
    #[serde(default)]
    is_fixed_price: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CarSpec {
    #[serde(default)]
    mileage: Option<u64>,
    #[serde(default)]
    mileage_type: Option<String>,
    #[serde(default)]
    model_date: Option<u64>,
    #[serde(default)]
    repair_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seller {
    #[serde(default)]
    city: Option<String>,
    #[serde(default)]
    is_store: bool,
}

/// Prefecture names for the Japanese prefecture codes Yahoo uses.
const PREFECTURES: &[(&str, &str)] = &[
    ("01", "Hokkaido"),
    ("02", "Aomori"),
    ("03", "Iwate"),
    ("04", "Miyagi"),
    ("05", "Akita"),
    ("06", "Yamagata"),
    ("07", "Fukushima"),
    ("08", "Ibaraki"),
    ("09", "Tochigi"),
    ("10", "Gunma"),
    ("11", "Saitama"),
    ("12", "Chiba"),
    ("13", "Tokyo"),
    ("14", "Kanagawa"),
    ("15", "Niigata"),
    ("16", "Toyama"),
    ("17", "Ishikawa"),
    ("18", "Fukui"),
    ("19", "Yamanashi"),
    ("20", "Nagano"),
    ("21", "Gifu"),
    ("22", "Shizuoka"),
    ("23", "Aichi"),
    ("24", "Mie"),
    ("25", "Shiga"),
    ("26", "Kyoto"),
    ("27", "Osaka"),
    ("28", "Hyogo"),
    ("29", "Nara"),
    ("30", "Wakayama"),
    ("31", "Tottori"),
    ("32", "Shimane"),
    ("33", "Okayama"),
    ("34", "Hiroshima"),
    ("35", "Yamaguchi"),
    ("36", "Tokushima"),
    ("37", "Kagawa"),
    ("38", "Ehime"),
    ("39", "Kochi"),
    ("40", "Fukuoka"),
    ("41", "Saga"),
    ("42", "Nagasaki"),
    ("43", "Kumamoto"),
    ("44", "Oita"),
    ("45", "Miyazaki"),
    ("46", "Kagoshima"),
    ("47", "Okinawa"),
];

#[must_use]
pub fn prefecture(code: &str) -> Option<&'static str> {
    PREFECTURES
        .iter()
        .find(|(number, _)| *number == code)
        .map(|(_, name)| *name)
}

fn time(stamp: Option<&str>) -> Option<chrono::DateTime<FixedOffset>> {
    stamp.and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
}

fn read_repair(code: Option<&str>) -> Option<&'static str> {
    match code {
        Some("NONE") => Some("None"),
        Some("EXISTS") => Some("Repaired (accident history)"),
        _ => None,
    }
}

#[async_trait::async_trait]
impl super::Source for YahooAuctions {
    fn kind(&self) -> SourceKind {
        SourceKind::YahooAuctions
    }

    fn base_url(&self) -> Url {
        self.base.clone()
    }

    fn page_urls(&self, target: &Target, pages: u8) -> Result<Vec<Url>, SourceError> {
        let keyword = target.model.trim();
        if !KEYWORD.is_match(keyword) {
            return Err(SourceError::BadIdentifier {
                site: NAME,
                thing: "search keyword",
                identifier: keyword.to_string(),
            });
        }
        let mut urls = Vec::new();
        for page in 1..=pages.max(1) {
            let mut url = self.base.join("carsearch").expect("known URL");
            url.path_segments_mut()
                .expect("cannot be a base URL")
                .pop_if_empty()
                .extend([keyword]);
            url.query_pairs_mut()
                .append_pair("auccat", CAR_CATEGORY)
                .append_pair("s1", "new")
                .append_pair("o1", "d");
            if page > 1 {
                url.query_pairs_mut()
                    .append_pair("b", &(((page - 1) as u32 * PAGE_SIZE + 1).to_string()));
            }
            urls.push(url);
        }
        Ok(urls)
    }

    fn parse_page(&self, _page_url: &Url, body: &str) -> Result<SearchResults, SourceError> {
        let doc = Html::parse_document(body);
        let Some(script) = doc.select(&NEXT_DATA).next() else {
            return Err(Self::changed());
        };
        let json: serde_json::Value = serde_json::from_str(&script.text().collect::<String>())
            .map_err(|_| Self::changed())?;
        let page: ResultPage = serde_json::from_value(
            json.pointer(LISTING_POINTER)
                .cloned()
                .ok_or_else(Self::changed)?,
        )
        .map_err(|_| Self::changed())?;
        if page.metadata.is_vector_search {
            return Ok(SearchResults {
                listings: Vec::new(),
                total: Some(0),
            });
        }

        let mut listings = Vec::new();
        for item in page.items {
            let mut extra: Vec<(String, String)> = Vec::new();
            if let Some(bids) = item.bid_count.filter(|bids| *bids > 0) {
                extra.push(("Bids".into(), bids.to_string()));
            }
            if let Some(buy_now) = item.buy_now_price {
                extra.push((
                    if item.is_fixed_price {
                        "Price (fixed)"
                    } else {
                        "Buy now"
                    }
                    .into(),
                    Price {
                        amount: buy_now,
                        currency: Currency::Jpy,
                    }
                    .to_string(),
                ));
            }
            if let Some(repair) = read_repair(
                item.car_spec
                    .as_ref()
                    .and_then(|spec| spec.repair_type.as_deref()),
            ) {
                extra.push(("Repair history".into(), repair.to_string()));
            }
            extra.push((
                "Seller".into(),
                if item.seller.as_ref().is_some_and(|seller| seller.is_store) {
                    "Dealer".to_string()
                } else {
                    "Private seller".to_string()
                },
            ));
            if item
                .car_spec
                .as_ref()
                .is_some_and(|spec| spec.mileage_type.as_deref() == Some("UNKNOWN_MILEAGE"))
            {
                extra.push(("Mileage".into(), "Not stated".to_string()));
            }

            let place: Vec<String> = [
                item.prefecture_code
                    .as_deref()
                    .and_then(prefecture)
                    .map(str::to_string),
                item.seller.as_ref().and_then(|seller| seller.city.clone()),
            ]
            .into_iter()
            .flatten()
            .collect();

            listings.push(Listing {
                source: SourceKind::YahooAuctions,
                url: self
                    .base
                    .join(&format!("jp/auction/{}", item.auction_id))
                    .map(|url| url.to_string())
                    .unwrap_or_default(),
                id: item.auction_id,
                title: item.title,
                make: None,
                model: item.category.map(|category| category.name),
                year: item
                    .car_spec
                    .as_ref()
                    .and_then(|spec| spec.model_date)
                    .map(|date| (date / 10_000) as i16),
                mileage_km: item
                    .car_spec
                    .and_then(|spec| match spec.mileage_type.as_deref() {
                        Some("UNKNOWN_MILEAGE") | None => None,
                        Some(_) => spec.mileage,
                    })
                    .and_then(|mileage| u32::try_from(mileage).ok()),
                price: item.price.map(|amount| Price {
                    amount,
                    currency: Currency::Jpy,
                }),
                grade: None,
                ends_at: time(item.end_time.as_deref()),
                listed_at: time(item.start_time.as_deref()),
                location: (!place.is_empty()).then(|| place.join(", ")),
                image_url: item
                    .image_url
                    .and_then(|src| src.split('?').next().map(str::to_string)),
                extra,
            });
        }

        Ok(SearchResults {
            listings,
            total: page
                .total_results_available
                .and_then(|total| u32::try_from(total).ok()),
        })
    }

    fn index_url(&self, _make: &str) -> Result<Url, SourceError> {
        Err(SourceError::NoCatalogIndex { site: NAME })
    }

    fn parse_index(&self, _body: &str) -> Result<Vec<SiteModel>, SourceError> {
        Err(SourceError::NoCatalogIndex { site: NAME })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Source;

    macro_rules! fixture {
        (supra_newest.html) => {
            include_str!("../../tests/fixtures/yahoo_auctions/supra_newest.html")
        };
    }

    fn page() -> (YahooAuctions, Url) {
        let source = YahooAuctions::with_base(Url::parse("https://example.com/").unwrap());
        let url = source
            .page_urls(
                &Target {
                    make: String::new(),
                    model: "スープラ".into(),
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
    fn page_urls_search_vehicle_titles_newest_first() {
        let urls = YahooAuctions::new()
            .page_urls(
                &Target {
                    make: String::new(),
                    model: "スープラ".into(),
                },
                2,
            )
            .unwrap();
        assert_eq!(
            urls[0].to_string(),
            "https://auctions.yahoo.co.jp/carsearch/%E3%82%B9%E3%83%BC%E3%83%97%E3%83%A9?auccat=26360&s1=new&o1=d"
        );
        assert_eq!(
            urls[1].to_string(),
            "https://auctions.yahoo.co.jp/carsearch/%E3%82%B9%E3%83%BC%E3%83%97%E3%83%A9?auccat=26360&s1=new&o1=d&b=51"
        );
    }

    #[test]
    fn blank_keywords_are_rejected_and_path_characters_are_encoded() {
        let source = YahooAuctions::new();
        assert!(matches!(
            source.page_urls(
                &Target {
                    make: String::new(),
                    model: "   ".into()
                },
                1
            ),
            Err(SourceError::BadIdentifier {
                thing: "search keyword",
                ..
            })
        ));
        let url = source
            .page_urls(
                &Target {
                    make: String::new(),
                    model: "a/b?c#d".into(),
                },
                1,
            )
            .unwrap()
            .remove(0);
        assert_eq!(url.path(), "/carsearch/a%2Fb%3Fc%23d");
        assert_eq!(url.query(), Some("auccat=26360&s1=new&o1=d"));
    }

    #[test]
    fn a_recorded_result_page_is_read_completely() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .expect("parses");
        assert_eq!(parsed.total, Some(31));
        assert_eq!(parsed.listings.len(), 3);

        let first = &parsed.listings[0];
        assert_eq!(first.id, "s1257749090");
        assert_eq!(first.url, "https://example.com/jp/auction/s1257749090");
        assert!(first.title.contains("スープラ"), "{}", first.title);
        assert_eq!(first.model.as_deref(), Some("スープラ"));
        assert_eq!(first.year, Some(1993));
        assert_eq!(first.mileage_km, Some(29_400));
        assert_eq!(
            first.price,
            Some(Price {
                amount: 7_300_000,
                currency: Currency::Jpy
            })
        );
        assert_eq!(first.location.as_deref(), Some("Niigata, 上越市三田新田"));
        assert_eq!(
            first.ends_at.map(|date| date.to_rfc3339()).as_deref(),
            Some("2027-01-02T21:03:19+09:00")
        );
        assert_eq!(
            first.listed_at.map(|date| date.to_rfc3339()).as_deref(),
            Some("2026-12-26T15:39:10+09:00")
        );
        assert!(first.image_url.as_deref().is_some_and(|src| {
            src.starts_with("https://auc-pctr.c.yimg.jp/") && !src.contains('?')
        }));

        let extra = |listing: &Listing, label: &str| -> Option<String> {
            listing
                .extra
                .iter()
                .find(|(key, _)| key == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(extra(first, "Repair history").as_deref(), Some("None"));
        assert_eq!(extra(first, "Seller").as_deref(), Some("Dealer"));
        assert_eq!(
            extra(first, "Bids"),
            None,
            "an auction with no bids has no bid count"
        );
        assert_eq!(
            extra(first, "Buy now"),
            None,
            "this auction has no buy-now price"
        );
    }

    #[test]
    fn bids_and_buy_now_prices_are_reported() {
        let (source, url) = page();
        let item = serde_json::json!({
            "auctionId": "x1",
            "title": "Toyota Supra test",
            "price": 1000000,
            "buyNowPrice": 2500000,
            "bidCount": 5,
            "startTime": "2026-12-26T10:00:00+09:00",
            "endTime": "2026-12-29T10:00:00+09:00",
            "carSpec": { "mileage": 0, "mileageType": "UNKNOWN_MILEAGE", "modelDate": 19940101, "repairType": "EXISTS" },
            "seller": { "city": "Yokohama", "isStore": false },
            "imageUrl": "https://img.example/a.jpg?w=300",
            "isFixedPrice": false
        });
        let data = serde_json::json!({ "props": { "pageProps": { "initialState": { "search": {
            "items": { "listing": { "items": [item], "totalResultsAvailable": 1 }
        }}}}}});
        let body =
            format!("<script id=\"__NEXT_DATA__\" type=\"application/json\">{data}</script>");
        let parsed = source.parse_page(&url, &body).expect("parses");
        let listing = &parsed.listings[0];
        let extra = |label: &str| -> Option<String> {
            listing
                .extra
                .iter()
                .find(|(key, _)| key == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(extra("Bids").as_deref(), Some("5"));
        assert_eq!(extra("Buy now").as_deref(), Some("¥2,500,000"));
        assert_eq!(
            extra("Repair history").as_deref(),
            Some("Repaired (accident history)")
        );
        assert_eq!(extra("Seller").as_deref(), Some("Private seller"));
        assert_eq!(extra("Mileage").as_deref(), Some("Not stated"));
        assert_eq!(listing.mileage_km, None);
        assert_eq!(listing.year, Some(1994));
        assert_eq!(listing.location.as_deref(), Some("Yokohama"));
        assert_eq!(
            listing.image_url.as_deref(),
            Some("https://img.example/a.jpg")
        );
    }

    #[test]
    fn listings_with_unknown_mileage_do_not_invent_one() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_newest.html))
            .unwrap();
        for listing in &parsed.listings {
            if listing
                .extra
                .iter()
                .any(|(key, value)| key == "Mileage" && value == "Not stated")
            {
                assert_eq!(listing.mileage_km, None);
            }
        }
    }

    #[test]
    fn pages_without_embedded_results_are_a_changed_layout() {
        let (source, url) = page();
        assert!(matches!(
            source.parse_page(&url, "<html><body>メンテナンス中</body></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
        let wrong = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{}}}</script>"#;
        assert!(source.parse_page(&url, wrong).is_err());
    }

    #[test]
    fn loosely_related_cars_are_not_results() {
        let (source, url) = page();
        let body = fixture!(supra_newest.html)
            .replace("\"isVectorSearch\":false", "\"isVectorSearch\":true");
        let parsed = source.parse_page(&url, &body).expect("a result page");
        assert!(parsed.listings.is_empty());
        assert_eq!(parsed.total, Some(0));
    }

    #[test]
    fn yahoo_has_no_model_index_for_the_catalogue_builder() {
        let source = YahooAuctions::new();
        assert!(matches!(
            source.index_url("toyota"),
            Err(SourceError::NoCatalogIndex { .. })
        ));
        assert!(source.parse_index("").is_err());
    }

    #[test]
    fn prefecture_codes_resolve_to_names() {
        assert_eq!(prefecture("13"), Some("Tokyo"));
        assert_eq!(prefecture("47"), Some("Okinawa"));
        assert_eq!(prefecture("99"), None);
        let known: std::collections::HashSet<&str> =
            PREFECTURES.iter().map(|(code, _)| *code).collect();
        assert_eq!(known.len(), 47, "prefecture codes are unique");
    }

    #[test]
    fn times_and_repair_codes_are_read_or_left_out() {
        assert_eq!(time(Some("yesterday")), None);
        assert_eq!(read_repair(Some("NONE")), Some("None"));
        assert_eq!(
            read_repair(Some("EXISTS")),
            Some("Repaired (accident history)")
        );
        assert_eq!(read_repair(Some("NEW_CODE")), None);
    }
}
