//! Goo-net Exchange (`goo-net-exchange.com`), the English export site of
//! Japan's largest used-car database.
//!
//! Result pages are plain HTML at `/usedcars/<MAKE>/<MODEL>/` (and
//! `index-<n>.html` for later pages). robots.txt leaves those paths open to
//! crawlers; it does forbid `/php/`, which is where the site's own search form
//! and its "newest first" sort live, so the bot sticks to the plain paths and
//! discovers new listings by comparing listing IDs.

use std::sync::LazyLock;

use regex_lite::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use super::html::{first, sel, text};
use super::{SearchResults, SiteModel, SourceError, Target};
use crate::domain::{self, Listing, Price, SourceKind};

const NAME: &str = "Goo-net Exchange";

pub struct GooNet {
    base: Url,
}

impl GooNet {
    #[must_use]
    pub fn new() -> Self {
        Self::with_base(Url::parse("https://www.goo-net-exchange.com/").expect("known URL"))
    }

    /// Points the adapter at another host, for tests.
    #[must_use]
    pub fn with_base(base: Url) -> Self {
        Self { base }
    }

    fn changed() -> SourceError {
        SourceError::LayoutChanged { site: NAME }
    }
}

impl Default for GooNet {
    fn default() -> Self {
        Self::new()
    }
}

static RESULT_HEADING: LazyLock<Selector> = LazyLock::new(|| sel("h1.title-page"));
static RESULT_COUNT: LazyLock<Selector> = LazyLock::new(|| sel("div.title-page p span"));
static ITEMS: LazyLock<Selector> = LazyLock::new(|| sel("ul.list-listview > li"));
static LINK: LazyLock<Selector> = LazyLock::new(|| sel("a.spread_link_new_tab"));
static TITLE: LazyLock<Selector> = LazyLock::new(|| sel("h3.title"));
static LOCATION: LazyLock<Selector> = LazyLock::new(|| sel("p.location"));
static CAR_PRICE: LazyLock<Selector> = LazyLock::new(|| sel("p.car-price"));
static DETAILS: LazyLock<Selector> = LazyLock::new(|| sel("ul.details > li"));
static PHOTO: LazyLock<Selector> = LazyLock::new(|| sel("div.photo"));
static PHOTO_TAG: LazyLock<Selector> = LazyLock::new(|| sel("img"));
static NEW_BADGE: LazyLock<Selector> = LazyLock::new(|| sel("span.new"));

static INDEX_MODELS: LazyLock<Selector> = LazyLock::new(|| sel("a[href]"));
static MODEL_COUNT: LazyLock<Selector> = LazyLock::new(|| sel("small"));

static VALID_MAKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z0-9][A-Z0-9_-]*$").expect("valid regex"));
/// Model slugs are looser than make slugs: the site really uses `bB`, `iX1`,
/// `DELICA_D:5`, `ID._BUZZ`, `MICRA_C+C` and `UP!`. None of these characters
/// can leave the model's own folder.
static VALID_MODEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.:+!-]*$").expect("valid regex"));

fn check_slug(slug: &str, thing: &'static str, valid: &Regex) -> Result<(), SourceError> {
    if valid.is_match(slug) {
        Ok(())
    } else {
        Err(SourceError::BadIdentifier {
            site: NAME,
            thing,
            identifier: slug.to_string(),
        })
    }
}

fn model_page(base: &Url, make: &str, model: &str, page: u8) -> Result<Url, SourceError> {
    let path = if page <= 1 {
        format!("usedcars/{make}/{model}/")
    } else {
        format!("usedcars/{make}/{model}/index-{page}.html")
    };
    base.join(&path).map_err(|_| SourceError::BadIdentifier {
        site: NAME,
        thing: "model page",
        identifier: path,
    })
}

/// Reads a plain count such as 206 or 10,800.
fn plain_number(text: &str) -> Option<u32> {
    domain::parse_count(text)
}

fn listing_id(href: &str) -> Option<String> {
    let mut segments = href.trim().trim_matches('/').rsplit('/');
    segments
        .next()
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
}

