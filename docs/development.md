# Working on the code

The project is one Rust program, `jdm-auction-radar`. This page explains how it fits together, how it is tested, and how to make the two changes that come up most often.

## Layout

```text
src/
  main.rs            command line: run, init, doctor, scan, probe, catalog
  domain.rs          what a listing is, and text parsing (prices, mileage, dates)
  catalog.rs         the make/model list the dropdowns are built from
  catalog_sync.rs    builds that list from what the sites publish
  sources/           one file per site
    mod.rs           what every site reader must do, and the User-Agent policy
    http.rs          the web client: pacing, retries, robots.txt
    robots.rs        a small robots.txt reader
    goo_net.rs       Goo-net Exchange
    car_sensor.rs    CARSENSOR
    car_from_japan.rs Car From Japan
    yahoo_auctions.rs Yahoo! Auctions Japan
  store.rs           SQLite: servers, watches, seen listings, site health
  matching.rs        turns watches into searches and applies limits
  alert.rs           builds the Discord message for a new listing
  scanner.rs         the loop: search, notice new listings, hand out alerts
  discord/
    bot.rs           connects to Discord and handles dropdowns and buttons
    commands.rs      the slash commands
    wizard.rs        the make → model → confirm flow
    notifier.rs      posts alerts to Discord
catalog/
  makes.toml         which makes the list covers, and how each site spells them
  overrides.toml    corrections to what the sites publish
  cars.toml         the generated list (do not edit)
migrations/         the database schema
tests/
  fixtures/         saved pages from the sites
  common/           a fake Discord (REST API and gateway)
  bot_e2e.rs        the whole bot against the fake Discord
  capture_fixtures.rs  rebuilds the saved pages from new captures
```

## Principles

- **Site readers never use the network.** A site reader (`src/sources/*.rs`) turns a make and model into page addresses, and turns a page's text into listings. Both are plain functions, so they are tested against saved pages.
- **Nothing is guessed.** If a page does not look like a list of cars, the reader says so. A missing detail is left empty rather than filled in.
- **The bot's own logic does not know Discord.** The scanner hands alerts to a trait, `Notifier`, which Discord implements. Tests give it a notifier that collects the alerts.
- **State lives in SQLite.** The flow that creates a watch keeps no state in memory: each dropdown and button carries its step in its ID, so the bot works out what to do from the ID alone.

## Building and testing

```text
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

`cargo test` runs three kinds of tests:

| Kind | Where | What it needs |
| --- | --- | --- |
| Unit tests | in each source file | nothing |
| Site readers against saved pages | in each site reader, using `tests/fixtures/` | nothing |
| The whole bot against a fake Discord | `tests/bot_e2e.rs` | nothing: a local server and a temporary database |

No test contacts a real site or Discord, and none needs a token.

### Tests against the live sites

The `probe` command is the live test. It reads one model from each site, once:

```text
cargo run -- probe --make Toyota --model Supra
cargo run -- probe --make Nissan --model "Skyline GT-R" --source goo_net
```

Run it after changing a site reader, and before a release. It makes one request to each site for the model's page, plus one for `robots.txt`.

To see what the bot does with a real configuration but without Discord, add a watch to the database with the bot, stop the bot, then run:

```text
cargo run -- scan
```

`scan` checks every switched-on site once and prints alerts to the terminal instead of posting them.

## When a site changes its pages

You will see it first in `/status` or the log: "the page does not look like a search result page".

1. **Save the new pages.** Save these pages from your browser ("Save page as", HTML only) or with `curl`, using the addresses in `tests/fixtures/README.md`:
   `goo_net_list.html`, `goo_net_models.html`, `car_sensor_list.html`, `car_sensor_models.html`, `car_from_japan_list.html`, `car_from_japan_models.html`, `yahoo_list.html`.
2. **Rebuild the saved pages** the tests use:

   ```text
   JDM_RADAR_CAPTURE_DIR=<folder with the saved pages> cargo test --test capture_fixtures -- --ignored
   ```

3. **Update the site reader** in `src/sources/<site>.rs` to the new markup.
4. **Update the expected values in its tests**: listing IDs, prices, totals.
5. **Check with the live sites:** `cargo run -- probe --make Toyota --model Supra`.

## Adding a site

1. **Add it to `SourceKind`** in `src/domain.rs`: a name, its key for the configuration file, a short name and a description. Add it to `ALL`.
2. **Write its reader** as `src/sources/<site>.rs` and list it in `src/sources/mod.rs`. A reader implements `Source`: `page_urls` (which pages to request for a make and model), `parse_page` (turn a page into listings), and, if the site has a list of models per make, `index_url` and `parse_index`.
3. **Decide the User-Agent.** Try the bot's own name first. Use a browser's identification only if the site refuses everything else, the site is open to everyone, and its `robots.txt` allows the pages. Say so in `docs/sources.md`.
4. **Save pages as test fixtures** with the steps above, and write tests for the reader.
5. **Add the site to the make/model list.** Add its spelling of each make to `catalog/makes.toml`, then run `cargo run -- catalog sync`.
6. **Update `config.example.toml`, `docs/sources.md` and the README.**

## The make and model list

The list in `catalog/cars.toml` is generated. For each model it holds the identifier each site uses: a slug for Goo-net Exchange, a series code for CARSENSOR, a key for Car From Japan, and a Japanese search word for Yahoo! Auctions. The dropdowns only offer models that at least one switched-on site can search.

`cargo run -- catalog sync` rebuilds it:

1. It downloads the model list of every make from the three sites that publish one.
2. It joins the lists model by model. Names are compared without capitalisation, spaces and punctuation, so `MARK_II`, `MARKII` and `MARK2` are one model.
3. It applies the corrections in `catalog/overrides.toml`.
4. It writes `catalog/cars.toml`. The program includes that file when it is built, so run `cargo build` afterwards.

If a model list cannot be read, the command stops without changing `catalog/cars.toml`, because the models missing from it would stop the watches on them. `--allow-partial` writes it anyway.

Options: `--save-raw <file>` keeps what was downloaded, and `--from-raw <file>` builds from a saved download instead of asking the sites again. Use both while you work on `overrides.toml`.

### Corrections

Add an entry to `catalog/overrides.toml` to:

- **join a model** that sites spell differently,
- **give a model a clearer name**,
- **hide an entry** that is not a model with `hide = true`.

Each entry names a model on at least one site. All entries that share any of those identifiers are joined into one. An entry that matches nothing is reported when the list is built.

## Code style

- Formatting is `cargo fmt`. Imports are sorted by the 2024 style edition, set in `rustfmt.toml`.
- Warnings from `cargo clippy` are errors in the build pipeline.
- `unsafe` code is not allowed (`Cargo.toml` forbids it).
- Write for a reader who is new to the code: explain why in comments, not what.

## Sending changes

The project is public and pull requests are welcome. Keep each change to one topic, and describe in the request what it does and how you checked it.
