# jdm-auction-radar

A Discord bot that runs on your own computer, watches Japanese car-listing sites, and posts an alert in your server whenever a car you care about is newly listed.

You pick a **make** and a **model** from dropdowns inside Discord. The bot checks the sites, works out which listings are new, and posts a message in your alert channel with the details, a photo, a link, and a ping of the role you chose.

```text
@Supra fans  New Toyota Supra listed on CARSENSOR!          ← your message, your role
┌────────────────────────────────────────────────────────┐
│ Toyota Supra · 1998                          [photo]   │
│ スープラ 3.0 RZ 6速MT 純正ナビ/TV …                      │
│ ¥3,980,000   64,000 km   1998   Aichi   Listed 26 Dec  │
│                                  [🔗 Open listing]     │
│ Watch #12 · CARSENSOR · AU7634031754                    │
└────────────────────────────────────────────────────────┘
```

## What it checks

| Site | What it lists | Notes |
| --- | --- | --- |
| **CARSENSOR** (carsensor.net) | Used cars at Japanese dealers, prices in yen | Ordered newest first. |
| **Car From Japan** (carfromjapan.com) | Stock for export from Japan, prices in yen | Comes with the listing date. |
| **Goo-net Exchange** (goo-net-exchange.com) | Used cars at Japanese dealers, prices in yen | Not ordered newest first, so raise `pages` for popular models. |
| **Yahoo! Auctions Japan** | Auction listings from dealers and private sellers | Real auctions: prices are current bids. Titles are in Japanese. |

Each site is switched on or off in `config.toml`. See [docs/sources.md](docs/sources.md) for how each one is read and what that means for you.

## Before you start

- A computer that stays on while you want alerts (Windows, macOS or Linux).
- [Rust](https://rustup.rs) 1.94 or newer.
- A Discord account. You create the bot application yourself, so the bot lives under your account.
- About 15 minutes for the first setup.

## Quick start

### 1. Create the bot in Discord

1. Open the [Discord Developer Portal](https://discord.com/developers/applications) and choose **New Application**. Name it and confirm.
2. In **Bot**, choose **Reset Token** and copy the token. You will not see it again, so keep it somewhere safe for a moment.
3. Still in **Bot**, switch off **Public Bot** so only you can add the bot.
4. In **OAuth2 → URL Generator**, tick `bot` and `applications.commands`. Under **Bot Permissions**, tick:
   - **Send Messages**
   - **Embed Links**
   - **Mention @everyone, @here and All Roles** (only needed to ping a role that members cannot ping themselves)
5. Copy the generated URL, open it, and add the bot to your server.

The bot reads no messages, so nothing needs switching on under *Privileged Gateway Intents*. It asks only for the list of servers it is a member of, which every bot may have.

### 2. Configure the bot

```text
cargo run --release -- init
```

This writes a `config.toml` next to the project. Open it and switch on the sites you want under `[sources]`. Every site is **off** until you do.

### 3. Give the bot its token

Put the token from step 1 in an environment variable. In PowerShell:

```powershell
$env:JDM_RADAR_DISCORD_TOKEN = "your-token"
```

If you would rather keep it in a file, see [docs/configuration.md](docs/configuration.md#the-bot-token).

### 4. Build and start

```text
cargo run --release
```

The first build takes a few minutes. When the bot is online, its status is "online" in your server's member list.

### 5. Set up your server (once, by an administrator)

In any channel of your server:

| Command | What it does |
| --- | --- |
| `/config channel` | Choose the channel alerts are posted to. |
| `/config role` | Choose the role every alert pings. |
| `/config message` | Write the message that goes with every alert. |
| `/test-alert` | Posts a sample alert so you can check the three settings above. |

### 6. Add a watch

Anyone in the server can run `/watch add`. Pick a make, then a model (or *all models* of that make), then press **Create watch**.

The first check of a new watch is silent: the bot only notes what is for sale right now. Alerts start for cars listed **after** that. If you also want the cars that are already for sale, set `announce_existing = true` in `config.toml` before you add the watch.

## Commands

| Command | Who | What it does |
| --- | --- | --- |
| `/watch add` | everyone | Start a watch with the make and model dropdowns. |
| `/watch list` | everyone | Show this server's watches grouped by make, on one screen. |
| `/watch show` | everyone | Show one watch: where it is checked, where its alerts go, how many matches. |
| `/watch limit` | everyone | Limit a watch to a price, model years or mileage. Limits you leave out are removed. |
| `/watch pause` / `/watch resume` | everyone | Stop and restart a watch's alerts without deleting it. |
| `/watch remove` | everyone | Delete a watch. |
| `/watch limit-all`, `/watch pause-all`, `/watch resume-all`, `/watch remove-all` | everyone | The same for every watch of one make, or for every watch, at once. |
| `/test-alert` | everyone | Post a sample alert. |
| `/status` | everyone | Show how the last check of each site went. |
| `/scan` | administrators | Check every site right now instead of waiting. |
| `/config channel`, `/config role`, `/config message`, `/config show`, `/config clear`, `/config sync` | administrators | Server settings. |
| `/help` | everyone | A short guide inside Discord. |

[docs/commands.md](docs/commands.md) explains each command and every option.

## Command line

| Command | What it does |
| --- | --- |
| `jdm-auction-radar` or `jdm-auction-radar run` | Start the bot. |
| `jdm-auction-radar init` | Write a `config.toml` to edit. |
| `jdm-auction-radar doctor` | Check the setup. With `--online` it also checks the token and each site. Ends with an error code when something is wrong. |
| `jdm-auction-radar scan` | Check every site once and print the alerts to the terminal. |
| `jdm-auction-radar probe --make Toyota --model Supra` | Look up one model on the live sites. |
| `jdm-auction-radar watch add --server <id> --make Nissan --model "Skyline GT-R" --model Silvia` | Add watches without going through Discord. Meant for adding many at once. |
| `jdm-auction-radar watch list` | Print the watches of every server. |
| `jdm-auction-radar catalog sync` | Rebuild the make/model list from the sites. |

## How it works

1. Every watch is turned into one search per site that knows the model.
2. Each site is checked on its own schedule, by default every 15 minutes. Sites are never checked at the same time, and requests to one site are spaced out.
3. Each listing has an ID. An ID the bot has not seen before is a new listing.
4. A new listing that passes the watch's limits becomes an alert.

The memory of seen listings, the watches and the server settings live in one SQLite file, `data/radar.db`. Delete it to start over.

## Good to know

- **The bot is a guest on these sites.** It checks a few pages per watch at a modest pace and follows each site's `robots.txt`. Keep the intervals reasonable, and switch off sites you do not need. [docs/sources.md](docs/sources.md) explains the details.
- **Alerts are not instant.** A car listed now is announced on the next check, so within about 15 minutes by default.
- **A car can be announced twice** if it is removed from a site and listed again later, or if it is listed on two sites.
- **A role that only you can ping** needs the bot to have the *Mention @everyone, @here and All Roles* permission, or you can make the role mentionable by everyone in the role's settings. If the ping does not arrive, `/test-alert` shows what is wrong.

## Documentation

- [Commands](docs/commands.md)
- [Configuration](docs/configuration.md)
- [The sites, and how the bot reads them](docs/sources.md)
- [Running it on your computer](docs/running.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Working on the code](docs/development.md)
