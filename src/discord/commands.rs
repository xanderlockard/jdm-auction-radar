//! The slash commands.
//!
//! Commands do three things: read what the member asked for, call the bot's
//! own code (the store, the catalogue, the scanner), and phrase the result.
//! Everything that needs testing lives outside this file.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use poise::serenity_prelude as serenity;

use super::wizard::{self, ANY_MODEL, PREFIX, Step, View};
use super::{App, Context, Refusal};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The most text one section of the watch overview holds, under Discord's
/// limit for one embed field.
const SECTION_BUDGET: usize = 1_000;
/// The most text one embed of the overview holds in total, under Discord's
/// limit of 6,000 characters with room for the title.
const EMBED_BUDGET: usize = 5_000;
/// The most embeds Discord shows in one message.
const EMBEDS_PER_MESSAGE: usize = 10;

pub fn commands() -> Vec<poise::Command<std::sync::Arc<App>, BoxError>> {
    vec![
        help(),
        poise::Command {
            subcommands: vec![
                config_show(),
                config_channel(),
                config_role(),
                config_message(),
                config_clear(),
                config_sync(),
            ],
            ..config()
        },
        poise::Command {
            subcommands: vec![
                watch_add(),
                watch_list(),
                watch_show(),
                watch_remove(),
                watch_remove_all(),
                watch_pause(),
                watch_pause_all(),
                watch_resume(),
                watch_resume_all(),
                watch_limit(),
                watch_limit_all(),
            ],
            ..watch()
        },
        test_alert(),
        status(),
        scan_now(),
    ]
}

// ---------------------------------------------------------------------------
// Help

/// What the bot can do.
#[poise::command(slash_command, ephemeral)]
pub async fn help(ctx: Context<'_>) -> Result<(), BoxError> {
    let sources = ctx.data().sources();
    let mut text = String::from(
        "**jdm-auction-radar** watches Japanese car sites and alerts this server when a car you want is newly listed.\n\n\
         1. An admin runs `/config channel`, `/config role` and `/config message` once.\n\
         2. Anyone runs `/watch add` and picks a make and a model from the dropdowns.\n\
         3. The first check only notes what is listed; alerts start for cars listed after that.\n\n\
         `/watch list` shows every watch. `/watch limit`, `/watch pause` and `/watch remove` change one watch; \
         the same names ending in `-all` change every watch of a make, or every watch, at once. \
         `/test-alert` sends a sample alert. `/status` shows how the last checks went.",
    );
    if sources.is_empty() {
        text.push_str("\n\n**No site is enabled yet.** Edit `config.toml` and restart the bot.");
    } else {
        let _ = write!(text, "\n\nSites checked: {}.", list(&sources));
    }
    ctx.say(text).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Server settings

/// Server-wide settings (admins only).
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MANAGE_GUILD",
    required_permissions = "MANAGE_GUILD"
)]
pub async fn config(ctx: Context<'_>) -> Result<(), BoxError> {
    ctx.say(
        "Settings: `channel`, `role`, `message`, `clear`, `sync`. Use `/config show` to see them.",
    )
    .await?;
    Ok(())
}

/// Shows this server's settings.
#[poise::command(slash_command, ephemeral, rename = "show")]
pub async fn config_show(ctx: Context<'_>) -> Result<(), BoxError> {
    let settings = ctx.data().store.guild_settings(guild(ctx)?).await?;
    let mention = |id: Option<u64>| id.map_or("not set".to_string(), |id| format!("<#{}>", id));
    let role = settings
        .default_role_id
        .map_or("not set".to_string(), |id| format!("<@&{}>", id));
    let text = format!(
        "**Alert channel:** {}\n**Role to ping:** {}\n**Message:** {}",
        mention(settings.alert_channel_id),
        role,
        settings
            .default_message
            .as_deref()
            .unwrap_or(crate::alert::DEFAULT_MESSAGE)
    );
    ctx.say(text).await?;
    Ok(())
}

/// Sets or shows the channel alerts are posted to.
#[poise::command(slash_command, ephemeral, rename = "channel")]
pub async fn config_channel(
    ctx: Context<'_>,
    #[description = "The channel to post alerts to; leave out to see the current one"]
    channel: Option<serenity::PartialChannel>,
) -> Result<(), BoxError> {
    let store = &ctx.data().store;
    let guild = guild(ctx)?;
    match channel {
        Some(channel) => {
            store
                .set_guild_setting(
                    guild,
                    crate::store::GuildSetting::AlertChannel(Some(channel.id.get())),
                )
                .await?;
            ctx.say(format!("Alerts will be posted in <#{}>.", channel.id.get()))
                .await?;
        }
        None => {
            let current = store.guild_settings(guild).await?.alert_channel_id;
            ctx.say(match current {
                Some(id) => format!(
                    "Alerts are posted in <#{}>. Add a channel to change it.",
                    id
                ),
                None => "No alert channel yet. Add a channel to set one.".to_string(),
            })
            .await?;
        }
    }
    Ok(())
}

/// Sets or shows the role every alert pings.
#[poise::command(slash_command, ephemeral, rename = "role")]
pub async fn config_role(
    ctx: Context<'_>,
    #[description = "The role to ping; leave out to see the current one"] role: Option<
        serenity::Role,
    >,
) -> Result<(), BoxError> {
    let store = &ctx.data().store;
    let guild = guild(ctx)?;
    match role {
        Some(role) => {
            store
                .set_guild_setting(
                    guild,
                    crate::store::GuildSetting::DefaultRole(Some(role.id.get())),
                )
                .await?;
            let tip = if role.mentionable {
                ""
            } else {
                " The bot needs the \"Mention Everyone\" permission to ping a role that is not mentionable by everyone."
            };
            ctx.say(format!("Alerts will ping <@&{}>.{}", role.id.get(), tip))
                .await?;
        }
        None => {
            let current = store.guild_settings(guild).await?.default_role_id;
            ctx.say(match current {
                Some(id) => format!("Alerts ping <@&{}>. Add a role to change it.", id),
                None => "No role yet. Add a role to set one.".to_string(),
            })
            .await?;
        }
    }
    Ok(())
}

