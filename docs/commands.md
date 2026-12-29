# Commands

All commands are slash commands: type `/` in your server and pick the bot's commands.

Answers to `watch` and `config` commands are visible only to the person who ran them. The two exceptions are `/test-alert`, which posts a real alert, and `/watch add`, whose dropdowns and buttons work only for the person who started them.

## Setting up a server

These commands need the **Manage Server** permission. Members without it do not see them.

### `/config channel [channel]`

Sets the channel that alerts are posted to. Leave the option out to see the current channel.

The bot needs **Send Messages** and **Embed Links** in that channel.

### `/config role [role]`

Sets the role that every alert pings. Leave the option out to see the current role.

Discord only delivers a ping of a role if one of these is true:

- The role is mentionable by everyone (role settings: *Allow anyone to @mention this role*).
- The bot has **Mention @everyone, @here and All Roles** in the channel.

### `/config message [message]`

Sets the text sent with every alert. Leave the option out to see the current message and what it looks like.

The message can contain placeholders, which the bot fills in for each car:

| Placeholder | Fills in | Example |
| --- | --- | --- |
| `{make}` | Make | Toyota |
| `{model}` | Model | Supra |
| `{year}` | Model year | 1998 |
| `{price}` | Price with currency | ¥3,980,000 |
| `{mileage}` | Mileage | 64,000 km |
| `{grade}` | Condition grade, when the site has one | 4.5 |
| `{location}` | Where the car is | Aichi |
| `{listed}` | When it was listed, when the site shows it | 26 Dec 2026 |
| `{ends}` | When an auction ends | 2 Jan 2027 21:03 JST |
| `{title}` | The listing's own title | スープラ 3.0 RZ |
| `{source}` | The site | CARSENSOR |
| `{url}` | Link to the listing | https://www.carsensor.net/… |
| `{ref}` | The site's reference number for the car | AU7634031754 |

A detail the site does not show is filled in as `unknown`.

The message may be up to 1,500 characters. If no message is set, alerts use: `New {make} {model} listed on {source}!`

### `/config show`

Shows the channel, role and message.

### `/config clear <setting>`

Removes the channel, the role or the message. The bot stops posting alerts until a channel is set again.

### `/config sync`

Registers the bot's commands in the current server again. Use it if a command is missing after the bot was updated. It takes effect at once; commands registered everywhere can take up to an hour to appear.

## Watching cars

Anyone in the server can use these.

### `/watch add`

Starts a new watch with three screens:

1. **Make.** A dropdown of every make that at least one switched-on site can search.
2. **Model.** A dropdown of the make's models, in alphabetical order, 20 at a time. The first choice is *All `<make>` models*.
3. **Summary.** What will be watched and on which sites, with three buttons: **Create watch**, **Back** and **Cancel**.

A watch alerts for every listing of its model. To narrow it down, add limits afterwards with `/watch limit`.

If nobody in the server has set an alert channel yet, the bot says so when the watch is created. The watch works from then on, and its alerts start once a channel is set.

The first check of a new watch is silent. It only notes what is listed at that moment. Alerts arrive for cars listed after that.

### Adding many at once, from the computer

The dropdowns suit one watch and are slow for twenty. On the computer that runs the bot, this line adds a watch for each model named:

```text
jdm-auction-radar watch add --server 123456789012345678 --make Nissan --model "Skyline GT-R" --model Silvia --model "Fairlady Z"
```

- `--server` is the server's ID. `jdm-auction-radar watch list` prints every server that has watches, by ID.
- `--model` takes a model as the catalogue names it (`Skyline GT-R`) or as its identifier (`skyline_gt_r`). Repeat it for each model. `all` watches every model of the make.
- A model the server already watches is left as it is. A model that no site switched on in `config.toml` lists is not added, and the command says so.

These watches can be paused, limited and removed with the `/watch` commands like any other.

### `/watch list [make]`

Shows every watch on one screen, grouped by make. Each line gives the watch's number, its limits in brackets, and whether it is paused. Add a make to show only that make's watches.

### `/watch show <id>`

Shows one watch: active or paused, its limits, how many matches it has had, when it was created, which sites it is checked on, and where its alerts go.

### `/watch limit <id> [max price] [earliest year] [latest year] [max mileage]`

Sets which cars a watch alerts for:

| Option | Meaning |
| --- | --- |
| `max price` | Highest price in yen, for example `3000000`. |
| `earliest year` | Oldest model year, for example `1993`. |
| `latest year` | Newest model year, for example `2002`. |
| `max mileage` | Highest mileage in kilometres, for example `100000`. |

Every limit you leave out is removed from the watch, so running the command with no limits clears all of them. A car that is above any limit does not alert. A listing without a year, price or mileage does not alert when the watch has a limit on that detail.

### `/watch pause <id>` and `/watch resume <id>`

A paused watch is kept but not checked, so it stops alerting until it is resumed. The first check after that is silent, like the first check of a new watch, unless another watch kept the model checked in the meantime.

### `/watch remove <id>`

Deletes the watch. This cannot be undone, but the listings the bot has already seen stay remembered, so a new watch for the same model does not repeat old alerts.

### Changing many watches at once

Four commands do what the commands above do, for every watch of one make or for every watch at once. Leave `make` out to act on every watch.

| Command | What it does |
| --- | --- |
| `/watch limit-all [make] [max price] [earliest year] [latest year] [max mileage] [remove limits]` | Sets limits on those watches. A limit you leave out keeps each watch's own value. `remove limits` takes every limit off them first. |
| `/watch pause-all [make]` | Pauses those watches. |
| `/watch resume-all [make]` | Resumes those watches. |
| `/watch remove-all [make]` | Asks you to confirm, then deletes those watches. |

For example, `/watch limit-all make:Nissan earliest year:1990 latest year:2000` limits every Nissan watch to cars built in 1990 to 2000. `/watch pause-all` with no make pauses everything.

## Checking on the bot

### `/test-alert`

Posts one made-up alert to the alert channel, using the server's role and message. Use it after changing the settings. It shows whether the bot can post in the channel, whether embeds work and whether the ping arrives.

### `/status`

Shows each switched-on site, whether its last check worked, how many listings it saw, and when the next check is due.

### `/scan`

Needs the **Manage Server** permission. Checks every site now instead of waiting for the next scheduled check, then reports what each check found.

### `/help`

A short guide to the bot.
