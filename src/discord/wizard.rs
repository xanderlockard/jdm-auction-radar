//! The dropdowns that create a watch: pick a make, pick a model, confirm.
//!
//! The flow keeps no state in the bot or the database. Every dropdown and
//! button carries the step it belongs to in its custom ID, so the bot works
//! out what to show from the ID alone, even after a restart.
//!
//! ```text
//! /watch add
//!   └─ dropdown "Make"          (◀ ▶ when there are many makes)
//!        └─ dropdown "Model"    ("All <make> models", ◀ ▶)
//!             └─ summary with buttons: [Create watch] [Back] [Cancel]
//! ```

use serenity::builder::{
    CreateActionRow, CreateButton, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
};

use serenity::model::channel::ReactionType;

use crate::catalog::Catalog;
use crate::domain::SourceKind;

/// Choices shown per dropdown page. Discord allows 25; room is kept for the
/// two paging entries.
pub const PAGE_SIZE: usize = 20;
/// Custom IDs of this flow start with this, so the bot recognises its own.
pub const PREFIX: &str = "watch:";
/// The "all models of this make" choice, also the watch's model identifier.
pub const ANY_MODEL: &str = crate::matching::ANY_MODEL;

/// Where the user is in the flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Make { page: usize },
    Model { make: String, page: usize },
    Confirm { make: String, model: String },
}

impl Step {
    /// Writes the step into a custom ID.
    #[must_use]
    pub fn id(&self) -> String {
        match self {
            Self::Make { page } => format!("{PREFIX}make:{page}"),
            Self::Model { make, page } => format!("{PREFIX}model:{make}:{page}"),
            Self::Confirm { make, model } => format!("{PREFIX}confirm:{make}:{model}"),
        }
    }

    /// Reads a step from a custom ID.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        let rest = id.strip_prefix(PREFIX)?;
        let mut parts = rest.split(':');
        match parts.next()? {
            "make" => Some(Self::Make {
                page: parts.next()?.parse().ok()?,
            }),
            "model" => Some(Self::Model {
                make: parts.next()?.to_string(),
                page: parts.next()?.parse().ok()?,
            }),
            "confirm" => Some(Self::Confirm {
                make: parts.next()?.to_string(),
                model: parts.next()?.to_string(),
            }),
            _ => None,
        }
    }
}

/// The buttons of the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Create,
    Back,
    Cancel,
}

impl Button {
    /// The custom ID of the button when the summary shows this make and model.
    #[must_use]
    pub fn id(self, step: &Step) -> String {
        let which = match self {
            Self::Create => "create",
            Self::Back => "back",
            Self::Cancel => "cancel",
        };
        match step {
            Step::Confirm { make, model } => format!("{PREFIX}{which}:{make}:{model}"),
            _ => format!("{PREFIX}{which}:"),
        }
    }

    /// Reads a summary button from its custom ID.
    #[must_use]
    pub fn parse(id: &str) -> Option<(Self, Option<Step>)> {
        let rest = id.strip_prefix(PREFIX)?;
        let (which, values) = rest.split_once(':')?;
        let button = match which {
            "create" => Self::Create,
            "back" => Self::Back,
            "cancel" => Self::Cancel,
            _ => return None,
        };
        let step = match values.split_once(':') {
            Some((make, model)) if !make.is_empty() && !model.is_empty() => Some(Step::Confirm {
                make: make.to_string(),
                model: model.to_string(),
            }),
            _ => None,
        };
        Some((button, step))
    }
}

/// What the bot should do after the user picked something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Move {
    /// Show another screen of the same step, or the next step.
    Show(Step),
    /// The user confirmed; the watch is the given make and model.
    Create { make: String, model: String },
    /// The user backed out.
    Cancel,
    /// The choice does not fit the screen (stale message, edited ID): show
    /// the start of the flow again.
    Restart,
}