fn image_of(item: ElementRef<'_>) -> Option<String> {
    // The photo box starts with small badge images (dealer marks, video
    // icons), so the car photo is the image the page lazy-loads, or failing
    // that the one served from the photo host.
    let photo = first(item, &PHOTO)?;
    let lazy = photo.select(&PHOTO_TAG).find_map(|img| {
        img.attr("data-src")
            .map(str::trim)
            .filter(|src| !src.is_empty() && !src.contains("nophoto"))
    });
    let hosted = photo.select(&PHOTO_TAG).find_map(|img| {
        img.attr("src")
            .map(str::trim)
            .filter(|src| src.starts_with("https://picture"))
    });
    lazy.or(hosted).map(str::to_string)
}

#[async_trait::async_trait]
impl super::Source for GooNet {
    fn kind(&self) -> SourceKind {
        SourceKind::GooNet
    }

    fn base_url(&self) -> Url {
        self.base.clone()
    }

    fn page_urls(&self, target: &Target, pages: u8) -> Result<Vec<Url>, SourceError> {
        check_slug(&target.make, "make slug", &VALID_MAKE)?;
        check_slug(&target.model, "model slug", &VALID_MODEL)?;
        (1..=pages.max(1))
            .map(|page| model_page(&self.base, &target.make, &target.model, page))
            .collect::<Result<_, _>>()
    }

    fn parse_page(&self, page_url: &Url, body: &str) -> Result<SearchResults, SourceError> {
        let doc = Html::parse_document(body);
        if first(doc.root_element(), &RESULT_HEADING).is_none() {
            return Err(Self::changed());
        }

        let total = first(doc.root_element(), &RESULT_COUNT)
            .and_then(|element| domain::parse_count(&text(element)));

        let mut listings = Vec::new();
        for item in doc.select(&ITEMS) {
            let Some(link) = first(item, &LINK) else {
                continue;
            };
            let Some(href) = link.attr("href") else {
                continue;
            };
            let Some(id) = listing_id(href) else { continue };
            let Ok(url) = page_url.join(href.trim()) else {
                continue;
            };

            let details: Vec<String> = item.select(&DETAILS).map(text).collect();
            let year = details.first().and_then(|value| domain::parse_year(value));
            let mileage_km = details
                .get(2)
                .and_then(|value| domain::parse_mileage_km(value));
            let price = first(item, &CAR_PRICE)
                .and_then(|element| domain::parse_yen(&text(element)))
                .map(|amount| Price {
                    amount,
                    currency: domain::Currency::Jpy,
                });

            let mut extra: Vec<(String, String)> = Vec::new();
            for (index, label) in [
                (1usize, "Colour"),
                (3, "Displacement"),
                (4, "Steering"),
                (5, "Transmission"),
            ] {
                if let Some(value) = details.get(index).filter(|value| !value.is_empty()) {
                    extra.push((label.to_string(), value.clone()));
                }
            }
            if first(item, &NEW_BADGE).is_some() {
                extra.push(("Badge".into(), "NEW".into()));
            }

            listings.push(Listing {
                source: SourceKind::GooNet,
                id,
                url: url.to_string(),
                title: first(item, &TITLE).map(text).unwrap_or_default(),
                make: None,
                model: None,
                year,
                mileage_km,
                price,
                grade: None,
                ends_at: None,
                listed_at: None,
                location: first(item, &LOCATION)
                    .map(text)
                    .filter(|value| !value.is_empty()),
                image_url: image_of(item),
                extra,
            });
        }

        Ok(SearchResults { listings, total })
    }

    fn index_url(&self, make: &str) -> Result<Url, SourceError> {
        check_slug(make, "make slug", &VALID_MAKE)?;
        self.base
            .join(&format!("usedcars/{make}/"))
            .map_err(|_| SourceError::BadIdentifier {
                site: NAME,
                thing: "make slug",
                identifier: make.to_string(),
            })
    }

