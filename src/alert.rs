//! Turning a new listing into the message a server receives.
//!
//! The message is built as plain data here (text plus a Discord message
//! builder) so it can be checked without a connection to Discord: tests look
//! at the JSON the builder produces.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, TimeZone, Timelike};
use regex_lite::Regex;
use serenity::builder::{
    CreateActionRow, CreateAllowedMentions, CreateButton, CreateEmbed, CreateEmbedFooter,
    CreateMessage,
};
use serenity::model::colour::Colour;
use serenity::model::id::RoleId;

use crate::domain::{Currency, Listing, Price, SourceKind, jst};
use crate::store::{GuildSettings, Watch};

/// A made-up listing used by `/test-alert` and by previews of message
/// templates. It is not on any site.
#[must_use]
pub fn sample_listing() -> Listing {
    Listing {
        source: SourceKind::CarSensor,
        id: "SAMPLE".into(),
        url: "https://www.carsensor.net/usedcar/".into(),
        title: "サンプル: トヨタ スープラ RZ (sample listing)".into(),
        make: Some("トヨタ".into()),
        model: None,
        year: Some(1998),
        mileage_km: Some(64_000),
        price: Some(Price {
            amount: 3_980_000,
            currency: Currency::Jpy,
        }),
        grade: Some("4.5".into()),
        ends_at: None,
        listed_at: jst().with_ymd_and_hms(2026, 12, 26, 12, 0, 0).single(),
        location: Some("Aichi".into()),
        image_url: None,
        extra: vec![
            ("Transmission".into(), "MT".into()),
            ("Displacement".into(), "3000cc".into()),
            ("Repair history".into(), "None".into()),
        ],
    }
}

/// The message sent when neither the watch nor the server sets one.
pub const DEFAULT_MESSAGE: &str = "New {make} {model} listed on {source}!";

/// The longest message a server can configure, leaving room for the role
/// mention Discord adds in front of it.
pub const MAX_MESSAGE_LENGTH: usize = 1500;

/// The longest message text Discord accepts.
pub const DISCORD_TEXT_LIMIT: usize = 2000;

/// Cuts a text to at most `limit` characters, ending it with `…` when
/// something is left out. A short template can grow far beyond Discord's
/// limit once its placeholders are filled in.
#[must_use]
pub fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// Colour of the alert embed.
const EMBED_COLOUR: Colour = Colour::new(0xE2_71_1B);

static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([a-z_]+)\}").expect("valid regex"));

/// The placeholders a message may use.
const PLACEHOLDERS: &[&str] = &[
    "make", "model", "year", "mileage", "price", "grade", "location", "listed", "ends", "title",
    "source", "url", "ref",
];

/// Checks a message template. Returns the first unknown placeholder.
#[must_use]
pub fn template_problem(template: &str) -> Option<String> {
    if template.chars().count() > MAX_MESSAGE_LENGTH {
        return Some(format!(
            "The message is longer than {MAX_MESSAGE_LENGTH} characters."
        ));
    }
    for captures in PLACEHOLDER.captures_iter(template) {
        let name = &captures[1];
        if !PLACEHOLDERS.contains(&name) {
            let known = PLACEHOLDERS.join(", ");
            return Some(format!(
                "`{{{name}}}` is not a known placeholder. Known placeholders: {known}."
            ));
        }
    }
    None
}

/// Fills a template with the listing's details. Values the site does not
/// show appear as "unknown".
#[must_use]
pub fn render(template: &str, listing: &Listing, make: &str, model: &str) -> String {
    let mut values: BTreeMap<&str, String> = BTreeMap::new();
    values.insert("make", make.to_string());
    values.insert("model", model.to_string());
    values.insert(
        "year",
        listing
            .year
            .map_or_else(|| "unknown".into(), |year| year.to_string()),
    );
    values.insert(
        "mileage",
        listing.mileage_km.map_or_else(
            || "unknown".into(),
            |km| format!("{} km", crate::domain::group_thousands(u64::from(km))),
        ),
    );
    values.insert(
        "price",
        listing
            .price
            .as_ref()
            .map_or_else(|| "unknown".into(), ToString::to_string),
    );
    values.insert(
        "grade",
        listing.grade.clone().unwrap_or_else(|| "unknown".into()),
    );
    values.insert(
        "location",
        listing.location.clone().unwrap_or_else(|| "unknown".into()),
    );
    values.insert("title", listing.title.clone());
    values.insert("source", listing.source.to_string());
    values.insert("url", listing.url.clone());
    values.insert(
        "listed",
        listing
            .listed_at
            .map_or_else(|| "unknown".into(), |date| format_date(date, false)),
    );
    values.insert(
        "ends",
        listing
            .ends_at
            .map_or_else(|| "unknown".into(), |date| format_date(date, true)),
    );
    values.insert(
        "ref",
        extra_value(listing, "Reference").unwrap_or_else(|| listing.id.clone()),
    );

    PLACEHOLDER
        .replace_all(template, |captures: &regex_lite::Captures| {
            values
                .get(&captures[1])
                .cloned()
                .unwrap_or_else(|| captures[0].to_string())
        })
        .into_owned()
}

