//! Core data types shared across the bot: listings, prices and text parsing.
//!
//! Everything here is plain data plus pure functions, so scrapers, the matcher
//! and the alert renderer can be tested without touching the network.

use std::fmt;
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};

/// Japan Standard Time (UTC+9). Every site the bot reads publishes dates in JST.
#[must_use]
pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 60 * 60).expect("UTC+9 is a valid offset")
}

/// One site the bot knows how to read.
///
/// The order of the variants is the order they appear in Discord menus and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Goo-net Exchange, the English export site of Japan's largest used-car
    /// database. Dealer stock located in Japan, priced in yen.
    GooNet,
    /// CARSENSOR, a large Japanese used-car site from Recruit. Dealer stock
    /// located in Japan, priced in yen, with a "newest first" ordering.
    CarSensor,
    /// Car From Japan, an exporter marketplace. Stock located in Japan,
    /// priced in yen, newest first, with a listing timestamp.
    CarFromJapan,
    /// Yahoo! Auctions Japan, passenger vehicles. Public auctions run by
    /// dealers and individuals; prices are current bids or buy-now prices.
    YahooAuctions,
}

impl SourceKind {
    /// Every source the bot knows about, disabled or not.
    pub const ALL: &'static [Self] = &[
        Self::CarSensor,
        Self::CarFromJapan,
        Self::GooNet,
        Self::YahooAuctions,
    ];

    /// Stable key used in the database, in `config.toml` and in URLs.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::GooNet => "goo_net",
            Self::CarSensor => "car_sensor",
            Self::CarFromJapan => "car_from_japan",
            Self::YahooAuctions => "yahoo_auctions",
        }
    }

    /// Short name shown in Discord.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::GooNet => "Goo-net Exchange",
            Self::CarSensor => "CARSENSOR",
            Self::CarFromJapan => "Car From Japan",
            Self::YahooAuctions => "Yahoo! Auctions Japan",
        }
    }

    /// What kind of listings the site carries, shown when a watch is created.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::GooNet => "Used cars at Japanese dealers, priced in yen.",
            Self::CarSensor => "Used cars at Japanese dealers, priced in yen, newest first.",
            Self::CarFromJapan => {
                "Cars for export from Japanese stock, priced in yen, newest first."
            }
            Self::YahooAuctions => {
                "Auction listings from dealers and private sellers. Prices are bids."
            }
        }
    }

    /// Parses a key produced by [`Self::key`].
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.key() == key)
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// A currency the bot can format. Unknown symbols keep their raw code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Currency {
    Jpy,
    Usd,
    Eur,
    Gbp,
    Other(String),
}

impl Currency {
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Jpy => "JPY",
            Self::Usd => "USD",
            Self::Eur => "EUR",
            Self::Gbp => "GBP",
            Self::Other(code) => code,
        }
    }

    #[must_use]
    pub fn is_yen(&self) -> bool {
        matches!(self, Self::Jpy)
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A price as shown on a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub amount: u64,
    pub currency: Currency,
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = group_thousands(self.amount);
        match self.currency {
            Currency::Jpy => write!(f, "¥{digits}"),
            Currency::Usd => write!(f, "${digits}"),
            Currency::Eur => write!(f, "€{digits}"),
            Currency::Gbp => write!(f, "£{digits}"),
            Currency::Other(ref code) => write!(f, "{digits} {code}"),
        }
    }
}

/// One vehicle found on a source.
///
/// Adapters fill what the list view of the site offers; anything the page does
/// not show stays `None` rather than being guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub source: SourceKind,
    /// Identifier that stays stable while the listing is online.
    pub id: String,
    /// Absolute URL of the listing's detail page.
    pub url: String,
    /// Headline text exactly as the site shows it (usually make, model, trim).
    pub title: String,
    pub make: Option<String>,
    pub model: Option<String>,
    /// Model year.
    pub year: Option<i16>,
    pub mileage_km: Option<u32>,
    pub price: Option<Price>,
    /// Condition grade when the site publishes one (auction grade, etc.).
    pub grade: Option<String>,
    /// When the listing stops being available, for sites that sell by auction.
    pub ends_at: Option<DateTime<FixedOffset>>,
    /// When the listing was published, on sites that show it.
    pub listed_at: Option<DateTime<FixedOffset>>,
    pub location: Option<String>,
    pub image_url: Option<String>,
    /// Other useful fields the site shows (transmission, displacement, ...).
    pub extra: Vec<(String, String)>,
}