/// Sets or shows the message sent with every alert.
#[poise::command(slash_command, ephemeral, rename = "message")]
pub async fn config_message(
    ctx: Context<'_>,
    #[description = "The message; leave out to see the current one"] message: Option<String>,
) -> Result<(), BoxError> {
    let store = &ctx.data().store;
    let guild = guild(ctx)?;
    match message {
        Some(text) => {
            if let Some(problem) = crate::alert::template_problem(&text) {
                return Err(Refusal(problem).into());
            }
            store
                .set_guild_setting(
                    guild,
                    crate::store::GuildSetting::DefaultMessage(Some(&text)),
                )
                .await?;
            let text = format!(
                "The message is set. Example: {}",
                crate::alert::render(&text, &crate::alert::sample_listing(), "Toyota", "Supra")
            );
            ctx.say(text).await?;
        }
        None => {
            let current = store.guild_settings(guild).await?.default_message;
            let current = current.unwrap_or_else(|| crate::alert::DEFAULT_MESSAGE.to_string());
            let text = format!(
                "The message is: {}\nIt reads: {}\nPlaceholders: make, model, year, mileage, price, grade, location, listed, ends, title, source, url, ref",
                current,
                crate::alert::render(&current, &crate::alert::sample_listing(), "Toyota", "Supra")
            );
            ctx.say(text).await?;
        }
    }
    Ok(())
}

/// One of the settings that can be cleared.
#[derive(Debug, poise::ChoiceParameter)]
pub enum Setting {
    Channel,
    Role,
    Message,
}

/// Removes a setting, so the bot stops using it.
#[poise::command(slash_command, ephemeral, rename = "clear")]
pub async fn config_clear(
    ctx: Context<'_>,
    #[description = "Which setting to remove"] setting: Setting,
) -> Result<(), BoxError> {
    let guild = guild(ctx)?;
    let (which, change) = match setting {
        Setting::Channel => (
            "alert channel",
            crate::store::GuildSetting::AlertChannel(None),
        ),
        Setting::Role => ("role", crate::store::GuildSetting::DefaultRole(None)),
        Setting::Message => ("message", crate::store::GuildSetting::DefaultMessage(None)),
    };
    ctx.data().store.set_guild_setting(guild, change).await?;
    ctx.say(format!("The {which} is removed.")).await?;
    Ok(())
}

