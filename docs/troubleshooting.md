# Troubleshooting

## The bot does not come online

**"configuration problem: … no bot token"**

The token is not in the environment variable. Check the name in `config.toml` under `token_env`, and set the variable in the same window you start the bot from:

```powershell
$env:JDM_RADAR_DISCORD_TOKEN = "your-token"
```

**"the token was not accepted" (401)**

The token is wrong or was reset. In the Discord Developer Portal, choose the application, then **Bot → Reset Token**, and use the new token.

**The bot never appears online, and the log shows a connection error from Discord**

Discord could not be reached, or the token is not a bot token. Run `jdm-auction-radar doctor --online` for a clear answer.

## The bot is online but commands are missing

- The bot registers its commands in a server as soon as Discord tells it the bot is a member there. That happens when the bot starts and again when it is added to a server while it is running, so the commands should be there at once and no restart is needed.
- An administrator can run `/config sync` in your server. This registers the commands for your server at once.
- The bot needs the `applications.commands` scope when it is added. If it was added with `bot` only, remove it and add it again with the invite link from the README.
- Type `/` and look for the bot's picture next to the command names. Discord only shows the commands of bots that are online.

## No alerts arrive

Work through this list in order.

1. **Is a site switched on?** `/status` lists the sites. If it says none are enabled, edit `config.toml` and restart the bot.
2. **Is the alert channel set?** `/config show` shows the channel. If there is none, an administrator runs `/config channel`.
3. **Can the bot post there?** Run `/test-alert`. It posts a sample alert, or says why it could not.
4. **Did a check happen since the car was listed?** `/status` shows when the next check is due. `/scan` checks at once.
5. **Is the watch active?** `/watch list` shows whether a watch is paused.
6. **Do the limits allow the car?** `/watch show` shows a watch's limits.
7. **Is the site's check failing?** `/status` shows it in bold when a site could not be read, with the reason.

**A watch was added after the car was listed.** The first check of a new watch only notes what is already listed. Alerts start for cars listed after that.

**Goo-net Exchange only:** its lists are not ordered newest first, so a new listing can be on a later page. Raise `pages` for that site in `config.toml`.

## The role is not pinged

The message appears with the role's name, but members of the role are not notified.

Discord delivers a ping only if the role can be mentioned by everyone, or if the bot has the **Mention @everyone, @here and All Roles** permission. Use one of these:

- **Server settings → Roles → the role → Edit → Allow anyone to @mention this role: on.**
- Or give the bot's role the permission **Mention @everyone, @here and All Roles** in the alert channel.

Then run `/test-alert` again.

## The alert has no picture or looks plain

The bot needs **Embed Links** in the alert channel. Give the bot's role that permission in the channel settings and run `/test-alert`.

A picture is missing on a single alert when the site shows no photo for that car.

## `/status` shows a site as failing

The reason is shown next to it.

- **"the page does not look like a search result page"**: the site changed its pages, or answered with a block page. See below.
- **"robots.txt forbids"**: the site now forbids the pages the bot reads. The bot skips the site until you decide otherwise with `respect_robots = false`.
- **"could not read robots.txt"** or **"network error"**: the site could not be reached. Check your internet connection. The bot tries again at the next check.
- **"HTTP 429"**: the site asks for fewer requests. The bot waits and tries again; raise the site's `poll_interval` if it keeps happening.
- **"HTTP 403"** on Goo-net Exchange or Car From Japan: these sites only answer a browser's identification. If you set `user_agent` for the site, remove that line to go back to the default.

### When a site changes its pages

The bot stops reading a site whose pages it no longer recognises, and does not guess. Reading the new pages needs a change to the bot; see [development.md](development.md#when-a-site-changes-its-pages). Until then, switch the site off in `config.toml` so the other sites keep working.

## "Something went wrong"

A command failed in a way the bot did not expect. The reason is in the bot's log, marked `ERROR`. If the log window was closed, start the bot from a terminal to see the log:

```powershell
$env:RUST_LOG = "info,jdm_auction_radar=trace"
cargo run --release
```

## The first build takes very long or fails

The first build compiles the whole program, which takes a few minutes on most computers and needs several gigabytes of disk space in the `target` folder (a build with all the test programs needs more than 10 GB; `cargo build --release` on its own needs less). The finished program is `target\release\jdm-auction-radar.exe`, about 30 MB.

**On Windows, "link.exe was not found" or "error: linker 'link.exe' not found"**

Rust needs the Visual Studio C++ build tools. Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-studio-build-tools/) and choose *Desktop development with C++* during installation. Then restart the terminal.

**"error: failed to run custom build command for aws-lc-sys"**

The libraries the bot uses for secure connections need a C compiler. On Windows, install the Visual Studio C++ build tools above. On Ubuntu or Debian: `sudo apt install build-essential cmake nasm`.

**Out of disk space**

After a successful build you can remove the intermediate files:

```text
cargo clean
cargo build --release
```

## Starting over

To make the bot forget every watch, every server setting and every listing it has seen, stop the bot and delete `data/radar.db`. To also return to the default settings, delete `config.toml` and run `jdm-auction-radar init` again.