impl Listing {
    /// Text used to match a listing against a watch: title plus the separate
    /// make and model fields when the site provides them.
    #[must_use]
    pub fn match_text(&self) -> String {
        let mut text = self.title.clone();
        if let Some(make) = &self.make {
            text.push(' ');
            text.push_str(make);
        }
        if let Some(model) = &self.model {
            text.push(' ');
            text.push_str(model);
        }
        text
    }

    /// Short label for embed titles: year, make and model when known.
    #[must_use]
    pub fn headline(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled listing"
        } else {
            self.title.trim()
        }
    }
}

/// Formats an integer with comma thousands separators.
#[must_use]
pub fn group_thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").expect("valid regex"));

/// Reads a count such as `206`, `10,800` or `127`. Anything that is not one
/// plain number (text, a range) yields `None`.
#[must_use]
pub fn parse_count(text: &str) -> Option<u32> {
    grouped_number(text.trim())?.try_into().ok()
}

/// Splits a number that uses commas or spaces as thousands separators.
/// Returns `None` if the string mixes separators in a way that is not a plain
/// grouped number (so free text with several numbers is not misread).
fn grouped_number(text: &str) -> Option<u64> {
    let mut parts = DIGITS.find_iter(text).map(|m| m.as_str());
    let first = parts.next()?;
    let mut digits = String::from(first);
    for part in parts {
        if part.len() != 3 {
            return None;
        }
        digits.push_str(part);
    }
    digits.parse().ok()
}

/// Reads a yen price such as `¥6,428,000`, `￥6,428,000`, `6,428,000円` or
/// `6428000`. Returns `None` for "ASK", "Price on request" and similar.
#[must_use]
pub fn parse_yen(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let body = text
        .trim()
        .trim_start_matches("JPY")
        .trim_start_matches(['¥', '￥'])
        .trim_start_matches("JPY")
        .trim_end_matches('円')
        .trim();
    if body.is_empty() {
        return None;
    }
    grouped_number(body)
}

/// Reads a dollar price such as `$56,999` or `USD 12,000`.
#[must_use]
pub fn parse_dollars(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let body = text
        .trim_start_matches('$')
        .trim_start_matches("USD")
        .trim_start_matches('$')
        .trim();
    if body.is_empty() {
        return None;
    }
    grouped_number(body)
}

