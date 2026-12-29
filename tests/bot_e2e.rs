//! The whole bot against a fake Discord: it comes online over a real gateway
//! connection, and slash commands, dropdowns and buttons do what they should
//! with a real database behind them. No site is contacted.
//!
//! The parts this cannot cover, because the fake is not the real thing, are
//! Discord's own validation of what the bot sends. `docs/deployment.md` has
//! the steps to confirm those against a real server.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::fake_discord::*;
use jdm_auction_radar::catalog::Catalog;
use jdm_auction_radar::config::{Config, SourceConfig};
use jdm_auction_radar::discord;
use jdm_auction_radar::store::Store;
use serde_json::json;

/// A configuration with one site enabled. The site is never contacted during
/// the test: there is no watch until the end, and the next check is 15
/// minutes away.
fn config() -> Config {
    let mut sources = BTreeMap::new();
    sources.insert(
        "car_sensor".into(),
        SourceConfig {
            enabled: true,
            ..SourceConfig::default()
        },
    );
    Config {
        discord: Default::default(),
        storage: Default::default(),
        scanner: Default::default(),
        sources,
    }
}

/// Starts the fake Discord and the bot, and waits until the bot is online.
/// Set `E2E_LOG=1` to see the bot's log while a test runs.
async fn online_bot() -> (Arc<FakeDiscord>, Store) {
    if std::env::var_os("E2E_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("serenity=debug,jdm_auction_radar=debug,wiremock=off")
            .with_test_writer()
            .try_init();
    }
    let fake = FakeDiscord::start().await;
    let dir = tempfile::tempdir().expect("a folder for the database");
    let database = dir.path().join("radar.db");
    // Keep the folder alive for the whole test.
    std::mem::forget(dir);
    let store = Store::open(&database).await.expect("database");
    let http = discord::http_client("test-token", Some(&fake.rest.uri()));
    let bot = discord::run(http, store.clone(), Catalog::built_in(), config());
    tokio::spawn(async move {
        if let Err(err) = bot.await {
            panic!("the bot stopped: {err}");
        }
    });
    fake.wait_until_online().await;
    (fake, store)
}

async fn run_command(
    fake: &FakeDiscord,
    id: u64,
    name: &str,
    options: serde_json::Value,
) -> serde_json::Value {
    fake.event("INTERACTION_CREATE", command(id, name, options))
        .await;
    interaction_response(fake, id).await
}

/// Runs an interaction the test built itself and returns the bot's response.
async fn run_interaction(
    fake: &FakeDiscord,
    id: u64,
    interaction: serde_json::Value,
) -> serde_json::Value {
    fake.event("INTERACTION_CREATE", interaction).await;
    interaction_response(fake, id).await
}

