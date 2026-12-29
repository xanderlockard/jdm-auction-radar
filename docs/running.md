# Running the bot on your computer

The bot is a program on your computer, not a service in the cloud. It checks the sites and posts alerts only while it is running and your computer is awake.

## Starting it

In the project folder:

```text
cargo run --release
```

It prints which sites it checks and how often, then stays running. A line like `alerts sent site=CARSENSOR new=1 alerts=1` means it posted an alert.

Stop it with `Ctrl+C`. It disconnects from Discord and saves nothing on the way out, because everything is already saved as it happens.

## What you need each time

Two things, every time you start the bot:

1. The bot token in the environment variable named in `config.toml`, by default `JDM_RADAR_DISCORD_TOKEN`.
2. `config.toml` in the folder you start it from.

If you set the environment variable for good (see [configuration.md](configuration.md#the-bot-token)), starting is only `cargo run --release`.

## Keeping it running

- **Power settings.** If the computer sleeps, the checks stop. In Windows, look under *Settings → System → Power* and allow the computer to stay awake, or start the bot when you want alerts.
- **Updates of the bot.** Stop the bot, run `git pull` and `cargo build --release`, then start it again. The database keeps your watches and settings.
- **The token.** If you reset the bot's token in the Discord Developer Portal, put the new one in the environment variable and start the bot again.
- **Several servers.** One running bot serves every server it has been added to. Each server has its own channel, role, message and watches.

## Starting it when the computer starts (Windows)

1. Create a file `start-radar.ps1` in the project folder:

   ```powershell
   $env:JDM_RADAR_DISCORD_TOKEN = "your-token"
   Set-Location "C:\path\to\jdm-auction-radar"
   .\target\release\jdm-auction-radar.exe run
   ```

   The folder path is where this project lives on your computer.

2. Press `Win+R`, type `shell:startup` and press Enter to open the startup folder. Right-click in it, choose *New → Shortcut*, and enter this as the location, with your own folder path:

   ```text
   powershell.exe -ExecutionPolicy Bypass -File "C:\path\to\jdm-auction-radar\start-radar.ps1"
   ```

   Copying the script itself into that folder is not enough: Windows opens `.ps1` files in an editor instead of running them.

The bot now starts whenever you sign in. Its window shows the log. To stop it, close the window.

Keeping the token in a file is less safe than an environment variable. If you do this, keep the file to yourself (`.gitignore` lists `start-radar.ps1`, so it is not committed by accident), or set the environment variable for good instead and leave the first line out of the script.

## Where things are kept

| Path | What it holds |
| --- | --- |
| `config.toml` | Your settings. Not in the repository. |
| `data/radar.db` | The database: servers, watches, settings and seen listings. Not in the repository. |
| `config.toml` folder | The bot reads `config.toml` from here and writes `data/` here too. |

## The log

Everything the bot does is written to the window it runs in. Errors are marked `ERROR`. For more detail while looking into a problem:

```text
$env:RUST_LOG = "info,jdm_auction_radar=trace"
cargo run --release
```

Naming only `jdm_auction_radar` there would hide messages about the connection to Discord.

The log never contains the bot token.

## Checking that it works

- `jdm-auction-radar doctor --online` checks the token against Discord and each site once.
- `/status` in Discord shows how the last checks went.
- `jdm-auction-radar probe --make Toyota --model Supra` shows what the bot reads from each site right now.

## Updating the make and model list

The list of makes and models is built into the program. When a site adds a model, rebuild the list and the program:

```text
jdm-auction-radar catalog sync
cargo build --release
```

`catalog sync` downloads the model lists of every make from the sites, which takes about two minutes. The result is written to `catalog/cars.toml`. To correct a name or join a model that the sites spell differently, add an entry to `catalog/overrides.toml` and run `catalog sync` again.