/// A screen of the flow.
#[derive(Debug, Clone)]
pub struct View {
    pub content: String,
    pub rows: Vec<CreateActionRow>,
}

/// Why a step cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// No site is enabled, so there is nothing to watch.
    NoSources,
    /// The make or model is not in the catalogue (any more).
    UnknownModel,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSources => {
                write!(
                    f,
                    "No site is enabled in config.toml yet. Enable one under `[sources]` and restart the bot."
                )
            }
            Self::UnknownModel => write!(
                f,
                "That make or model is not in the catalogue any more. Start again with `/watch add`."
            ),
        }
    }
}

fn searchable(model: &crate::catalog::Model, sources: &[SourceKind]) -> bool {
    sources
        .iter()
        .any(|source| model.source_ids.contains_key(source.key()))
}

/// The makes that have at least one model the enabled sites can search.
#[must_use]
pub fn makes<'a>(catalog: &'a Catalog, sources: &[SourceKind]) -> Vec<&'a crate::catalog::Make> {
    catalog
        .makes()
        .iter()
        .filter(|make| make.models.iter().any(|model| searchable(model, sources)))
        .collect()
}

/// The models of a make the enabled sites can search.
#[must_use]
pub fn models<'a>(
    catalog: &'a Catalog,
    sources: &[SourceKind],
    make_id: &str,
) -> Option<Vec<&'a crate::catalog::Model>> {
    Some(
        catalog
            .make(make_id)?
            .models
            .iter()
            .filter(|model| searchable(model, sources))
            .collect(),
    )
}

/// The sites a make or model can be searched on, in the bot's usual order.
#[must_use]
pub fn sites_for(
    ids: &std::collections::BTreeMap<String, String>,
    sources: &[SourceKind],
) -> Vec<SourceKind> {
    let mut sites: Vec<SourceKind> = sources
        .iter()
        .copied()
        .filter(|source| ids.contains_key(source.key()))
        .collect();
    sites.sort();
    sites
}

/// One page of choices.
struct Page<T> {
    number: usize,
    of: usize,
    items: Vec<T>,
}

impl<T> Page<T> {
    fn of(items: &[T], number: usize) -> Page<&T> {
        let of = items.len().div_ceil(PAGE_SIZE).max(1);
        let number = number.min(of - 1);
        Page {
            number,
            of,
            items: items
                .iter()
                .skip(number * PAGE_SIZE)
                .take(PAGE_SIZE)
                .collect(),
        }
    }
}

fn paging(page: usize, of: usize) -> Vec<CreateSelectMenuOption> {
    let mut options = Vec::new();
    if of > 1 {
        if page > 0 {
            options.push(
                CreateSelectMenuOption::new("◀ Previous page", format!("prev:{}", page - 1))
                    .description(format!("Show page {page} of {of}")),
            );
        }
        if page + 1 < of {
            options.push(
                CreateSelectMenuOption::new("▶ Next page", format!("next:{}", page + 1))
                    .description(format!("Show page {} of {}", page + 2, of)),
            );
        }
    }
    options
}