/// Reads mileage written as `40,000 km`, `40000km`, `5.6万km` or `12万km`.
#[must_use]
pub fn parse_mileage_km(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(index) = text.find('万') {
        let number: f64 = text[..index].trim().parse().ok()?;
        if !number.is_finite() || number < 0.0 {
            return None;
        }
        return Some((number * 10_000.0).round() as u32);
    }
    let prefix = text
        .split(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
        .find(|part| !part.is_empty())?;
    if prefix.contains('.') {
        // A decimal number without 万 (e.g. `5.6`) is in tens of thousands of km.
        let number: f64 = prefix.replace(',', "").parse().ok()?;
        return Some((number * 10_000.0).round() as u32);
    }
    grouped_number(prefix).and_then(|kilometers| u32::try_from(kilometers).ok())
}

/// Reads a model year from `2019.12`, `2019/12`, `2019` or `12.2019`.
#[must_use]
pub fn parse_year(text: &str) -> Option<i16> {
    let text = text.trim();
    for part in text.split(['.', '/', '-', ' ']) {
        if part.len() == 4
            && let Ok(year) = part.parse::<i16>()
            && (1900..=2100).contains(&year)
        {
            return Some(year);
        }
    }
    None
}

/// Reads calendar dates such as `2026/12/27` or `2026-12-27`, with or without
/// a clock time after them.
#[must_use]
pub fn parse_date(text: &str, tz: FixedOffset) -> Option<DateTime<FixedOffset>> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 10
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = text[0..4].parse().ok()?;
    let month: u32 = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let time = text
        .get(11..16)
        .and_then(|clock| chrono::NaiveTime::parse_from_str(clock, "%H:%M").ok())
        .unwrap_or_default();
    use chrono::TimeZone as _;
    tz.from_local_datetime(&date.and_time(time)).single()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn yen_prices_from_real_pages() {
        assert_eq!(parse_yen("¥6,428,000"), Some(6_428_000));
        assert_eq!(parse_yen("￥6,428,000"), Some(6_428_000));
        assert_eq!(parse_yen("6,428,000円"), Some(6_428_000));
        assert_eq!(parse_yen("6428000"), Some(6_428_000));
        assert_eq!(parse_yen("  ¥ 980,000 "), Some(980_000));
    }

    #[test]
    fn yen_prices_reject_text_without_a_single_price() {
        assert_eq!(parse_yen("ASK"), None);
        assert_eq!(parse_yen("Price on request"), None);
        assert_eq!(parse_yen(""), None);
        assert_eq!(parse_yen("¥1,000 - ¥2,000"), None);
    }

    #[test]
    fn dollar_prices() {
        assert_eq!(parse_dollars("$56,999"), Some(56_999));
        assert_eq!(parse_dollars("USD 12,000"), Some(12_000));
        assert_eq!(parse_dollars("$0"), Some(0));
        assert_eq!(parse_dollars("Call us"), None);
    }

    #[test]
    fn mileage_in_both_notations() {
        assert_eq!(parse_mileage_km("40,000 km"), Some(40_000));
        assert_eq!(parse_mileage_km("40000km"), Some(40_000));
        assert_eq!(parse_mileage_km("94992"), Some(94_992));
        assert_eq!(parse_mileage_km("5.6万km"), Some(56_000));
        assert_eq!(parse_mileage_km("12万km"), Some(120_000));
        assert_eq!(parse_mileage_km("0.5万km"), Some(5_000));
        assert_eq!(parse_mileage_km("- km"), None);
        assert_eq!(parse_mileage_km(""), None);
    }

    #[test]
    fn model_years() {
        assert_eq!(parse_year("2019.12"), Some(2019));
        assert_eq!(parse_year("12.2019"), Some(2019));
        assert_eq!(parse_year("1993"), Some(1993));
        assert_eq!(parse_year("2019 (R1)"), Some(2019));
        assert_eq!(parse_year("n/a"), None);
    }

    #[test]
    fn calendar_dates() {
        let date = parse_date("2026/12/27", jst()).expect("parses");
        assert_eq!(
            date.date_naive(),
            chrono::NaiveDate::from_ymd_opt(2026, 12, 27).unwrap()
        );
        let stamped = parse_date("2026-01-15 09:30", jst()).expect("parses");
        assert_eq!(
            jst().with_ymd_and_hms(2026, 1, 15, 9, 30, 0).unwrap(),
            stamped
        );
        assert_eq!(parse_date("27/12/2026", jst()), None);
        assert_eq!(parse_date("new arrival", jst()), None);
    }

    #[test]
    fn thousands_grouping() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1_000), "1,000");
        assert_eq!(group_thousands(6_428_000), "6,428,000");
    }

    #[test]
    fn prices_format_with_their_symbol() {
        assert_eq!(
            Price {
                amount: 6_428_000,
                currency: Currency::Jpy
            }
            .to_string(),
            "¥6,428,000"
        );
        assert_eq!(
            Price {
                amount: 56_999,
                currency: Currency::Usd
            }
            .to_string(),
            "$56,999"
        );
        assert_eq!(
            Price {
                amount: 10,
                currency: Currency::Other("AUD".into())
            }
            .to_string(),
            "10 AUD"
        );
    }

    #[test]
    fn source_keys_round_trip() {
        for kind in SourceKind::ALL {
            assert_eq!(SourceKind::from_key(kind.key()), Some(*kind));
        }
        assert_eq!(SourceKind::from_key("not_a_site"), None);
    }
}
