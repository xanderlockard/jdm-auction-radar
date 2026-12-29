# The sites, and how the bot reads them

The bot reads four sites. Each is switched on or off in `config.toml`, and each is read in the way that site allows. This page explains what that means in practice, and why some well-known sites are not included.

## In short

| Site | Switched on by | Browser's identification needed | Newest first | Default settings |
| --- | --- | --- | --- | --- |
| CARSENSOR | `sources.car_sensor` | no | yes | 1 page, 15 minutes |
| Car From Japan | `sources.car_from_japan` | yes | yes | 1 page, 15 minutes |
| Goo-net Exchange | `sources.goo_net` | yes | no | 2 pages, 15 minutes |
| Yahoo! Auctions Japan | `sources.yahoo_auctions` | no | yes | 1 page, 15 minutes |

## What reading a site costs it

For every watch, each check requests one results page per switched-on site that knows the model, and more pages if `pages` is above 1. A server with ten watches on four sites therefore makes about ten requests per site every 15 minutes.

- Requests to one site are spaced by `request_spacing`, 4 seconds by default.
- Sites are checked one after another, never at the same time.
- Each site's `robots.txt` is read once a day. If it forbids the listing pages, the site is skipped and `/status` says so. This can be switched off per site with `respect_robots = false`, which is your decision to make.
- A site that changes its pages or blocks the bot is reported as failing in `/status` and in the log, with the reason.

## CARSENSOR

**Address:** `carsensor.net`, a large Japanese used-car site run by Recruit.

**What it lists:** used cars at Japanese dealers, with prices in yen.

**How the bot reads it:** the newest-first list of a model, for example `carsensor.net/usedcar/bTO/s086/index.html` for the Toyota Supra. Each listing gives the title, price, mileage, model year, prefecture, dealer and a photo.

**What to know:**

- Listings are ordered newest first, so one page catches every new listing.
- The price is the dealer's asking price. Most listings also show a higher "total payable" price that includes fees.
- The site is in Japanese. Titles read like `スープラ 3.0 RZ 6速MT` (model, grade, transmission).
- The site's `robots.txt` forbids its search form, `/usedcar/search.php`. The bot never uses that form. It reads the model's list pages, which the file does not forbid.
- The site serves the bot under the bot's own name.

## Car From Japan

**Address:** `carfromjapan.com`, an exporter's marketplace.

**What it lists:** stock in Japan offered for export, with prices in yen.

**How the bot reads it:** the newest-first results of a model, for example `carfromjapan.com/cheap-used-toyota-supra-for-sale`. The page carries more details than are visible on it, and the bot reads those: the listing date, the price in yen, mileage, transmission, engine size and an inspection grade when there is one.

**What to know:**

- Every record has the date it was listed, so the alert can show when the car appeared.
- The site's network (its content delivery network) answers any program that does not identify itself as a browser with an empty page. The bot therefore sends a browser's identification to this site. See [The identification question](#the-identification-question).
- `robots.txt` does not forbid the results pages.

## Goo-net Exchange

**Address:** `goo-net-exchange.com`, the English export site of one of Japan's largest used-car databases.

**What it lists:** used cars at Japanese dealers, with prices in yen marked FOB (free on board: the price before shipping).

**How the bot reads it:** the list of a model, for example `goo-net-exchange.com/usedcars/TOYOTA/SUPRA/`, and the following pages (`index-2.html`, and so on) up to the number set with `pages`.

**What to know:**

- The lists are **not** ordered newest first, and the site offers no newest-first order that the bot is allowed to use. A new listing can appear on any page. Raise `pages` for a model with many listings. The Toyota Supra has about 130 listings, which is seven pages. The default of 2 pages is a compromise between catching every listing and the number of requests.
- The site's network refuses any program that does not identify itself as a browser. See [The identification question](#the-identification-question).
- `robots.txt` forbids `/php/`, which is where the site's own search form and its sorting live. The bot reads only the plain list pages, which the file does not forbid.
- The price shown is the FOB price. Shipping and fees come on top.

## Yahoo! Auctions Japan

**Address:** `auctions.yahoo.co.jp`, Japan's large auction site.

**What it lists:** real auctions run by dealers and by private sellers. The price is the current bid, or the buy-now price when there is one. Each auction has an end time.

**How the bot reads it:** the newest-first results of a search for the model's Japanese name, limited to the passenger-car category, for example `auctions.yahoo.co.jp/carsearch/スープラ?auccat=26360&s1=new&o1=d`.

**What to know:**

- The search matches the words in a listing's title. A search for スープラ can also return parts, damaged cars and cars sold for parts. Read each alert's title.
- When no title contains the search words, Yahoo shows loosely related cars instead. The bot ignores those.
- Titles and most details are in Japanese.
- The bot does not bid. It only tells you that an auction exists.
- Yahoo has a page for each model as well, but `robots.txt` forbids sorting those pages by newest. Sorting the search results is allowed, so that is what the bot uses.
- The site serves the bot under the bot's own name.

## The identification question

Every request to a website carries a *User-Agent*: a short text that says which program is asking. The bot has two identities.

| Identity | Sent to | Reads like |
| --- | --- | --- |
| The bot's own name | CARSENSOR, Yahoo! Auctions Japan | `Mozilla/5.0 (compatible; jdm-auction-radar/0.1; +personal Discord alert bot)` |
| A common desktop browser | Car From Japan, Goo-net Exchange | `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36` |

The bot uses its own name wherever that works. Two sites do not answer it: their networks refuse any program they do not recognise as a browser, and return an empty page or an error. These two sites are open to everyone, and their `robots.txt` allows the pages the bot reads. The default configuration therefore sends a browser's identification to them so that they answer at all.

If you would rather the bot never present itself as a browser, set `user_agent` for those two sites:

```toml
[sources.goo_net]
enabled = true
user_agent = "jdm-auction-radar/0.1 (+personal Discord alert bot)"

[sources.car_from_japan]
enabled = true
user_agent = "jdm-auction-radar/0.1 (+personal Discord alert bot)"
```

Those two sites will then send nothing back, and `/status` will report them as failing.

`jdm-auction-radar doctor --online` shows which identity is used for each site.

## Sites that are not included

These sites came up when looking for Japanese car auctions. The bot does not read them, for the reasons below, which were checked on 26 December 2026.

| Site | Why the bot does not read it |
| --- | --- |
| JDM Auction Watch (`auctions.jdmauctionwatch.com`) | Auction listings are shown only after signing in. The site's `robots.txt` also disallows all automated access to its auction system. |
| JDM Hunter (`jdmhunter.net`) | The auction search needs a paid membership. For its public pages, the site answers automated programs with "Automated collection of this site is not permitted". |
| Japan Car Direct (`japancardirect.com`) | The auction search is behind a member login. The public site only shows cars the company has already sold. |
| Pacific Coast JDM (`auction.pacificcoastjdm.com`) | The auction search is behind a member login. |
| JPcenter, jdmsheet.com | These look up prices and auction records for a car you already know. They do not list cars for sale. |

The bot could read a members-only site only by signing in as you, with your account. This bot does not do that.

If you have an account with one of these companies, ask them whether they offer a feed or an API. JDM Hunter, for example, publishes an Atom feed of new listings at `jdmhunter.net/feed.xml`. The bot does not read that feed today.

## When a site changes

Websites change their pages from time to time. When that happens the bot notices that the page no longer looks like a list of cars, stops trying to read it, and reports the failure in `/status` and in the log. It does not guess.

Reading the new pages then means changing how the bot reads that site. [development.md](development.md#when-a-site-changes-its-pages) describes the steps.