/// Runs one interaction and checks the error was phrased for the member.
async fn refused(fake: &FakeDiscord, id: u64, interaction: serde_json::Value) -> String {
    fake.event("INTERACTION_CREATE", interaction).await;
    let response = interaction_response(fake, id).await;
    assert_eq!(response["type"], 4, "a refusal is a message");
    assert_eq!(
        response["data"]["flags"], 64,
        "the refusal is visible to the member only"
    );
    content(&response).to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bot_comes_online_and_registers_its_commands() {
    let (fake, _store) = online_bot().await;
    let registration = fake
        .request(|request| {
            request.method.as_str() == "PUT" && request.url.path().contains("/commands")
        })
        .await;
    let registered = body(&registration);
    let names: Vec<&str> = registered
        .as_array()
        .expect("a list of commands")
        .iter()
        .filter_map(|command| command["name"].as_str())
        .collect();
    assert_eq!(
        names,
        ["help", "config", "watch", "test-alert", "status", "scan"]
    );
    assert_eq!(
        registered
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "config")
            .unwrap()["default_member_permissions"],
        "32",
        "the config commands are for administrators only"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bot_registers_its_commands_in_each_server_discord_names() {
    let (fake, _store) = online_bot().await;
    let sent_to = |guild: u64| {
        let path = format!("/guilds/{guild}/commands");
        move |request: &wiremock::Request| {
            request.method.as_str() == "PUT" && request.url.path().ends_with(&path)
        }
    };
    let names = |request: &wiremock::Request| -> Vec<String> {
        body(request)
            .as_array()
            .expect("a list of commands")
            .iter()
            .filter_map(|command| command["name"].as_str().map(str::to_string))
            .collect()
    };
    let every_command = ["help", "config", "watch", "test-alert", "status", "scan"];

    // Discord names the server the bot is in right after sign-in.
    let in_first = fake.request(sent_to(GUILD_ID)).await;
    assert_eq!(
        names(&in_first),
        every_command,
        "the commands are registered in the server at once"
    );

    // The bot is added to another server while it is running.
    let other = GUILD_ID + 40;
    fake.event("GUILD_CREATE", guild(other, "Second Server"))
        .await;
    let in_other = fake.request(sent_to(other)).await;
    assert_eq!(
        names(&in_other),
        every_command,
        "the commands are registered in the new server at once, with no restart"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_watch_is_created_through_the_dropdowns() {
    let (fake, store) = online_bot().await;

    let start = run_command(&fake, 1, "watch", subcommand("add", json!([]))).await;
    assert_eq!(start["type"], 4);
    assert_eq!(
        start["data"]["flags"], 64,
        "the dropdowns are for the member only"
    );
    assert_eq!(first_dropdown(&start), "watch:make:0");
    let makes = dropdown_labels(&start);
    assert!(makes.iter().any(|label| label == "Toyota"), "{makes:?}");
    assert!(
        !makes.iter().any(|label| label.contains("page")),
        "every make fits on one page: {makes:?}"
    );

    fake.event(
        "INTERACTION_CREATE",
        select(2, "watch:make:0", "pick:toyota"),
    )
    .await;
    let models = interaction_response(&fake, 2).await;
    assert_eq!(
        models["type"], 7,
        "choosing a make updates the same message"
    );
    assert_eq!(first_dropdown(&models), "watch:model:toyota:0");
    let labels = dropdown_labels(&models);
    assert_eq!(labels[0], "All Toyota models");
    // Toyota has more models than fit on one page; this one is on the first.
    assert!(labels.iter().any(|label| label == "Altezza"), "{labels:?}");

    fake.event(
        "INTERACTION_CREATE",
        select(3, "watch:model:toyota:0", "pick:altezza"),
    )
    .await;
    let summary = interaction_response(&fake, 3).await;
    assert_eq!(
        button_ids(&summary),
        [
            "watch:create:toyota:altezza",
            "watch:back:toyota:altezza",
            "watch:cancel:toyota:altezza"
        ]
    );
    assert!(
        content(&summary).contains("New watch: Toyota Altezza"),
        "{}",
        content(&summary)
    );
    assert!(
        content(&summary).contains("CARSENSOR"),
        "{}",
        content(&summary)
    );
    assert!(
        store.watches_for_guild(GUILD_ID).await.unwrap().is_empty(),
        "nothing is saved before Create"
    );

    fake.event(
        "INTERACTION_CREATE",
        press(4, "watch:create:toyota:altezza"),
    )
    .await;
    let created = interaction_response(&fake, 4).await;
    assert!(
        content(&created).contains("Watch #1 created: Toyota Altezza"),
        "{}",
        content(&created)
    );
    assert!(
        content(&created).contains("/config channel"),
        "{}",
        content(&created)
    );
    assert!(button_ids(&created).is_empty(), "the flow is finished");

    let watches = store.watches_for_guild(GUILD_ID).await.unwrap();
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0].label(), "Toyota Altezza");
    assert_eq!(
        (watches[0].make_id.as_str(), watches[0].model_id.as_str()),
        ("toyota", "altezza")
    );
    assert_eq!(watches[0].created_by, OWNER_ID);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backing_out_and_cancelling_save_nothing() {
    let (fake, store) = online_bot().await;
    run_command(&fake, 1, "watch", subcommand("add", json!([]))).await;

    // Choose a make, a model, then go back to the models and cancel.
    fake.event(
        "INTERACTION_CREATE",
        select(2, "watch:make:0", "pick:nissan"),
    )
    .await;
    interaction_response(&fake, 2).await;
    fake.event(
        "INTERACTION_CREATE",
        select(3, "watch:model:nissan:0", "pick:silvia"),
    )
    .await;
    interaction_response(&fake, 3).await;
    fake.event("INTERACTION_CREATE", press(4, "watch:back:nissan:silvia"))
        .await;
    let back = interaction_response(&fake, 4).await;
    assert_eq!(first_dropdown(&back), "watch:model:nissan:0");
    fake.event("INTERACTION_CREATE", press(5, "watch:cancel:nissan:silvia"))
        .await;
    let cancelled = interaction_response(&fake, 5).await;
    assert_eq!(content(&cancelled), "Cancelled. Nothing was saved.");
    assert!(button_ids(&cancelled).is_empty());
    assert!(store.watches_for_guild(GUILD_ID).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_choice_restarts_the_flow_instead_of_failing() {
    let (fake, _store) = online_bot().await;
    run_command(&fake, 1, "watch", subcommand("add", json!([]))).await;
    fake.event(
        "INTERACTION_CREATE",
        select(2, "watch:make:0", "pick:nosuchmake"),
    )
    .await;
    let reply = interaction_response(&fake, 2).await;
    assert_eq!(
        first_dropdown(&reply),
        "watch:make:0",
        "the flow starts over at the makes"
    );
    assert!(content(&reply).contains("step 1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_are_set_and_a_test_alert_is_posted_with_them() {
    let (fake, store) = online_bot().await;

    let channel = run_interaction(
        &fake,
        1,
        command_with_resolved(
            1,
            "config",
            subcommand(
                "channel",
                json!([{ "name": "channel", "type": 7, "value": CHANNEL_ID.to_string() }]),
            ),
            json!({ "channels": { CHANNEL_ID.to_string(): resolved_channel() } }),
        ),
    )
    .await;
    assert!(
        content(&channel).contains(&format!("<#{CHANNEL_ID}>")),
        "{}",
        content(&channel)
    );
    assert_eq!(
        store
            .guild_settings(GUILD_ID)
            .await
            .unwrap()
            .alert_channel_id,
        Some(CHANNEL_ID)
    );

    let role = run_interaction(
        &fake,
        2,
        command_with_resolved(
            2,
            "config",
            subcommand(
                "role",
                json!([{ "name": "role", "type": 8, "value": ROLE_ID.to_string() }]),
            ),
            json!({ "roles": { ROLE_ID.to_string(): resolved_role() } }),
        ),
    )
    .await;
    assert!(
        content(&role).contains(&format!("<@&{ROLE_ID}>")),
        "{}",
        content(&role)
    );
    assert_eq!(
        store
            .guild_settings(GUILD_ID)
            .await
            .unwrap()
            .default_role_id,
        Some(ROLE_ID)
    );

    let message = run_command(
        &fake,
        3,
        "config",
        subcommand("message", json!([{ "name": "message", "type": 3, "value": "Supra time! Built {year}, asking {price}" }])),
    )
    .await;
    assert!(
        content(&message).contains("Supra time! Built 1998, asking ¥3,980,000"),
        "{}",
        content(&message)
    );
    assert_eq!(
        store
            .guild_settings(GUILD_ID)
            .await
            .unwrap()
            .default_message
            .as_deref(),
        Some("Supra time! Built {year}, asking {price}")
    );

    let bad = run_command(
        &fake,
        4,
        "config",
        subcommand(
            "message",
            json!([{ "name": "message", "type": 3, "value": "{horsepower}" }]),
        ),
    )
    .await;
    assert!(
        content(&bad).contains("horsepower") && content(&bad).contains("not a known placeholder"),
        "{}",
        content(&bad)
    );

    let test = run_command(&fake, 5, "test-alert", json!([])).await;
    assert!(
        content(&test).contains(&format!("Sent a sample alert to <#{CHANNEL_ID}>")),
        "{}",
        content(&test)
    );
    let posted = fake
        .request(|request| {
            request.method.as_str() == "POST"
                && request
                    .url
                    .path()
                    .ends_with(&format!("/channels/{CHANNEL_ID}/messages"))
        })
        .await;
    let alert = body(&posted);
    assert_eq!(
        alert["content"],
        format!("<@&{ROLE_ID}> Supra time! Built 1998, asking ¥3,980,000")
    );
    assert_eq!(
        alert["allowed_mentions"]["roles"],
        json!([ROLE_ID.to_string()])
    );
    assert_eq!(alert["embeds"][0]["title"], "Toyota Supra · 1998");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watches_are_listed_limited_paused_and_removed() {
    let (fake, store) = online_bot().await;
    run_command(&fake, 1, "watch", subcommand("add", json!([]))).await;
    fake.event(
        "INTERACTION_CREATE",
        select(2, "watch:make:0", "pick:toyota"),
    )
    .await;
    interaction_response(&fake, 2).await;
    fake.event(
        "INTERACTION_CREATE",
        select(3, "watch:model:toyota:0", "pick:altezza"),
    )
    .await;
    interaction_response(&fake, 3).await;
    // Wait for the summary to have become a saved watch before listing it.
    fake.event(
        "INTERACTION_CREATE",
        press(4, "watch:create:toyota:altezza"),
    )
    .await;
    interaction_response(&fake, 4).await;

    let list = run_command(&fake, 5, "watch", subcommand("list", json!([]))).await;
    assert_eq!(
        list["data"]["embeds"][0]["fields"][0]["value"], "#1 Altezza",
        "{}",
        list
    );

    let limit = run_command(
        &fake,
        6,
        "watch",
        subcommand(
            "limit",
            json!([
                { "name": "id", "type": 4, "value": 1 },
                { "name": "max_price", "type": 4, "value": 2_500_000 },
                { "name": "min_year", "type": 4, "value": 1993 }
            ]),
        ),
    )
    .await;
    assert!(
        content(&limit).contains("(built 1993 or later, up to ¥2,500,000)"),
        "{}",
        content(&limit)
    );
    assert_eq!(
        store.watch(1).await.unwrap().unwrap().filters.max_price_jpy,
        Some(2_500_000)
    );
    assert_eq!(
        store.watch(1).await.unwrap().unwrap().filters.min_year,
        Some(1993)
    );

    let show = run_command(
        &fake,
        7,
        "watch",
        subcommand("show", json!([{ "name": "id", "type": 4, "value": 1 }])),
    )
    .await;
    assert!(
        content(&show).contains("Active") && content(&show).contains("Checked on: CARSENSOR"),
        "{}",
        content(&show)
    );

    let pause = run_command(
        &fake,
        8,
        "watch",
        subcommand("pause", json!([{ "name": "id", "type": 4, "value": 1 }])),
    )
    .await;
    assert!(content(&pause).contains("is paused"), "{}", content(&pause));
    assert!(!store.watch(1).await.unwrap().unwrap().enabled);

    let resume = run_command(
        &fake,
        9,
        "watch",
        subcommand("resume", json!([{ "name": "id", "type": 4, "value": 1 }])),
    )
    .await;
    assert!(
        content(&resume).contains("active again"),
        "{}",
        content(&resume)
    );
    assert!(store.watch(1).await.unwrap().unwrap().enabled);

    let remove = run_command(
        &fake,
        10,
        "watch",
        subcommand("remove", json!([{ "name": "id", "type": 4, "value": 1 }])),
    )
    .await;
    assert!(
        content(&remove).contains("is removed"),
        "{}",
        content(&remove)
    );
    assert!(store.watch(1).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn other_servers_watches_are_refused_by_name() {
    let (fake, store) = online_bot().await;
    store
        .set_guild_setting(
            42,
            jdm_auction_radar::store::GuildSetting::AlertChannel(Some(CHANNEL_ID)),
        )
        .await
        .unwrap();
    let elsewhere = jdm_auction_radar::store::NewWatch {
        guild_id: 42,
        make_id: "toyota".into(),
        model_id: "supra".into(),
        make_name: "Toyota".into(),
        model_name: "Supra".into(),
        role_id: None,
        message: None,
        filters: Default::default(),
        created_by: OWNER_ID,
    };
    let watch = store.create_watch(&elsewhere).await.unwrap();

    let text = refused(
        &fake,
        1,
        command(
            1,
            "watch",
            subcommand(
                "remove",
                json!([{ "name": "id", "type": 4, "value": watch.id }]),
            ),
        ),
    )
    .await;
    assert!(text.contains("does not exist in this server"), "{text}");
    assert!(store.watch(watch.id).await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn members_without_permission_are_told_so() {
    let (fake, store) = online_bot().await;
    let mut outsider = command(1, "config", subcommand("channel", json!([])));
    outsider["member"]["permissions"] = json!("0");
    let text = refused(&fake, 1, outsider).await;
    assert_eq!(text, "You do not have permission to use this command.");
    assert_eq!(
        store
            .guild_settings(GUILD_ID)
            .await
            .unwrap()
            .alert_channel_id,
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn help_and_status_answer() {
    let (fake, _store) = online_bot().await;
    let help = run_command(&fake, 1, "help", json!([])).await;
    assert!(
        content(&help).contains("/watch add") && content(&help).contains("CARSENSOR"),
        "{}",
        content(&help)
    );

    let status = run_command(&fake, 2, "status", json!([])).await;
    let shown = content(&status);
    assert!(
        shown.contains("not checked yet") || shown.contains("ok,"),
        "{shown}"
    );

    // The check takes a moment, so the bot says so first ...
    let scan = run_command(&fake, 3, "scan", json!([])).await;
    assert_eq!(scan["type"], 5, "a deferred answer");
    // ... and reports with a follow-up message.
    let followup = fake
        .request(|request| {
            request.method.as_str() == "POST"
                && request
                    .url
                    .path()
                    .contains(&format!("/webhooks/{APP_ID}/token-3"))
        })
        .await;
    let report_body = body(&followup);
    let report = report_body["content"].as_str().unwrap_or_default();
    assert!(report.contains("Check finished"), "{report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_list_shows_every_watch_grouped_by_make() {
    let (fake, store) = online_bot().await;
    store
        .set_guild_setting(
            GUILD_ID,
            jdm_auction_radar::store::GuildSetting::AlertChannel(Some(CHANNEL_ID)),
        )
        .await
        .unwrap();
    for make in ["toyota", "nissan", "mazda"] {
        store
            .create_watch(&jdm_auction_radar::store::NewWatch {
                guild_id: GUILD_ID,
                make_id: make.into(),
                model_id: "any".into(),
                make_name: make.into(),
                model_name: "model".into(),
                role_id: None,
                message: None,
                filters: Default::default(),
                created_by: OWNER_ID,
            })
            .await
            .unwrap();
    }
    let all = run_command(&fake, 1, "watch", subcommand("list", json!([]))).await;
    let fields = all["data"]["embeds"][0]["fields"]
        .as_array()
        .expect("fields");
    let names: Vec<&str> = fields
        .iter()
        .map(|field| field["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        ["mazda · 1", "nissan · 1", "toyota · 1"],
        "every watch, makes in alphabetical order"
    );
    assert!(button_ids(&all).is_empty(), "one screen needs no buttons");

    let only = run_command(
        &fake,
        2,
        "watch",
        subcommand(
            "list",
            json!([{ "name": "make", "type": 3, "value": "NISSAN" }]),
        ),
    )
    .await;
    let fields = only["data"]["embeds"][0]["fields"]
        .as_array()
        .expect("fields");
    assert_eq!(fields.len(), 1, "{}", only);
    assert_eq!(fields[0]["value"], "#2 model");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_watches_change_at_once() {
    let (fake, store) = online_bot().await;
    for (make, make_name, model, model_name) in [
        ("toyota", "Toyota", "supra", "Supra"),
        ("toyota", "Toyota", "celica", "Celica"),
        ("nissan", "Nissan", "skyline_gt_r", "Skyline GT-R"),
    ] {
        store
            .create_watch(&jdm_auction_radar::store::NewWatch {
                guild_id: GUILD_ID,
                make_id: make.into(),
                make_name: make_name.into(),
                model_id: model.into(),
                model_name: model_name.into(),
                role_id: None,
                message: None,
                filters: Default::default(),
                created_by: OWNER_ID,
            })
            .await
            .unwrap();
    }
    let make = |name: &str| json!([{ "name": "make", "type": 3, "value": name }]);

    // Pausing and resuming take a make, or every watch.
    let paused = run_command(&fake, 1, "watch", subcommand("pause-all", make("Nissan"))).await;
    assert_eq!(content(&paused), "Paused 1 Nissan watch.");
    assert!(!store.watch(3).await.unwrap().unwrap().enabled);
    assert!(store.watch(1).await.unwrap().unwrap().enabled);

    let resumed = run_command(&fake, 2, "watch", subcommand("resume-all", json!([]))).await;
    assert_eq!(
        content(&resumed),
        "Resumed 3 watches (2 were already active)."
    );
    assert!(store.watch(3).await.unwrap().unwrap().enabled);

    // Limits are set on the watches of a make; other makes are left alone.
    let limited = run_command(
        &fake,
        3,
        "watch",
        subcommand(
            "limit-all",
            json!([
                { "name": "make", "type": 3, "value": "Toyota" },
                { "name": "min_year", "type": 4, "value": 1990 },
                { "name": "max_year", "type": 4, "value": 2000 }
            ]),
        ),
    )
    .await;
    assert_eq!(
        content(&limited),
        "Set the limits (built 1990–2000) on 2 Toyota watches. Limits left out are unchanged."
    );
    assert_eq!(
        store.watch(1).await.unwrap().unwrap().filters.min_year,
        Some(1990)
    );
    assert_eq!(
        store.watch(2).await.unwrap().unwrap().filters.max_year,
        Some(2000)
    );
    assert_eq!(
        store.watch(3).await.unwrap().unwrap().filters.min_year,
        None
    );

    let nothing = run_command(&fake, 4, "watch", subcommand("limit-all", make("Nissan"))).await;
    assert_eq!(
        content(&nothing),
        "Give at least one limit, or choose remove_limits to take every limit off."
    );
    let unknown = run_command(&fake, 5, "watch", subcommand("limit-all", make("Mazda"))).await;
    assert_eq!(content(&unknown), "There are no Mazda watches to limit.");

    // Deleting waits for a confirmation, which can be cancelled.
    let asked = run_command(&fake, 6, "watch", subcommand("remove-all", make("Toyota"))).await;
    assert_eq!(
        content(&asked),
        "Delete 2 Toyota watches? This cannot be undone."
    );
    assert_eq!(
        button_ids(&asked),
        ["remove-all:toyota", "remove-all-cancel"]
    );
    fake.event("INTERACTION_CREATE", press(7, "remove-all-cancel"))
        .await;
    let cancelled = interaction_response(&fake, 7).await;
    assert_eq!(content(&cancelled), "Nothing was deleted.");
    assert_eq!(store.watches_for_guild(GUILD_ID).await.unwrap().len(), 3);

    let asked_all = run_command(&fake, 8, "watch", subcommand("remove-all", json!([]))).await;
    assert_eq!(
        content(&asked_all),
        "Delete 3 watches? This cannot be undone."
    );
    fake.event("INTERACTION_CREATE", press(9, "remove-all:*"))
        .await;
    let deleted = interaction_response(&fake, 9).await;
    assert_eq!(content(&deleted), "Deleted 3 watches.");
    assert!(store.watches_for_guild(GUILD_ID).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bot_stops_when_asked_even_while_discord_cannot_be_reached() {
    // The API answers, but nothing listens at the gateway it names.
    let api = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path_regex(r"/gateway$"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_json(json!({ "url": "ws://127.0.0.1:1" })),
        )
        .mount(&api)
        .await;
    let store = Store::open_in_memory().await.expect("database");
    let http = discord::http_client("test-token", Some(&api.uri()));
    let stop = tokio::time::sleep(std::time::Duration::from_millis(500));
    let bot = discord::run_until(http, store, Catalog::built_in(), config(), stop);
    let started = std::time::Instant::now();
    let _ = tokio::time::timeout(WAIT, bot)
        .await
        .expect("the bot stops when asked");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bot_stops_with_the_reason_when_discord_rejects_its_commands() {
    // Discord refuses a command set that contains one invalid name. The bot
    // must then stop and say why, not stay online with no working commands.
    let fake = FakeDiscord::start_with(CommandRegistration::Rejected).await;
    let dir = tempfile::tempdir().expect("a folder for the database");
    let store = Store::open(&dir.path().join("radar.db"))
        .await
        .expect("database");
    let http = discord::http_client("test-token", Some(&fake.rest.uri()));
    let bot = discord::run(http, store, Catalog::built_in(), config());

    let outcome = tokio::time::timeout(WAIT, bot)
        .await
        .expect("the bot stops by itself");
    let reason = outcome
        .expect_err("a refused start is an error")
        .to_string();
    assert!(
        reason.contains("caused by"),
        "the cause is part of the reason: {reason}"
    );
    assert!(reason.contains("Invalid Form Body"), "{reason}");
}