fn extra_value(listing: &Listing, label: &str) -> Option<String> {
    listing
        .extra
        .iter()
        .find(|(key, _)| key == label)
        .map(|(_, value)| value.clone())
}

/// `26 Dec 2026` in Japan's time zone, with the clock time when asked for.
#[must_use]
pub fn format_date(date: DateTime<chrono::FixedOffset>, with_time: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let local = date.with_timezone(&jst());
    let month = MONTHS[local.month0() as usize];
    if with_time {
        format!(
            "{} {month} {} {:02}:{:02} JST",
            local.day(),
            local.year(),
            local.hour(),
            local.minute()
        )
    } else {
        format!("{} {month} {}", local.day(), local.year())
    }
}

/// An alert ready to be posted.
#[derive(Debug, Clone)]
pub struct Alert {
    pub watch_id: i64,
    pub guild_id: u64,
    pub channel_id: u64,
    /// The role to ping, if any.
    pub role_id: Option<u64>,
    /// The server's message with the listing's details filled in.
    pub text: String,
    /// `Toyota Supra`
    pub label: String,
    pub listing: Listing,
}

impl Alert {
    /// Whether this server can receive the alert at all.
    #[must_use]
    pub fn deliverable(&self) -> bool {
        self.channel_id != 0
    }
}

/// Builds the alert for a listing that matched a watch.
///
/// Returns `None` when the server has not chosen an alert channel yet.
#[must_use]
pub fn build(watch: &Watch, settings: &GuildSettings, listing: &Listing) -> Option<Alert> {
    let channel_id = settings.alert_channel_id?;
    let template = watch
        .message
        .as_deref()
        .or(settings.default_message.as_deref())
        .unwrap_or(DEFAULT_MESSAGE);
    Some(Alert {
        watch_id: watch.id,
        guild_id: watch.guild_id,
        channel_id,
        role_id: watch.role_id.or(settings.default_role_id),
        text: render(template, listing, &watch.make_name, &watch.model_name),
        label: watch.label(),
        listing: listing.clone(),
    })
}

/// The Discord message for an alert: the role ping and the server's text, an
/// embed with the car's details and photo, and a button that opens the listing.
pub fn message(alert: &Alert) -> CreateMessage {
    let listing = &alert.listing;
    let mut content = String::new();
    if let Some(role) = alert.role_id {
        let _ = write!(content, "<@&{role}> ");
    }
    content.push_str(&alert.text);

    let mut embed = CreateEmbed::new().colour(EMBED_COLOUR).url(&listing.url);
    embed = embed.title(embed_title(&alert.label, listing));
    if !listing.title.is_empty() {
        embed = embed.description(&listing.title);
    }

    let facts = facts(listing);
    for (name, value) in &facts {
        embed = embed.field(*name, value, true);
    }
    if let Some(image) = &listing.image_url {
        embed = embed.thumbnail(image);
    }
    let footer = format!(
        "Watch #{} · {} · {}",
        alert.watch_id,
        listing.source,
        extra_value(listing, "Reference").unwrap_or_else(|| listing.id.clone())
    );
    embed = embed.footer(CreateEmbedFooter::new(footer));

    let mut message = CreateMessage::new()
        .content(shorten(&content, DISCORD_TEXT_LIMIT))
        .embed(embed)
        .components(vec![CreateActionRow::Buttons(vec![
            CreateButton::new_link(&listing.url)
                .label("Open listing")
                .emoji('🔗'),
        ])]);
    // Name the role explicitly so the ping goes through even when the role
    // is not mentionable by everyone, without allowing any other pings.
    message = match alert.role_id {
        Some(role) => {
            message.allowed_mentions(CreateAllowedMentions::new().roles(vec![RoleId::new(role)]))
        }
        None => message.allowed_mentions(CreateAllowedMentions::new()),
    };
    message
}