    fn parse_index(&self, body: &str) -> Result<Vec<SiteModel>, SourceError> {
        // The make page links every model as `/usedcars/<MAKE>/<MODEL>/` with
        // the model's name and its current count next to the link.
        let doc = Html::parse_document(body);
        let mut models: Vec<SiteModel> = Vec::new();
        for link in doc.select(&INDEX_MODELS) {
            let Some(href) = link.attr("href") else {
                continue;
            };
            let path = href.trim().trim_matches('/');
            let segments: Vec<&str> = path.split('/').collect();
            if segments.len() != 3 || segments[0] != "usedcars" {
                continue;
            }
            let Some(count) = first(link, &MODEL_COUNT) else {
                continue;
            };
            models.push(SiteModel {
                id: segments[2].to_string(),
                name: text(link)
                    .rsplit_once(' ')
                    .map_or_else(|| text(link), |(name, _)| name.trim().to_string()),
                alt_name: None,
                count: plain_number(&text(count)),
            });
        }
        if models.is_empty() {
            return Err(Self::changed());
        }
        models.sort_by(|a, b| a.name.cmp(&b.name));
        models.dedup_by(|a, b| a.id == b.id);
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Source;

    macro_rules! fixture {
        (supra_page1.html) => {
            include_str!("../../tests/fixtures/goo_net/supra_page1.html")
        };
        (toyota_models.html) => {
            include_str!("../../tests/fixtures/goo_net/toyota_models.html")
        };
    }

    fn page() -> (GooNet, Url) {
        let source = GooNet::with_base(Url::parse("https://example.com/").unwrap());
        let url = source
            .page_urls(
                &Target {
                    make: "TOYOTA".into(),
                    model: "SUPRA".into(),
                },
                1,
            )
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        (source, url)
    }

    #[test]
    fn page_urls_follow_the_sites_layout() {
        let source = GooNet::new();
        let target = Target {
            make: "TOYOTA".into(),
            model: "LAND_CRUISER_70".into(),
        };
        let urls = source.page_urls(&target, 3).unwrap();
        let texts: Vec<String> = urls.iter().map(ToString::to_string).collect();
        assert_eq!(
            texts,
            [
                "https://www.goo-net-exchange.com/usedcars/TOYOTA/LAND_CRUISER_70/",
                "https://www.goo-net-exchange.com/usedcars/TOYOTA/LAND_CRUISER_70/index-2.html",
                "https://www.goo-net-exchange.com/usedcars/TOYOTA/LAND_CRUISER_70/index-3.html",
            ]
        );
        assert_eq!(source.page_urls(&target, 0).unwrap().len(), 1);
    }

    #[test]
    fn identifiers_that_do_not_fit_the_site_are_rejected() {
        let source = GooNet::new();
        let bad = Target {
            make: "toyota".into(),
            model: "SUPRA".into(),
        };
        assert!(matches!(
            source.page_urls(&bad, 1),
            Err(SourceError::BadIdentifier {
                thing: "make slug",
                ..
            })
        ));
        let bad = Target {
            make: "TOYOTA".into(),
            model: "../admin".into(),
        };
        assert!(source.page_urls(&bad, 1).is_err());
    }

    #[test]
    fn slugs_with_the_sites_unusual_characters_are_accepted() {
        let address = |make: &str, model: &str| {
            GooNet::new()
                .page_urls(
                    &Target {
                        make: make.into(),
                        model: model.into(),
                    },
                    1,
                )
                .unwrap()[0]
                .to_string()
        };
        assert_eq!(
            address("TOYOTA", "bB"),
            "https://www.goo-net-exchange.com/usedcars/TOYOTA/bB/"
        );
        assert_eq!(
            address("MITSUBISHI", "DELICA_D:5"),
            "https://www.goo-net-exchange.com/usedcars/MITSUBISHI/DELICA_D:5/"
        );
        assert_eq!(
            address("VOLKSWAGEN", "UP!"),
            "https://www.goo-net-exchange.com/usedcars/VOLKSWAGEN/UP!/"
        );
    }

    #[test]
    fn a_recorded_result_page_is_read_completely() {
        let (source, url) = page();
        let parsed = source
            .parse_page(&url, fixture!(supra_page1.html))
            .expect("parses");
        assert_eq!(parsed.total, Some(127));
        assert_eq!(parsed.listings.len(), 6);

        let first = &parsed.listings[0];
        assert_eq!(first.id, "988026122500208813002");
        assert_eq!(
            first.url,
            "https://example.com/usedcars/TOYOTA/SUPRA/988026122500208813002/"
        );
        assert_eq!(first.title, "TOYOTA SUPRA SZ-R");
        assert_eq!(first.year, Some(2019));
        assert_eq!(first.mileage_km, Some(40_000));
        assert_eq!(
            first.price,
            Some(Price {
                amount: 6_428_000,
                currency: domain::Currency::Jpy
            })
        );
        assert_eq!(first.location.as_deref(), Some("Aichi Japan"));
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://picture1.goo-net.com/9880261225/00208813/J/98802612250020881300200.jpg")
        );
        assert!(
            first
                .extra
                .contains(&("Badge".to_string(), "NEW".to_string()))
        );

        let ids: Vec<&str> = parsed
            .listings
            .iter()
            .map(|listing| listing.id.as_str())
            .collect();
        assert!(ids.contains(&"700020016030261218001"));
        // Listing IDs are unique within a page, so the scanner can key on them.
        let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len());