/// The screen for a step.
pub fn show(step: &Step, catalog: &Catalog, sources: &[SourceKind]) -> Result<View, Problem> {
    if sources.is_empty() {
        return Err(Problem::NoSources);
    }
    match step {
        Step::Make { page } => {
            let makes = makes(catalog, sources);
            if makes.is_empty() {
                return Err(Problem::NoSources);
            }
            let page = Page::of(&makes, *page);
            let keys = source_keys(sources);
            let mut options = paging(page.number, page.of);
            options.extend(page.items.iter().map(|make| {
                CreateSelectMenuOption::new(make.name.clone(), format!("pick:{}", make.id))
                    .description(format!(
                        "{} searchable models",
                        make.models_on_sources(&keys).count()
                    ))
            }));
            Ok(View {
                content: format!(
                    "**New watch, step 1 of 2**{}Pick the make.",
                    page_label(&page)
                ),
                rows: vec![CreateActionRow::SelectMenu(
                    CreateSelectMenu::new(step.id(), CreateSelectMenuKind::String { options })
                        .placeholder("Make"),
                )],
            })
        }
        Step::Model { make, page } => {
            let Some(make_entry) = catalog.make(make) else {
                return Err(Problem::UnknownModel);
            };
            let models = models(catalog, sources, make).ok_or(Problem::UnknownModel)?;
            let page = Page::of(&models, *page);
            let mut options = paging(page.number, page.of);
            options.insert(
                0,
                CreateSelectMenuOption::new(format!("All {} models", make_entry.name), ANY_MODEL)
                    .description("Every model of this make")
                    .default_selection(true),
            );
            options.extend(page.items.iter().map(|model| {
                CreateSelectMenuOption::new(model.name.clone(), format!("pick:{}", model.id))
            }));
            Ok(View {
                content: format!(
                    "**New watch, step 2 of 2**{}**{}**: pick the model, or every model.",
                    page_label(&page),
                    make_entry.name
                ),
                rows: vec![CreateActionRow::SelectMenu(
                    CreateSelectMenu::new(step.id(), CreateSelectMenuKind::String { options })
                        .placeholder("Model"),
                )],
            })
        }
        Step::Confirm { make, model } => {
            let make_entry = catalog.make(make).ok_or(Problem::UnknownModel)?;
            let (label, ids) = if model == ANY_MODEL {
                (
                    format!("All {} models", make_entry.name),
                    &make_entry.source_ids,
                )
            } else {
                let (_, model) = catalog.model(make, model).ok_or(Problem::UnknownModel)?;
                (
                    format!("{} {}", make_entry.name, model.name),
                    &model.source_ids,
                )
            };
            let sites = sites_for(ids, sources);
            let content = format!(
                "**New watch: {label}**\nChecked on: {}.\nThe first check only notes what is listed now. \
                 You will be alerted for cars that are listed after that.",
                if sites.is_empty() {
                    "no enabled site".to_string()
                } else {
                    sites
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
            let rows = vec![CreateActionRow::Buttons(vec![
                CreateButton::new(Button::Create.id(step))
                    .label("Create watch")
                    .emoji('🔔')
                    .style(serenity::model::application::ButtonStyle::Primary),
                CreateButton::new(Button::Back.id(step))
                    .label("Back")
                    .emoji(icon("◀\u{fe0f}"))
                    .style(serenity::model::application::ButtonStyle::Secondary),
                CreateButton::new(Button::Cancel.id(step))
                    .label("Cancel")
                    .emoji(icon("✖\u{fe0f}"))
                    .style(serenity::model::application::ButtonStyle::Secondary),
            ])];
            Ok(View { content, rows })
        }
    }
}

/// An icon for a button. `◀` and `✖` are plain text symbols on their own and
/// become emoji only with the variation selector behind them, which is the
/// form Discord knows.
fn icon(emoji: &str) -> ReactionType {
    ReactionType::Unicode(emoji.to_string())
}

fn source_keys(sources: &[SourceKind]) -> Vec<&str> {
    sources.iter().map(|source| source.key()).collect()
}

fn page_label<T>(page: &Page<T>) -> String {
    if page.of > 1 {
        format!(" (page {} of {})\n", page.number + 1, page.of)
    } else {
        Default::default()
    }
}

/// What the user's choice in a dropdown means.
#[must_use]
pub fn select(step: &Step, value: &str, catalog: &Catalog, sources: &[SourceKind]) -> Move {
    match (step, value) {
        (Step::Make { page }, value) if value.starts_with("pick:") => {
            let make = &value["pick:".len()..];
            if !makes(catalog, sources).iter().any(|entry| entry.id == make) {
                return Move::Restart;
            }
            Move::Show(Step::Model {
                make: make.to_string(),
                page: 0,
            })
        }
        (Step::Model { make, page: _ }, ANY_MODEL) => {
            catalog.make(make).map_or(Move::Restart, |_| {
                Move::Show(Step::Confirm {
                    make: make.clone(),
                    model: ANY_MODEL.to_string(),
                })
            })
        }
        (Step::Model { make, page }, value) if value.starts_with("pick:") => {
            let model = &value["pick:".len()..];
            let known = models(catalog, sources, make)
                .is_some_and(|models| models.iter().any(|entry| entry.id == model));
            if known {
                Move::Show(Step::Confirm {
                    make: make.clone(),
                    model: model.to_string(),
                })
            } else {
                Move::Restart
            }
        }
        (_, value) if value.starts_with("prev:") || value.starts_with("next:") => {
            let Ok(number) = value[5..].parse::<usize>() else {
                return Move::Restart;
            };
            match step {
                Step::Make { .. } => Move::Show(Step::Make { page: number }),
                Step::Model { make, .. } => Move::Show(Step::Model {
                    make: make.clone(),
                    page: number,
                }),
                Step::Confirm { .. } => Move::Restart,
            }
        }
        _ => Move::Restart,
    }
}

/// What pressing a summary button means.
#[must_use]
pub fn press(id: &str) -> Move {
    match Button::parse(id) {
        Some((Button::Create, Some(Step::Confirm { make, model }))) => Move::Create { make, model },
        // Back from the summary returns to the models; from anywhere else, to the makes.
        Some((Button::Back, Some(Step::Confirm { make, .. }))) => {
            Move::Show(Step::Model { make, page: 0 })
        }
        Some((Button::Back, None)) => Move::Show(Step::Make { page: 0 }),
        Some((Button::Cancel, _)) => Move::Cancel,
        _ => Move::Restart,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let mut text = String::new();
        for make in 0..45 {
            let models: Vec<String> = (0..55)
                .map(|model| {
                    let sites = if model % 7 == 0 { "goo_net = \"G\"" } else { "goo_net = \"G\", car_sensor = \"S\"" };
                    format!("[[make.model]]\nid = \"model{model}\"\nname = \"Make{make} Model {model:02}\"\nsource_ids = {{ {sites} }}\n")
                })
                .collect();
            text.push_str(&format!("[[make]]\nid = \"make{make}\"\nname = \"Make {make:02}\"\nsource_ids = {{ goo_net = \"M{make}\" }}\n"));
            text.push_str(&models.concat());
        }
        Catalog::from_toml(&text).expect("test catalogue")
    }

    fn sources() -> Vec<SourceKind> {
        vec![SourceKind::GooNet, SourceKind::CarSensor]
    }

    #[test]
    fn ids_round_trip_through_every_step() {
        for step in [
            Step::Make { page: 3 },
            Step::Model {
                make: "toyota".into(),
                page: 1,
            },
            Step::Confirm {
                make: "toyota".into(),
                model: "supra".into(),
            },
            Step::Confirm {
                make: "toyota".into(),
                model: ANY_MODEL.into(),
            },
        ] {
            assert_eq!(
                Step::parse(&step.id()).as_ref(),
                Some(&step),
                "{}",
                step.id()
            );
        }
        assert_eq!(Step::parse("watch:make:x"), None);
        assert_eq!(Step::parse("other:make:1"), None);
        assert_eq!(Step::parse("watch:model:toyota"), None);
        for button in [Button::Create, Button::Back, Button::Cancel] {
            let id = button.id(&Step::Confirm {
                make: "toyota".into(),
                model: "supra".into(),
            });
            assert_eq!(
                Button::parse(&id),
                Some((
                    button,
                    Some(Step::Confirm {
                        make: "toyota".into(),
                        model: "supra".into()
                    })
                ))
            );
            assert_eq!(
                Button::parse(&button.id(&Step::Make { page: 0 })),
                Some((button, None))
            );
        }
        assert_eq!(Button::parse("watch:reset"), None);
    }

    #[test]
    fn make_pages_hold_at_most_twenty_three_options() {
        let catalog = catalog();
        let makes = makes(&catalog, &sources());
        assert_eq!(makes.len(), 45);
        let last = show(&Step::Make { page: 2 }, &catalog, &sources()).unwrap();
        let options = select_options(&last);
        assert_eq!(
            options.len(),
            1 + 5,
            "one paging entry and the last five makes"
        );
        assert_eq!(options[0].label, "◀ Previous page");
        let middle = show(&Step::Make { page: 1 }, &catalog, &sources()).unwrap();
        assert_eq!(
            select_options(&middle).len(),
            22,
            "two paging entries and twenty makes"
        );
        assert!(
            select_options(&middle)
                .iter()
                .all(|option| option.value.starts_with("pick:")
                    || option.value.starts_with("prev:")
                    || option.value.starts_with("next:"))
        );
    }

    #[test]
    fn models_are_offered_only_when_an_enabled_site_knows_them() {
        let catalog = catalog();
        let view = show(
            &Step::Model {
                make: "make3".into(),
                page: 0,
            },
            &catalog,
            &[SourceKind::CarSensor],
        )
        .unwrap();
        let options = select_options(&view);
        assert_eq!(
            options[0].value, ANY_MODEL,
            "every model is the first choice"
        );
        let picks: Vec<&String> = options
            .iter()
            .skip(1)
            .filter(|option| option.value.starts_with("pick:"))
            .map(|option| &option.value)
            .collect();
        assert_eq!(picks.len(), PAGE_SIZE);
        assert!(
            picks.iter().all(|value| *value != "pick:model0"),
            "model 0 is only on Goo-net"
        );
        let all = models(&catalog, &[SourceKind::CarSensor], "make3").unwrap();
        assert!(!all.iter().any(|model| model.id == "model7"));
    }

    #[test]
    fn button_icons_are_emoji_and_not_text_symbols() {
        let step = Step::Confirm {
            make: "make3".into(),
            model: "model1".into(),
        };
        let view = show(&step, &catalog(), &sources()).unwrap();
        let rows = serde_json::to_value(&view.rows).unwrap();
        let icons: Vec<&str> = rows[0]["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|button| button["emoji"]["name"].as_str())
            .collect();
        assert_eq!(icons, ["🔔", "◀\u{fe0f}", "✖\u{fe0f}"]);
    }

    #[test]
    fn a_page_past_the_end_falls_back_to_the_last_page() {
        let catalog = catalog();
        let view = show(&Step::Make { page: 99 }, &catalog, &sources()).unwrap();
        assert!(view.content.contains("page 3 of 3"), "{}", view.content);
    }

    #[test]
    fn choices_move_the_flow_forward_and_paging_stays_on_the_step() {
        let catalog = catalog();
        let sources = sources();
        assert_eq!(
            select(&Step::Make { page: 0 }, "pick:make4", &catalog, &sources),
            Move::Show(Step::Model {
                make: "make4".into(),
                page: 0
            })
        );
        assert_eq!(
            select(
                &Step::Model {
                    make: "make4".into(),
                    page: 0
                },
                "next:1",
                &catalog,
                &sources
            ),
            Move::Show(Step::Model {
                make: "make4".into(),
                page: 1
            })
        );
        assert_eq!(
            select(
                &Step::Model {
                    make: "make4".into(),
                    page: 1
                },
                "pick:model42",
                &catalog,
                &sources
            ),
            Move::Show(Step::Confirm {
                make: "make4".into(),
                model: "model42".into()
            })
        );
        assert_eq!(
            select(
                &Step::Model {
                    make: "make4".into(),
                    page: 0
                },
                ANY_MODEL,
                &catalog,
                &sources
            ),
            Move::Show(Step::Confirm {
                make: "make4".into(),
                model: ANY_MODEL.into()
            })
        );
        // Choices that do not belong to the screen start the flow over.
        assert_eq!(
            select(
                &Step::Make { page: 0 },
                "pick:nosuchmake",
                &catalog,
                &sources
            ),
            Move::Restart
        );
        assert_eq!(
            select(
                &Step::Model {
                    make: "make4".into(),
                    page: 0
                },
                "pick:model7",
                &catalog,
                &[SourceKind::CarSensor]
            ),
            Move::Restart
        );
        assert_eq!(
            select(&Step::Make { page: 0 }, "anything", &catalog, &sources),
            Move::Restart
        );
    }

    #[test]
    fn the_summary_names_the_sites_and_its_buttons_are_understood() {
        let catalog = catalog();
        let view = show(
            &Step::Confirm {
                make: "make4".into(),
                model: "model2".into(),
            },
            &catalog,
            &sources(),
        )
        .unwrap();
        assert!(
            view.content.contains("New watch: Make 04 Make4 Model 02"),
            "{}",
            view.content
        );
        assert!(
            view.content
                .contains("Checked on: Goo-net Exchange, CARSENSOR."),
            "{}",
            view.content
        );
        let only_goo_net = show(
            &Step::Confirm {
                make: "make4".into(),
                model: "model7".into(),
            },
            &catalog,
            &sources(),
        )
        .unwrap();
        assert!(
            only_goo_net
                .content
                .contains("Checked on: Goo-net Exchange."),
            "{}",
            only_goo_net.content
        );
        let every = show(
            &Step::Confirm {
                make: "make4".into(),
                model: ANY_MODEL.into(),
            },
            &catalog,
            &sources(),
        )
        .unwrap();
        assert!(
            every.content.contains("All Make 04 models"),
            "{}",
            every.content
        );
        assert_eq!(every.rows.len(), 1, "the summary has only the button row");

        let step = Step::Confirm {
            make: "make4".into(),
            model: "model2".into(),
        };
        assert_eq!(
            press(&Button::Create.id(&step)),
            Move::Create {
                make: "make4".into(),
                model: "model2".into()
            }
        );
        assert_eq!(
            press(&Button::Back.id(&step)),
            Move::Show(Step::Model {
                make: "make4".into(),
                page: 0
            })
        );
        assert_eq!(press(&Button::Cancel.id(&step)), Move::Cancel);
        assert_eq!(
            press(&format!("{PREFIX}create:make4:{ANY_MODEL}")),
            Move::Create {
                make: "make4".into(),
                model: ANY_MODEL.into()
            }
        );
        assert_eq!(
            press("watch:create"),
            Move::Restart,
            "create needs a make and model"
        );
    }

    #[test]
    fn the_flow_explains_when_nothing_can_be_watched() {
        let catalog = catalog();
        assert_eq!(
            show(&Step::Make { page: 0 }, &catalog, &[]).err(),
            Some(Problem::NoSources)
        );
        assert_eq!(
            show(
                &Step::Model {
                    make: "nosuch".into(),
                    page: 0
                },
                &catalog,
                &sources()
            )
            .err(),
            Some(Problem::UnknownModel)
        );
        assert_eq!(
            show(
                &Step::Confirm {
                    make: "make4".into(),
                    model: "nosuch".into()
                },
                &catalog,
                &sources()
            )
            .err(),
            Some(Problem::UnknownModel)
        );
        assert!(Problem::NoSources.to_string().contains("config.toml"));
    }

    /// The label and value of every option in the view's dropdown.
    struct OptionView {
        label: String,
        value: String,
    }

    fn select_options(view: &View) -> Vec<OptionView> {
        let Some(CreateActionRow::SelectMenu(menu)) = view.rows.first() else {
            panic!("the view starts with a dropdown");
        };
        let json = serde_json::to_value(menu).expect("serialises");
        json["options"]
            .as_array()
            .expect("string select options")
            .iter()
            .map(|option| OptionView {
                label: option["label"].as_str().expect("label").to_string(),
                value: option["value"].as_str().expect("value").to_string(),
            })
            .collect()
    }
}