/// `<Toyota Supra · 1998>`: the watched model and the model year when known.
fn embed_title(label: &str, listing: &Listing) -> String {
    match listing.year {
        Some(year) => format!("{label} · {year}"),
        None => label.to_string(),
    }
}

/// The car's details as embed fields, skipping what the site does not show.
pub fn facts(listing: &Listing) -> Vec<(&'static str, String)> {
    let mut facts: Vec<(&'static str, String)> = Vec::new();
    let mut push = |name: &'static str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            facts.push((name, value));
        }
    };
    push("Price", listing.price.as_ref().map(ToString::to_string));
    push(
        "Mileage",
        listing
            .mileage_km
            .map(|km| format!("{} km", crate::domain::group_thousands(u64::from(km)))),
    );
    push("Year", listing.year.map(|year| year.to_string()));
    push("Grade", listing.grade.clone());
    push("Location", listing.location.clone());
    push(
        "Listed",
        listing.listed_at.map(|date| format_date(date, false)),
    );
    push(
        "Auction ends",
        listing.ends_at.map(|date| format_date(date, true)),
    );
    for (label, name) in [
        ("Transmission", "Transmission"),
        ("Displacement", "Displacement"),
        ("Repair history", "Repair history"),
        ("Colour", "Colour"),
        ("Bids", "Bids"),
        ("Buy now", "Buy now"),
    ] {
        push(name, extra_value(listing, label));
    }
    push("Source", Some(listing.source.to_string()));
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_that_grows_too_long_is_cut_instead_of_refused() {
        let template = "{title}".repeat(200);
        assert_eq!(template_problem(&template), None, "it is short enough");
        let settings = GuildSettings {
            guild_id: 1,
            alert_channel_id: Some(5),
            default_role_id: Some(9),
            default_message: Some(template),
        };
        let watch = watch();
        let alert = build(&watch, &settings, &sample_listing()).expect("an alert");
        assert!(alert.text.chars().count() > DISCORD_TEXT_LIMIT);
        let json = serde_json::to_value(message(&alert)).expect("json");
        let content = json["content"].as_str().expect("content");
        assert_eq!(content.chars().count(), DISCORD_TEXT_LIMIT);
        assert!(content.starts_with("<@&9> ") && content.ends_with('…'));
        assert_eq!(shorten("短い", 2), "短い");
    }
    use crate::domain::{Currency, Price, SourceKind};
    use chrono::{TimeZone, Utc};

    fn listing() -> Listing {
        Listing {
            source: SourceKind::YahooAuctions,
            id: "s1".into(),
            url: "https://auctions.yahoo.co.jp/jp/auction/s1".into(),
            title: "トヨタ スープラ 3.0 SZ".into(),
            make: None,
            model: None,
            year: Some(1993),
            mileage_km: Some(29_400),
            price: Some(Price {
                amount: 7_300_000,
                currency: Currency::Jpy,
            }),
            grade: None,
            ends_at: Some(jst().with_ymd_and_hms(2027, 1, 2, 21, 3, 0).unwrap()),
            listed_at: Some(jst().with_ymd_and_hms(2026, 12, 26, 15, 39, 0).unwrap()),
            location: Some("Niigata".into()),
            image_url: Some("https://img.example/a.jpg".into()),
            extra: vec![("Bids".into(), "5".into())],
        }
    }

    fn settings() -> GuildSettings {
        GuildSettings {
            guild_id: 1,
            alert_channel_id: Some(500),
            default_role_id: Some(42),
            default_message: None,
        }
    }

    fn watch() -> Watch {
        Watch {
            id: 7,
            guild_id: 1,
            make_id: "toyota".into(),
            model_id: "supra".into(),
            make_name: "Toyota".into(),
            model_name: "Supra".into(),
            role_id: None,
            message: None,
            filters: crate::store::Filters::default(),
            enabled: true,
            created_by: 1,
            created_at: Utc::now(),
            last_match_at: None,
            match_count: 0,
        }
    }

    #[test]
    fn templates_are_checked_before_they_are_saved() {
        assert_eq!(template_problem("Supra! {year} {price}"), None);
        let problem = template_problem("{year} {horsepower}").expect("rejected");
        assert!(problem.contains("horsepower"), "{problem}");
        assert!(problem.contains("mileage"), "{problem}");
        assert!(template_problem(&"x".repeat(1501)).is_some());
    }

    #[test]
    fn templates_are_filled_with_the_listings_details() {
        let text = render(
            "{year} {make} {model} for {price} with {mileage}, listed {listed}, ends {ends}",
            &listing(),
            "Toyota",
            "Supra",
        );
        assert_eq!(
            text,
            "1993 Toyota Supra for ¥7,300,000 with 29,400 km, listed 26 Dec 2026, ends 2 Jan 2027 21:03 JST"
        );
    }

    #[test]
    fn missing_details_read_as_unknown_instead_of_disappearing() {
        let bare = Listing {
            price: None,
            mileage_km: None,
            year: None,
            listed_at: None,
            ..listing()
        };
        let text = render(
            "Year {year}, {price}, {mileage}, listed {listed}",
            &bare,
            "Toyota",
            "Supra",
        );
        assert_eq!(text, "Year unknown, unknown, unknown, listed unknown");
        assert_eq!(render("{ref}", &bare, "Toyota", "Supra"), "s1");
    }

    #[test]
    fn the_default_message_names_the_car_and_the_site() {
        let alert = build(&watch(), &settings(), &listing()).expect("alert");
        assert_eq!(
            alert.text,
            "New Toyota Supra listed on Yahoo! Auctions Japan!"
        );
        assert_eq!(alert.channel_id, 500);
        assert_eq!(alert.role_id, Some(42), "the server's default role is used");
        assert!(alert.deliverable());
    }

    #[test]
    fn a_watch_can_override_the_servers_role_and_message() {
        let mut watch = watch();
        watch.role_id = Some(99);
        watch.message = Some("Get this {model}!".into());
        let alert = build(&watch, &settings(), &listing()).expect("alert");
        assert_eq!(alert.role_id, Some(99));
        assert_eq!(alert.text, "Get this Supra!");
    }

    #[test]
    fn nothing_is_sent_until_the_server_has_an_alert_channel() {
        let no_channel = GuildSettings {
            alert_channel_id: None,
            ..settings()
        };
        assert!(build(&watch(), &no_channel, &listing()).is_none());
    }

    #[test]
    fn the_message_pings_exactly_the_watched_role() {
        let alert = build(&watch(), &settings(), &listing()).expect("alert");
        let json = serde_json::to_value(message(&alert)).expect("serialises");
        assert_eq!(
            json["content"],
            "<@&42> New Toyota Supra listed on Yahoo! Auctions Japan!"
        );
        assert_eq!(
            json["allowed_mentions"],
            serde_json::json!({ "parse": [], "roles": ["42"], "users": [] })
        );

        let embed = &json["embeds"][0];
        assert_eq!(embed["title"], "Toyota Supra · 1993");
        assert_eq!(embed["description"], "トヨタ スープラ 3.0 SZ");
        assert_eq!(embed["url"], "https://auctions.yahoo.co.jp/jp/auction/s1");
        assert_eq!(embed["thumbnail"]["url"], "https://img.example/a.jpg");
        let fields: serde_json::Map<String, serde_json::Value> = embed["fields"]
            .as_array()
            .expect("fields")
            .iter()
            .map(|field| {
                (
                    field["name"].as_str().unwrap().to_string(),
                    field["value"].clone(),
                )
            })
            .collect();
        assert_eq!(fields["Price"], "¥7,300,000");
        assert_eq!(fields["Mileage"], "29,400 km");
        assert_eq!(fields["Year"], "1993");
        assert_eq!(fields["Location"], "Niigata");
        assert_eq!(fields["Listed"], "26 Dec 2026");
        assert_eq!(fields["Auction ends"], "2 Jan 2027 21:03 JST");
        assert_eq!(fields["Bids"], "5");
        assert!(
            !fields.contains_key("Grade"),
            "details the site does not show are left out"
        );

        let button = &json["components"][0]["components"][0];
        assert_eq!(button["style"], 5);
        assert_eq!(button["label"], "Open listing");
        assert_eq!(button["url"], "https://auctions.yahoo.co.jp/jp/auction/s1");
    }

    #[test]
    fn without_a_role_nothing_is_pinged() {
        let settings = GuildSettings {
            default_role_id: None,
            ..settings()
        };
        let alert = build(&watch(), &settings, &listing()).expect("alert");
        assert_eq!(alert.role_id, None);
        let json = serde_json::to_value(message(&alert)).expect("serialises");
        assert!(!json["content"].as_str().unwrap().contains("<@&"));
        assert_eq!(
            json["allowed_mentions"],
            serde_json::json!({ "parse": [], "roles": [], "users": [] })
        );
    }
}