        let detail = |listing: &Listing, label: &str| -> Option<String> {
            listing
                .extra
                .iter()
                .find(|(key, _)| key == label)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(detail(first, "Transmission").as_deref(), Some("AT"));
        assert_eq!(detail(first, "Displacement").as_deref(), Some("2000cc"));
        assert_eq!(detail(first, "Colour").as_deref(), Some("BLACK M"));
    }

    #[test]
    fn an_unknown_year_is_not_guessed() {
        let (source, url) = page();
        let body = fixture!(supra_page1.html);
        let parsed = source.parse_page(&url, body).unwrap();
        assert!(parsed.listings.iter().all(|listing| listing.year.is_some()));
        let body = body.replace("2019.12", "Unknown year");
        let parsed = source.parse_page(&url, &body).unwrap();
        assert_eq!(parsed.listings[0].year, None);
    }

    #[test]
    fn pages_that_are_not_results_are_reported_as_a_changed_layout() {
        let (source, url) = page();
        assert!(matches!(
            source.parse_page(&url, "<html><body>Request blocked.</body></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
        assert!(source.parse_page(&url, "").is_err());
    }

    #[test]
    fn the_make_page_yields_every_model_with_its_slug() {
        let source = GooNet::new();
        let models = source
            .parse_index(fixture!(toyota_models.html))
            .expect("parses");
        assert!(models.len() > 200, "got {} models", models.len());
        let supra = models
            .iter()
            .find(|model| model.id == "SUPRA")
            .expect("Supra is listed");
        assert_eq!(supra.name, "SUPRA");
        assert!(supra.count.is_some_and(|count| count > 100));
        let ids: std::collections::HashSet<&str> =
            models.iter().map(|model| model.id.as_str()).collect();
        for expected in [
            "LAND_CRUISER_70",
            "MARK_II",
            "GR_YARIS",
            "86",
            "2000GT",
            "HIACE_VAN",
        ] {
            assert!(ids.contains(expected), "{expected} missing");
        }
        assert_eq!(ids.len(), models.len(), "model slugs are unique");
    }

    #[test]
    fn a_make_page_that_lost_its_model_list_is_reported() {
        assert!(matches!(
            GooNet::new().parse_index("<html><body>maintenance</body></html>"),
            Err(SourceError::LayoutChanged { .. })
        ));
    }

    #[test]
    fn the_index_url_points_at_the_make_page() {
        assert_eq!(
            GooNet::new().index_url("TOYOTA").unwrap().to_string(),
            "https://www.goo-net-exchange.com/usedcars/TOYOTA/"
        );
        assert!(GooNet::new().index_url("TO YOTA").is_err());
    }
}
