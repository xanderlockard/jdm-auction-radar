# Configuration

The bot is configured by one file, `config.toml`, in the folder where you run it. Run `jdm-auction-radar init` to write a copy with every setting explained, or copy `config.example.toml`.

Settings that belong to one Discord server, such as the alert channel, the role and the watches, are changed with slash commands and kept in the database, not in this file.

Pass `--config <file>` to any command to use a different file.

## The whole file

An example of a filled-in file, with the default values where nothing else is shown:

```toml
[discord]
token_env = "JDM_RADAR_DISCORD_TOKEN"

[storage]
path = "data/radar.db"

[scanner]
poll_interval = "15m"
request_spacing = "4s"
seen_retention = "14d"
announce_existing = false

[sources.car_sensor]
enabled = true

[sources.car_from_japan]
enabled = true

[sources.goo_net]
enabled = false
pages = 2

[sources.yahoo_auctions]
enabled = true
```

## `[discord]`

| Key | Default | Meaning |
| --- | --- | --- |
| `token_env` | `JDM_RADAR_DISCORD_TOKEN` | The name of the environment variable that holds the bot token. |
| `token_file` | not set | A file that holds the bot token instead. See below. |

### The bot token

The token is the password of your bot. The bot never stores it in `config.toml` or writes it to its log, which makes the file safe to share.

Two ways to provide it, in order of preference:

**An environment variable** (the name from `token_env`). In PowerShell:

```powershell
$env:JDM_RADAR_DISCORD_TOKEN = "your-token"
cargo run --release
```

To set it for good instead of for one window: *Start → Edit the system environment variables → Environment Variables → New*.

**A file.** Add to `config.toml`:

```toml
[discord]
token_file = "secrets/discord-token"
```

Then create the file `secrets/discord-token` with the token on one line. The bot ignores this folder, so the token cannot be committed by accident.

If both are set, the environment variable wins.

## `[storage]`

| Key | Default | Meaning |
| --- | --- | --- |
| `path` | `data/radar.db` | Where the SQLite database is kept. The folder is created if needed. |

The database holds the watches, the servers' settings, and the listings the bot has already announced. Back it up by copying the file while the bot is not running. Delete it to make the bot forget everything.

## `[scanner]`

| Key | Default | Meaning |
| --- | --- | --- |
| `poll_interval` | `15m` | How often each site is checked when the site has no interval of its own. |
| `request_spacing` | `4s` | The pause between two requests to the same site during a check. |
| `seen_retention` | `14d` | How long the bot remembers a listing. After that it is forgotten, so a listing still online can be announced a second time. |
| `announce_existing` | `false` | `true`: when a watch is first checked, also announce the cars that are already listed. `false`: only cars listed afterwards. |

Durations are written as `15m`, `45s`, `1h` or `1h 30m`.

`seen_retention` can be between one day and ten years.

The smallest allowed interval is one minute. The sites are checked by a guest, so keep intervals at 15 minutes or longer unless you have a reason not to.

## `[sources.<site>]`

Each site has its own table. A site that is not in the file is off.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | `true` to check the site. |
| `poll_interval` | `scanner.poll_interval` | How often to check this site. |
| `pages` | `1` | How many result pages to read per search, from 1 to 5. Only useful on sites that do not put the newest listings first. |
| `respect_robots` | `true` | Skip the site if its `robots.txt` forbids the listing pages. |
| `user_agent` | the bot's choice | Replace the identification the bot sends to this site. |

The site keys are `car_sensor`, `car_from_japan`, `goo_net` and `yahoo_auctions`. [sources.md](sources.md) explains what each site offers and which settings matter for it.

## Messages and other limits

The alert message, the role and the alert channel are set per server with `/config`. Each watch can be limited to a price, years or mileage with `/watch limit`. See [commands.md](commands.md).

## What the bot does by default

- Checks every 15 minutes.
- Sends at most one message per channel every 1.1 seconds, so a burst of alerts does not hit Discord's rate limit.
- Remembers a listing for 14 days.