/// Registers the bot's commands in this server right now.
#[poise::command(slash_command, ephemeral, rename = "sync")]
pub async fn config_sync(ctx: Context<'_>) -> Result<(), BoxError> {
    let guild_id = serenity::GuildId::new(guild(ctx)?);
    let commands =
        poise::builtins::create_application_commands(&ctx.framework().options().commands);
    let count = commands.len();
    guild_id.set_commands(ctx, commands).await?;
    ctx.say(format!("Registered {count} commands in this server."))
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Watches

/// Manage the cars this server is warned about.
#[poise::command(slash_command, guild_only)]
pub async fn watch(ctx: Context<'_>) -> Result<(), BoxError> {
    ctx.say(
        "Watches: `add`, `list`, `show`, `remove`, `remove-all`, `pause`, `pause-all`, `resume`, `resume-all`, `limit`, `limit-all`.",
    )
    .await?;
    Ok(())
}

/// Starts a new watch: pick a make and a model from the dropdowns.
#[poise::command(slash_command, ephemeral, rename = "add")]
pub async fn watch_add(ctx: Context<'_>) -> Result<(), BoxError> {
    let data = ctx.data();
    let view = wizard::show(&Step::Make { page: 0 }, &data.catalog, &data.sources())
        .map_err(|problem| Refusal(problem.to_string()))?;
    ctx.send(
        poise::CreateReply::default()
            .content(view.content)
            .components(view.rows),
    )
    .await?;
    Ok(())
}

/// The watches of a server as one overview, grouped by make, before Discord's
/// formatting is applied.
#[derive(Debug, PartialEq, Eq)]
pub struct Overview {
    /// `67 watches, 5 paused`, or `3 watches, all active`.
    pub headline: String,
    /// One block per make, makes in alphabetical order.
    pub makes: Vec<MakeBlock>,
}

/// The watches of one make in the overview.
#[derive(Debug, PartialEq, Eq)]
pub struct MakeBlock {
    /// `Nissan · 14 active, 1 paused`.
    pub title: String,
    /// One line per watch, such as `#6 Skyline GT-R (built 1990–2000)`.
    pub lines: Vec<String>,
}

/// Lists this server's watches grouped by make, on one screen.
#[poise::command(slash_command, ephemeral, rename = "list")]
pub async fn watch_list(
    ctx: Context<'_>,
    #[description = "Only watches of this make; leave out for every watch"]
    #[autocomplete = "make_choices"]
    make: Option<String>,
) -> Result<(), BoxError> {
    let data = ctx.data();
    let watches = data.store.watches_for_guild(guild(ctx)?).await?;
    let watches: Vec<crate::store::Watch> = match make.as_deref() {
        Some(text) => {
            let found = data
                .catalog
                .find(text)
                .ok_or_else(|| Refusal(format!("`{text}` is not a make the bot knows.")))?;
            watches
                .into_iter()
                .filter(|watch| watch.make_id == found.id)
                .collect()
        }
        None => watches,
    };
    if watches.is_empty() {
        ctx.say(match make {
            Some(name) => format!("There are no {name} watches. Start one with `/watch add`."),
            None => "No watches yet. Start one with `/watch add`.".to_string(),
        })
        .await?;
        return Ok(());
    }
    let embeds = overview_embeds(&overview(&watches));
    let reply = embeds
        .into_iter()
        .fold(poise::CreateReply::default(), |reply, embed| {
            reply.embed(embed)
        });
    ctx.send(reply).await?;
    Ok(())
}

/// Groups watches by make for the overview.
#[must_use]
pub fn overview(watches: &[crate::store::Watch]) -> Overview {
    let paused = watches.iter().filter(|watch| !watch.enabled).count();
    let mut headline = format!(
        "{} {}",
        watches.len(),
        if watches.len() == 1 {
            "watch"
        } else {
            "watches"
        }
    );
    if paused == 0 {
        headline.push_str(", all active");
    } else {
        let _ = write!(headline, ", {paused} paused");
    }
    let mut by_make: BTreeMap<&str, Vec<&crate::store::Watch>> = BTreeMap::new();
    for watch in watches {
        by_make.entry(&watch.make_name).or_default().push(watch);
    }
    let makes = by_make
        .into_iter()
        .map(|(name, watches)| {
            let paused = watches.iter().filter(|watch| !watch.enabled).count();
            let title = if paused == 0 {
                format!("{name} · {}", watches.len())
            } else {
                format!(
                    "{name} · {} active, {paused} paused",
                    watches.len() - paused
                )
            };
            MakeBlock {
                title,
                lines: watches
                    .iter()
                    .map(|watch| format!("#{} {}{}", watch.id, watch.model_label(), notes(watch)))
                    .collect(),
            }
        })
        .collect();
    Overview { headline, makes }
}

/// The overview as embeds that fit in one message.
#[must_use]
fn overview_embeds(overview: &Overview) -> Vec<serenity::CreateEmbed> {
    // Discord caps one embed field at 1,024 characters, so a make with many
    // watches is split into parts.
    let mut sections: Vec<(String, String)> = Vec::new();
    for make in &overview.makes {
        let mut lines = String::new();
        let mut part = 0;
        for line in &make.lines {
            if !lines.is_empty() && lines.len() + line.len() + 1 > SECTION_BUDGET {
                sections.push((section_title(make, part), std::mem::take(&mut lines)));
                part += 1;
            }
            if !lines.is_empty() {
                lines.push('\n');
            }
            lines.push_str(line);
        }
        sections.push((section_title(make, part), lines));
    }

    // Discord caps one embed at 25 fields and 6,000 characters, and one
    // message at 10 embeds. Whatever does not fit is counted at the end.
    let total = sections.len();
    let mut embeds: Vec<Vec<(String, String)>> = Vec::new();
    let mut group: Vec<(String, String)> = Vec::new();
    let mut characters = 0;
    for section in sections {
        let size = section.0.len() + section.1.len();
        if !group.is_empty() && (group.len() == 25 || characters + size > EMBED_BUDGET) {
            embeds.push(std::mem::take(&mut group));
            characters = 0;
        }
        characters += size;
        group.push(section);
    }
    if !group.is_empty() {
        embeds.push(group);
    }
    if embeds.len() > EMBEDS_PER_MESSAGE {
        embeds.truncate(EMBEDS_PER_MESSAGE);
        let mut shown: usize = embeds.iter().map(Vec::len).sum();
        let last = embeds.last_mut().expect("at least one embed");
        if last.len() == 25 {
            last.pop();
            shown -= 1;
        }
        last.push((
            "Not shown".to_string(),
            format!(
                "{} more sections. Use `/watch list` with a make to narrow it down.",
                total - shown
            ),
        ));
    }

    let hint = "Use `/watch show` with a watch's number for details. `/watch limit-all`, `/watch pause-all` and `/watch remove-all` change every watch of a make at once.";
    let mut out = Vec::with_capacity(embeds.len());
    for (index, group) in embeds.into_iter().enumerate() {
        let mut embed = serenity::CreateEmbed::new();
        embed = if index == 0 {
            embed
                .title("Watches")
                .description(format!("{}.\n{hint}", overview.headline))
        } else {
            embed.title("Watches (continued)")
        };
        for (name, value) in group {
            embed = embed.field(name, value, false);
        }
        out.push(embed);
    }
    out
}

/// The name of one part of a make in the overview; the first part carries the
/// make's own title.
fn section_title(make: &MakeBlock, part: usize) -> String {
    if part == 0 {
        make.title.clone()
    } else {
        format!("{} ({part})", make.title)
    }
}

/// What sets a watch apart, in parentheses, or nothing: `(paused)`,
/// `(built 1990–2000)`, `(paused, up to ¥3,000,000)`.
fn notes(watch: &crate::store::Watch) -> String {
    let mut parts = Vec::new();
    if !watch.enabled {
        parts.push("paused".to_string());
    }
    parts.extend(limit_parts(&watch.filters));
    parenthesised(&parts)
}

/// A watch's limits in parentheses, or nothing.
fn limits(filters: &crate::store::Filters) -> String {
    parenthesised(&limit_parts(filters))
}

fn parenthesised(parts: &[String]) -> String {
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

/// A watch's limits in words: `built 1990–2000`, `up to ¥3,000,000`.
fn limit_parts(filters: &crate::store::Filters) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let years = (filters.min_year, filters.max_year);
    match years {
        (Some(min), Some(max)) if min == max => parts.push(format!("built {min}")),
        (Some(min), Some(max)) => parts.push(format!("built {min}–{max}")),
        (Some(min), None) => parts.push(format!("built {min} or later")),
        (None, Some(max)) => parts.push(format!("built {max} or earlier")),
        (None, None) => {}
    }
    if let Some(price) = filters.max_price_jpy {
        parts.push(format!("up to ¥{}", crate::domain::group_thousands(price)));
    }
    if let Some(km) = filters.max_mileage_km {
        parts.push(format!(
            "up to {} km",
            crate::domain::group_thousands(u64::from(km))
        ));
    }
    parts
}

/// Suggests this server's watches while typing an ID.
async fn watch_choices(ctx: Context<'_>, partial: &str) -> serenity::CreateAutocompleteResponse {
    let watches = match ctx.guild_id() {
        Some(guild) => ctx
            .data()
            .store
            .watches_for_guild(guild.get())
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let needle = partial.trim().to_lowercase();
    let choices = watches
        .iter()
        .filter(|watch| {
            needle.is_empty()
                || watch.label().to_lowercase().contains(&needle)
                || watch.id.to_string().starts_with(&needle)
        })
        .take(25)
        .map(|watch| {
            serenity::AutocompleteChoice::new(
                format!(
                    "#{} {}{}",
                    watch.id,
                    watch.label(),
                    if watch.enabled { "" } else { " (paused)" }
                ),
                watch.id,
            )
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn own_watch(ctx: Context<'_>, id: i64) -> Result<crate::store::Watch, BoxError> {
    let guild = guild(ctx)?;
    let watch = ctx
        .data()
        .store
        .watch(id)
        .await?
        .filter(|watch| watch.guild_id == guild)
        .ok_or_else(|| Refusal(format!("Watch #{id} does not exist in this server.")))?;
    Ok(watch)
}

/// Removes a watch.
#[poise::command(slash_command, ephemeral, rename = "remove")]
pub async fn watch_remove(
    ctx: Context<'_>,
    #[description = "The watch to remove"]
    #[autocomplete = "watch_choices"]
    id: i64,
) -> Result<(), BoxError> {
    let watch = own_watch(ctx, id).await?;
    ctx.data()
        .store
        .delete_watch(watch.id, watch.guild_id)
        .await?;
    ctx.say(format!(
        "Watch #{} ({}) is removed.",
        watch.id,
        watch.label()
    ))
    .await?;
    Ok(())
}

/// Pauses a watch so it stops alerting, without deleting it.
#[poise::command(slash_command, ephemeral, rename = "pause")]
pub async fn watch_pause(
    ctx: Context<'_>,
    #[description = "The watch to pause"]
    #[autocomplete = "watch_choices"]
    id: i64,
) -> Result<(), BoxError> {
    let watch = own_watch(ctx, id).await?;
    ctx.data()
        .store
        .set_watch_enabled(watch.id, watch.guild_id, false)
        .await?;
    ctx.say(format!(
        "Watch #{} ({}) is paused.",
        watch.id,
        watch.label()
    ))
    .await?;
    Ok(())
}

/// Resumes a paused watch.
#[poise::command(slash_command, ephemeral, rename = "resume")]
pub async fn watch_resume(
    ctx: Context<'_>,
    #[description = "The watch to resume"]
    #[autocomplete = "watch_choices"]
    id: i64,
) -> Result<(), BoxError> {
    let watch = own_watch(ctx, id).await?;
    ctx.data()
        .store
        .set_watch_enabled(watch.id, watch.guild_id, true)
        .await?;
    ctx.say(format!(
        "Watch #{} ({}) is active again.",
        watch.id,
        watch.label()
    ))
    .await?;
    Ok(())
}

/// Sets the limits of a watch. Limits left out are removed.
#[poise::command(slash_command, ephemeral, rename = "limit")]
pub async fn watch_limit(
    ctx: Context<'_>,
    #[description = "The watch to limit"]
    #[autocomplete = "watch_choices"]
    id: i64,
    #[description = "Highest price in yen, e.g. 3000000"] max_price: Option<u64>,
    #[description = "Earliest model year"] min_year: Option<i16>,
    #[description = "Latest model year"] max_year: Option<i16>,
    #[description = "Highest mileage in kilometres"] max_mileage: Option<u32>,
) -> Result<(), BoxError> {
    let watch = own_watch(ctx, id).await?;
    if matches!((min_year, max_year), (Some(min), Some(max)) if min > max) {
        return Err(Refusal("The earliest year must not be after the latest year.".into()).into());
    }
    let filters = crate::store::Filters {
        min_year,
        max_year,
        max_price_jpy: max_price,
        max_mileage_km: max_mileage,
    };
    ctx.data()
        .store
        .set_watch_filters(watch.id, watch.guild_id, &filters)
        .await?;
    let limits = limits(&filters);
    ctx.say(if limits.is_empty() {
        format!("Watch #{} ({}) has no limits.", watch.id, watch.label())
    } else {
        format!(
            "Watch #{} ({}) now has limits{}.",
            watch.id,
            watch.label(),
            limits
        )
    })
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Many watches at once

/// The watches a bulk command acts on: those of one make, or every watch of
/// the server, with the words that name them.
struct Scope {
    watches: Vec<crate::store::Watch>,
    /// The make's identifier, or `None` for every make.
    make_id: Option<String>,
    /// `watch`, or `Nissan watch`.
    one: String,
    /// `watches`, or `Nissan watches`.
    many: String,
}

impl Scope {
    /// `1 watch`, `2 Nissan watches`.
    fn counted(&self) -> String {
        if self.watches.len() == 1 {
            format!("1 {}", self.one)
        } else {
            format!("{} {}", self.watches.len(), self.many)
        }
    }
}

/// Reads which watches a bulk command acts on.
async fn scope(ctx: Context<'_>, make: Option<&str>) -> Result<Scope, BoxError> {
    let data = ctx.data();
    let watches = data.store.watches_for_guild(guild(ctx)?).await?;
    match make {
        Some(text) => {
            let found = data
                .catalog
                .find(text)
                .ok_or_else(|| Refusal(format!("`{text}` is not a make the bot knows.")))?;
            Ok(Scope {
                watches: watches
                    .into_iter()
                    .filter(|watch| watch.make_id == found.id)
                    .collect(),
                make_id: Some(found.id.clone()),
                one: format!("{} watch", found.name),
                many: format!("{} watches", found.name),
            })
        }
        None => Ok(Scope {
            watches,
            make_id: None,
            one: "watch".to_string(),
            many: "watches".to_string(),
        }),
    }
}

/// Suggests the makes this server has watches for.
async fn make_choices(ctx: Context<'_>, partial: &str) -> serenity::CreateAutocompleteResponse {
    let watches = match ctx.guild_id() {
        Some(guild) => ctx
            .data()
            .store
            .watches_for_guild(guild.get())
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let needle = partial.trim().to_lowercase();
    let mut names: Vec<String> = watches
        .iter()
        .map(|watch| watch.make_name.clone())
        .filter(|name| needle.is_empty() || name.to_lowercase().contains(&needle))
        .collect();
    names.sort();
    names.dedup();
    let choices = names
        .into_iter()
        .take(25)
        .map(|name| serenity::AutocompleteChoice::new(name.clone(), name))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Pauses every watch of one make, or every watch, at once.
#[poise::command(slash_command, ephemeral, rename = "pause-all")]
pub async fn watch_pause_all(
    ctx: Context<'_>,
    #[description = "Only watches of this make; leave out for every watch"]
    #[autocomplete = "make_choices"]
    make: Option<String>,
) -> Result<(), BoxError> {
    set_many(ctx, make.as_deref(), false).await
}

/// Resumes every paused watch of one make, or of every make, at once.
#[poise::command(slash_command, ephemeral, rename = "resume-all")]
pub async fn watch_resume_all(
    ctx: Context<'_>,
    #[description = "Only watches of this make; leave out for every watch"]
    #[autocomplete = "make_choices"]
    make: Option<String>,
) -> Result<(), BoxError> {
    set_many(ctx, make.as_deref(), true).await
}

async fn set_many(ctx: Context<'_>, make: Option<&str>, enabled: bool) -> Result<(), BoxError> {
    let scope = scope(ctx, make).await?;
    let (done, was, were, verb) = if enabled {
        (
            "Resumed",
            "was already active",
            "were already active",
            "resume",
        )
    } else {
        (
            "Paused",
            "was already paused",
            "were already paused",
            "pause",
        )
    };
    if scope.watches.is_empty() {
        return Err(Refusal(format!("There are no {} to {verb}.", scope.many)).into());
    }
    let untouched = scope
        .watches
        .iter()
        .filter(|watch| watch.enabled == enabled)
        .count();
    ctx.data()
        .store
        .set_watches_enabled(scope.watches[0].guild_id, scope.make_id.as_deref(), enabled)
        .await?;
    let mut text = format!("{done} {}", scope.counted());
    if untouched > 0 {
        let _ = write!(
            text,
            " ({untouched} {})",
            if untouched == 1 { was } else { were }
        );
    }
    text.push('.');
    ctx.say(text).await?;
    Ok(())
}

/// Sets limits on many watches at once. A limit left out keeps each watch's own.
#[poise::command(slash_command, ephemeral, rename = "limit-all")]
pub async fn watch_limit_all(
    ctx: Context<'_>,
    #[description = "Only watches of this make; leave out for every watch"]
    #[autocomplete = "make_choices"]
    make: Option<String>,
    #[description = "Take every limit off these watches first"] remove_limits: Option<bool>,
    #[description = "Highest price in yen, e.g. 3000000"] max_price: Option<u64>,
    #[description = "Earliest model year"] min_year: Option<i16>,
    #[description = "Latest model year"] max_year: Option<i16>,
    #[description = "Highest mileage in kilometres"] max_mileage: Option<u32>,
) -> Result<(), BoxError> {
    let scope = scope(ctx, make.as_deref()).await?;
    if scope.watches.is_empty() {
        return Err(Refusal(format!("There are no {} to limit.", scope.many)).into());
    }
    let filters = crate::store::Filters {
        min_year,
        max_year,
        max_price_jpy: max_price,
        max_mileage_km: max_mileage,
    };
    let remove = remove_limits.unwrap_or(false);
    if !remove && filters == crate::store::Filters::default() {
        return Err(Refusal(
            "Give at least one limit, or choose remove_limits to take every limit off.".into(),
        )
        .into());
    }
    if matches!((min_year, max_year), (Some(min), Some(max)) if min > max) {
        return Err(Refusal("The earliest year must not be after the latest year.".into()).into());
    }
    if !remove && let Some(problem) = year_conflict(&scope.watches, &filters) {
        return Err(Refusal(problem).into());
    }
    ctx.data()
        .store
        .limit_watches(
            scope.watches[0].guild_id,
            scope.make_id.as_deref(),
            remove,
            &filters,
        )
        .await?;
    let limits = limits(&filters);
    let text = match (remove, limits.is_empty()) {
        (false, _) => format!(
            "Set the limits{limits} on {}. Limits left out are unchanged.",
            scope.counted()
        ),
        (true, false) => format!(
            "Took every limit off {} and set the limits{limits}.",
            scope.counted()
        ),
        (true, true) => format!("Took every limit off {}.", scope.counted()),
    };
    ctx.say(text).await?;
    Ok(())
}

/// Names the watches that would end up with an earliest year after their latest
/// year, and so never match a car, if the given limits were added to their own.
fn year_conflict(
    watches: &[crate::store::Watch],
    limits: &crate::store::Filters,
) -> Option<String> {
    let conflicts: Vec<String> = watches
        .iter()
        .filter(|watch| {
            let min = limits.min_year.or(watch.filters.min_year);
            let max = limits.max_year.or(watch.filters.max_year);
            matches!((min, max), (Some(min), Some(max)) if min > max)
        })
        .map(|watch| {
            format!(
                "#{} {}{}",
                watch.id,
                watch.label(),
                self::limits(&watch.filters)
            )
        })
        .collect();
    if conflicts.is_empty() {
        return None;
    }
    let more = conflicts.len().saturating_sub(10);
    let mut text = format!(
        "Nothing was changed. With the years they already have, these watches would never match a car: {}",
        list(&conflicts[..conflicts.len() - more])
    );
    if more > 0 {
        let _ = write!(text, " and {more} more");
    }
    text.push_str(
        ". Give both `min_year` and `max_year`, or choose `remove_limits` to replace their limits.",
    );
    Some(text)
}

/// Deletes every watch of one make, or every watch, after asking you to confirm.
#[poise::command(slash_command, ephemeral, rename = "remove-all")]
pub async fn watch_remove_all(
    ctx: Context<'_>,
    #[description = "Only watches of this make; leave out for every watch"]
    #[autocomplete = "make_choices"]
    make: Option<String>,
) -> Result<(), BoxError> {
    let scope = scope(ctx, make.as_deref()).await?;
    if scope.watches.is_empty() {
        return Err(Refusal(format!("There are no {} to remove.", scope.many)).into());
    }
    let count = scope.watches.len();
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "Delete {}? This cannot be undone.",
                scope.counted()
            ))
            .components(removal_buttons(scope.make_id.as_deref(), count)),
    )
    .await?;
    Ok(())
}

/// Custom ID of the buttons that confirm deleting many watches, followed by
/// the make's identifier or by `*` for every make.
const REMOVE_ALL: &str = "remove-all:";
/// Custom ID of the button that cancels deleting many watches.
const REMOVE_CANCEL: &str = "remove-all-cancel";

/// What the pressed button about deleting many watches asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Removal {
    /// Nothing should be deleted.
    Cancel,
    /// Delete every watch of the make with this identifier.
    Make(String),
    /// Delete every watch of the server.
    EveryMake,
}

/// Reads the button about deleting many watches that was pressed, if it was
/// one of them.
pub(super) fn removal(custom_id: &str) -> Option<Removal> {
    if custom_id == REMOVE_CANCEL {
        return Some(Removal::Cancel);
    }
    let scope = custom_id.strip_prefix(REMOVE_ALL)?;
    Some(if scope == "*" {
        Removal::EveryMake
    } else {
        Removal::Make(scope.to_string())
    })
}

/// The buttons that ask whether many watches should be deleted.
fn removal_buttons(make_id: Option<&str>, count: usize) -> Vec<serenity::CreateActionRow> {
    let confirm = serenity::CreateButton::new(format!("{REMOVE_ALL}{}", make_id.unwrap_or("*")))
        .label(format!(
            "Delete {count} watch{}",
            if count == 1 { "" } else { "es" }
        ))
        .style(serenity::model::application::ButtonStyle::Danger);
    let cancel = serenity::CreateButton::new(REMOVE_CANCEL)
        .label("Cancel")
        .style(serenity::model::application::ButtonStyle::Secondary);
    vec![serenity::CreateActionRow::Buttons(vec![confirm, cancel])]
}

/// Shows one watch in detail.
#[poise::command(slash_command, ephemeral, rename = "show")]
pub async fn watch_show(
    ctx: Context<'_>,
    #[description = "The watch to show"]
    #[autocomplete = "watch_choices"]
    id: i64,
) -> Result<(), BoxError> {
    let data = ctx.data();
    let watch = own_watch(ctx, id).await?;
    let settings = data.store.guild_settings(watch.guild_id).await?;
    let sites: Vec<String> =
        crate::discord::wizard::sites_for(&ids_of(data, &watch), &data.sources())
            .iter()
            .map(ToString::to_string)
            .collect();
    let mut text = format!(
        "**Watch #{}: {}**\n{}{}\nMatches so far: {}\nCreated <t:{}:R>",
        watch.id,
        watch.label(),
        if watch.enabled { "Active" } else { "Paused" },
        limits(&watch.filters),
        watch.match_count,
        watch.created_at.timestamp()
    );
    let _ = write!(
        text,
        "\nChecked on: {}",
        if sites.is_empty() {
            "no enabled site".to_string()
        } else {
            list(&sites)
        }
    );
    let _ = write!(
        text,
        "\nAlerts go to {} and ping {}.",
        settings.alert_channel_id.map_or(
            "no channel yet (set one with /config channel)".to_string(),
            |id| format!("<#{id}>")
        ),
        settings
            .default_role_id
            .map_or("no role".to_string(), |id| format!("<@&{id}>"))
    );
    ctx.say(text).await?;
    Ok(())
}

/// The site identifiers of what a watch covers.
fn ids_of(
    data: &std::sync::Arc<App>,
    watch: &crate::store::Watch,
) -> std::collections::BTreeMap<String, String> {
    if watch.model_id == ANY_MODEL {
        data.catalog
            .make(&watch.make_id)
            .map(|make| make.source_ids.clone())
            .unwrap_or_default()
    } else {
        data.catalog
            .model(&watch.make_id, &watch.model_id)
            .map(|(_, model)| model.source_ids.clone())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Test alert, status, manual check

/// Posts a sample alert so you can check the channel, role and message.
#[poise::command(slash_command, guild_only, rename = "test-alert")]
pub async fn test_alert(ctx: Context<'_>) -> Result<(), BoxError> {
    let data = ctx.data();
    let guild = guild(ctx)?;
    let settings = data.store.guild_settings(guild).await?;
    let watch = crate::store::Watch {
        id: 0,
        guild_id: guild,
        make_id: "toyota".into(),
        model_id: "supra".into(),
        make_name: "Toyota".into(),
        model_name: "Supra".into(),
        role_id: None,
        message: None,
        filters: Default::default(),
        enabled: true,
        created_by: ctx.author().id.get(),
        created_at: chrono::Utc::now(),
        last_match_at: None,
        match_count: 0,
    };
    let Some(alert) = crate::alert::build(&watch, &settings, &crate::alert::sample_listing())
    else {
        return Err(Refusal(
            "This server has no alert channel yet. Set one with `/config channel`.".into(),
        )
        .into());
    };
    match data.notifier.post(&alert).await {
        Ok(()) => {
            ctx.say(format!("Sent a sample alert to <#{}>.", alert.channel_id))
                .await?;
        }
        Err(crate::scanner::SendError::ChannelUnavailable) => {
            return Err(Refusal(format!(
                "Discord did not let the bot post in <#{}>. Check that the channel exists and that the bot may send messages and embed links there.",
                alert.channel_id
            ))
            .into());
        }
        Err(crate::scanner::SendError::Other(message)) => {
            return Err(Refusal(format!("The alert could not be sent: {message}")).into());
        }
    }
    Ok(())
}

/// Shows how the last checks of each site went.
#[poise::command(slash_command, ephemeral)]
pub async fn status(ctx: Context<'_>) -> Result<(), BoxError> {
    let data = ctx.data();
    let sources = data.sources();
    let mut text = String::from("**Sites**\n");
    if sources.is_empty() {
        text.push_str("No site is enabled. Edit `config.toml` and restart the bot.\n");
    }
    let health = data.store.source_health().await?;
    let watches = data.store.enabled_watches().await?;
    for source in &sources {
        let entry = health.iter().find(|entry| entry.source == *source);
        let line = match entry {
            None => "not checked yet".to_string(),
            Some(entry) if entry.consecutive_failures > 0 => format!(
                "**failing** ({} in a row): {}",
                entry.consecutive_failures,
                entry.last_error.as_deref().unwrap_or("unknown error")
            ),
            Some(entry) => format!(
                "ok, last check {} — {} listings seen",
                entry
                    .last_success_at
                    .map(|at| format!("<t:{}:R>", at.timestamp()))
                    .unwrap_or_else(|| "never".to_string()),
                entry.last_listing_count.unwrap_or(0)
            ),
        };
        let _ = writeln!(text, "**{}**: {}", source, line);
    }
    let next = data.scanner.time_until_next_visit();
    let _ = write!(
        text,
        "\n**Watches:** {} active. Next check {}.",
        watches.len(),
        if next.is_zero() {
            "due now".to_string()
        } else {
            format!("in about {}", crate::config::format_duration(next))
        }
    );
    ctx.say(text).await?;
    Ok(())
}

/// Checks every site now (admins only).
#[poise::command(
    slash_command,
    guild_only,
    rename = "scan",
    default_member_permissions = "MANAGE_GUILD",
    required_permissions = "MANAGE_GUILD"
)]
pub async fn scan_now(ctx: Context<'_>) -> Result<(), BoxError> {
    let data = ctx.data();
    if data.sources().is_empty() {
        return Err(
            Refusal("No site is enabled. Edit `config.toml` and restart the bot.".into()).into(),
        );
    }
    ctx.defer_or_broadcast().await?;
    let report = data.scanner.scan().await;
    let mut text = String::from("**Check finished**\n");
    for (source, result) in report {
        let _ = writeln!(
            text,
            "**{}**: {}",
            source,
            match &result.error {
                Some(error) => format!("failed: {error}"),
                None => format!(
                    "{} searches, {} listings, {} new, {} alert{}",
                    result.searches,
                    result.listings_seen,
                    result.new_listings,
                    result.alerts,
                    if result.alerts == 1 { "" } else { "s" }
                ),
            }
        );
    }
    ctx.say(text).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared helpers

fn guild(ctx: Context<'_>) -> Result<u64, BoxError> {
    ctx.guild_id()
        .map(|id| id.get())
        .ok_or_else(|| Refusal("This command can only be used inside a server.".into()).into())
}

fn list<T: std::fmt::Display>(items: &[T]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Renders a step of the watch flow.
pub(super) fn wizard_view(step: &Step, app: &App) -> Result<View, String> {
    wizard::show(step, &app.catalog, &app.sources()).map_err(|problem| problem.to_string())
}

/// The flow's buttons start with the wizard's prefix.
pub(super) fn is_wizard(custom_id: &str) -> bool {
    custom_id.starts_with(PREFIX)
}

/// Reads the first value chosen in a dropdown.
pub(super) fn chosen(interaction: &serenity::ComponentInteraction) -> Option<String> {
    match &interaction.data.kind {
        serenity::model::application::ComponentInteractionDataKind::StringSelect { values } => {
            values.first().cloned()
        }
        _ => None,
    }
}

/// A dropdown reply that keeps only the wizard's components.
pub(super) fn reply(view: &View) -> serenity::CreateInteractionResponse {
    serenity::CreateInteractionResponse::UpdateMessage(
        serenity::CreateInteractionResponseMessage::new()
            .content(&view.content)
            .components(view.rows.clone()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Discord's rule for command and option names: 1 to 32 characters of
    /// lower-case letters, digits, `-` or `_`, in any script. Spaces are not
    /// allowed, and Discord refuses the whole set of commands over one bad name.
    fn name_problem(name: &str) -> Option<String> {
        let count = name.chars().count();
        if !(1..=32).contains(&count) {
            return Some(format!("`{name}` has {count} characters"));
        }
        let bad = name
            .chars()
            .find(|c| !(c.is_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_'));
        bad.map(|c| format!("`{name}` contains `{c}`"))
    }

    fn check_options(prefix: &str, options: &Value, problems: &mut Vec<String>) {
        for option in options.as_array().unwrap_or(&Vec::new()) {
            let name = option["name"].as_str().unwrap_or_default();
            if let Some(problem) = name_problem(name) {
                problems.push(format!("{prefix}: {problem}"));
            }
            let description = option["description"].as_str().unwrap_or_default();
            if description.is_empty() || description.chars().count() > 100 {
                problems.push(format!(
                    "{prefix}: option `{name}` needs a description of at most 100 characters"
                ));
            }
            check_options(&format!("{prefix} {name}"), &option["options"], problems);
        }
    }

    #[test]
    fn every_command_and_option_name_follows_discords_rule() {
        let sent_to_discord = poise::builtins::create_application_commands(&commands());
        let json = serde_json::to_value(&sent_to_discord).expect("serialises");
        let mut problems = Vec::new();
        for command in json.as_array().expect("commands") {
            let name = command["name"].as_str().unwrap_or_default();
            if let Some(problem) = name_problem(name) {
                problems.push(problem);
            }
            check_options(name, &command["options"], &mut problems);
        }
        assert!(problems.is_empty(), "{problems:#?}");
        assert_eq!(
            sent_to_discord.len(),
            6,
            "help, config, watch, test-alert, status and scan"
        );
    }

    fn watch(
        id: i64,
        make: &str,
        model: &str,
        enabled: bool,
        filters: crate::store::Filters,
    ) -> crate::store::Watch {
        crate::store::Watch {
            id,
            guild_id: 1,
            make_id: make.to_lowercase(),
            make_name: make.to_string(),
            model_id: model.to_lowercase().replace(' ', "-"),
            model_name: model.to_string(),
            role_id: None,
            message: None,
            filters,
            enabled,
            created_by: 1,
            created_at: chrono::Utc::now(),
            last_match_at: None,
            match_count: 0,
        }
    }

    #[test]
    fn the_overview_groups_watches_by_make_and_marks_what_sets_them_apart() {
        let from_1993 = crate::store::Filters {
            min_year: Some(1993),
            ..crate::store::Filters::default()
        };
        let until_2000 = crate::store::Filters {
            max_year: Some(2000),
            ..crate::store::Filters::default()
        };
        let mut every_model = watch(4, "Toyota", "all models", true, until_2000);
        every_model.model_id = ANY_MODEL.to_string();
        let watches = vec![
            watch(
                2,
                "Nissan",
                "Silvia",
                true,
                crate::store::Filters::default(),
            ),
            watch(1, "Toyota", "Supra", true, from_1993),
            watch(
                3,
                "Toyota",
                "Altezza",
                false,
                crate::store::Filters::default(),
            ),
            every_model,
        ];

        assert_eq!(
            overview(&watches),
            Overview {
                headline: "4 watches, 1 paused".to_string(),
                makes: vec![
                    MakeBlock {
                        title: "Nissan · 1".to_string(),
                        lines: vec!["#2 Silvia".to_string()],
                    },
                    MakeBlock {
                        title: "Toyota · 2 active, 1 paused".to_string(),
                        lines: vec![
                            "#1 Supra (built 1993 or later)".to_string(),
                            "#3 Altezza (paused)".to_string(),
                            "#4 All models (built 2000 or earlier)".to_string(),
                        ],
                    },
                ],
            }
        );

        let only = vec![watch(
            9,
            "Mazda",
            "Roadster",
            true,
            crate::store::Filters::default(),
        )];
        assert_eq!(overview(&only).headline, "1 watch, all active");
    }

    #[test]
    fn the_overview_stays_inside_what_discord_shows_in_one_message() {
        let watches: Vec<crate::store::Watch> = (1..=1_800)
            .map(|id| {
                watch(
                    id,
                    &format!("Make {}", id % 12),
                    &format!("Model with a fairly long name {id}"),
                    true,
                    crate::store::Filters::default(),
                )
            })
            .collect();
        let embeds = serde_json::to_value(overview_embeds(&overview(&watches))).expect("embeds");
        let embeds = embeds.as_array().expect("a list of embeds");

        assert!(embeds.len() <= 10, "{} embeds", embeds.len());
        let mut lines_shown = 0;
        for embed in embeds {
            let fields = embed["fields"].as_array().expect("fields");
            assert!(fields.len() <= 25, "{} fields", fields.len());
            let mut characters = embed["title"].as_str().map_or(0, str::len)
                + embed["description"].as_str().map_or(0, str::len);
            for field in fields {
                let name = field["name"].as_str().unwrap_or_default();
                let value = field["value"].as_str().unwrap_or_default();
                assert!(value.chars().count() <= 1_024, "{name}");
                characters += name.len() + value.len();
                if name != "Not shown" {
                    lines_shown += value.lines().count();
                }
            }
            assert!(characters <= 6_000, "{characters} characters in one embed");
        }
        assert!(
            lines_shown < watches.len(),
            "what does not fit is left out and counted"
        );
        assert_eq!(embeds[0]["title"], "Watches");
        assert!(
            embeds[0]["description"]
                .as_str()
                .unwrap_or_default()
                .starts_with("1800 watches, all active.")
        );
        let last = embeds.last().expect("embeds")["fields"]
            .as_array()
            .expect("fields");
        assert_eq!(last.last().expect("a field")["name"], "Not shown");

        let one =
            serde_json::to_value(overview_embeds(&overview(&watches[..1]))).expect("one embed");
        let one = one.as_array().expect("a list");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0]["fields"][0]["name"], "Make 1 · 1");
        assert_eq!(
            one[0]["fields"][0]["value"],
            "#1 Model with a fairly long name 1"
        );
    }

    #[test]
    fn limits_that_clash_with_a_watchs_own_years_are_refused_by_name() {
        let years = |min_year, max_year| crate::store::Filters {
            min_year,
            max_year,
            ..crate::store::Filters::default()
        };
        let watches = vec![
            watch(1, "Toyota", "Supra", true, years(None, Some(1995))),
            watch(2, "Toyota", "Altezza", true, years(None, None)),
        ];
        let problem = year_conflict(&watches, &years(Some(2000), None)).expect("a problem");
        assert!(
            problem.contains("#1 Toyota Supra (built 1995 or earlier)"),
            "{problem}"
        );
        assert!(!problem.contains("Altezza"), "{problem}");
        assert_eq!(year_conflict(&watches, &years(Some(1995), None)), None);
        assert_eq!(
            year_conflict(&watches, &years(Some(2000), Some(2005))),
            None,
            "both years replace the watch's own"
        );
    }

    #[test]
    fn the_buttons_about_deleting_many_watches_are_told_apart() {
        assert_eq!(
            removal("remove-all:nissan"),
            Some(Removal::Make("nissan".to_string()))
        );
        assert_eq!(removal("remove-all:*"), Some(Removal::EveryMake));
        assert_eq!(removal("remove-all-cancel"), Some(Removal::Cancel));
        assert_eq!(removal("watch:create:toyota:supra"), None);
        assert_eq!(removal("remove"), None);
    }
}
