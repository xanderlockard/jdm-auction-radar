//! A small robots.txt reader implementing the parts of RFC 9309 that matter
//! for a single crawler: user-agent groups, `Allow`/`Disallow`, the `*` and `$`
//! wildcards, longest-match precedence and query-string matching.

use regex_lite::Regex;
use url::Url;

/// Whether a crawler may fetch a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsVerdict {
    /// No rule forbids the URL.
    Allowed,
    /// A `Disallow` rule forbids the URL. The rule is included for logs.
    Disallowed { rule: String },
}

/// One `Allow` or `Disallow` rule, with its pattern compiled for matching.
#[derive(Debug)]
struct Rule {
    allow: bool,
    pattern: String,
    regex: Regex,
}

/// The rules that apply to one crawler, taken from a robots.txt file.
#[derive(Debug, Default)]
pub struct Robots {
    rules: Vec<Rule>,
}

impl Rule {
    fn new(allow: bool, pattern: &str) -> Self {
        let pattern = encoded(pattern);
        Self {
            allow,
            regex: compile_pattern(&pattern),
            pattern,
        }
    }
}

/// Writes a path the way addresses carry it: anything beyond ASCII as `%E3`,
/// with upper-case digits. Files and addresses use either form, so both sides
/// are brought to this one before they are compared.
fn encoded(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut bytes = path.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if !byte.is_ascii() {
            out.push_str(&format!("%{byte:02X}"));
            continue;
        }
        out.push(char::from(byte));
        if byte == b'%' {
            for _ in 0..2 {
                if let Some(digit) = bytes.next_if(u8::is_ascii_hexdigit) {
                    out.push(char::from(digit.to_ascii_uppercase()));
                }
            }
        }
    }
    out
}

/// Compiles a robots.txt path pattern (`*` matches any text, a trailing `$`
/// anchors the end) into a regular expression.
fn compile_pattern(pattern: &str) -> Regex {
    let anchored = pattern.ends_with('$');
    let body = if anchored {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    let mut expression = String::from("^");
    for ch in body.chars() {
        match ch {
            '*' => expression.push_str(".*"),
            other => {
                if other.is_alphanumeric() {
                    expression.push(other);
                } else {
                    expression.push('\\');
                    expression.push(other);
                }
            }
        }
    }
    if anchored {
        expression.push('$');
    }
    Regex::new(&expression).expect("a robots.txt pattern must always compile")
}

#[derive(Default)]
struct Group {
    agents: Vec<String>,
    rules: Vec<(bool, String)>,
}

impl Robots {
    /// Reads the rules for `user_agent` out of a robots.txt file. Groups whose
    /// agent name appears in the user-agent string win over `*`; the longest
    /// matching name wins, and groups with the same name are merged.
    #[must_use]
    pub fn parse(text: &str, user_agent: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut current = Group::default();
        let mut current_is_fresh = true;

        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((field, value)) = line.split_once(':') else {
                continue;
            };
            let field = field.trim().to_lowercase();
            let value = value.trim();
            match field.as_str() {
                "user-agent" => {
                    if !current_is_fresh {
                        groups.push(std::mem::take(&mut current));
                    }
                    current.agents.push(value.to_lowercase());
                    current_is_fresh = false;
                }
                "allow" if !current.agents.is_empty() => {
                    current.rules.push((true, value.to_string()));
                    current_is_fresh = false;
                }
                "disallow" if !current.agents.is_empty() => {
                    current.rules.push((false, value.to_string()));
                    current_is_fresh = false;
                }
                _ => {}
            }
        }
        groups.push(current);

        let agent = user_agent.to_lowercase();
        let mut best_length = 0usize;
        let mut selected: Vec<&Group> = Vec::new();
        let mut star: Vec<&Group> = Vec::new();
        for group in &groups {
            let mut longest_here = 0usize;
            let mut is_star = false;
            for name in &group.agents {
                if name == "*" {
                    is_star = true;
                } else if agent.contains(name.as_str()) {
                    longest_here = longest_here.max(name.len());
                }
            }
            if is_star {
                star.push(group);
            }
            if longest_here > 0 {
                if longest_here > best_length {
                    best_length = longest_here;
                    selected.clear();
                }
                if longest_here == best_length {
                    selected.push(group);
                }
            }
        }
        let chosen = if selected.is_empty() { star } else { selected };

        let rules = chosen
            .iter()
            .flat_map(|group| group.rules.iter())
            .filter(|(_, pattern)| !pattern.is_empty())
            .map(|(allow, pattern)| Rule::new(*allow, pattern))
            .collect();
        Self { rules }
    }

    /// Decides whether a URL may be fetched.
    #[must_use]
    pub fn check(&self, url: &Url) -> RobotsVerdict {
        let path = url.path();
        let target = match url.query() {
            Some(query) => format!("{path}?{query}"),
            None => path.to_string(),
        };
        let target = encoded(&target);

        let mut best: Option<&Rule> = None;
        for rule in &self.rules {
            if rule.regex.is_match(&target) {
                let better = match best {
                    None => true,
                    Some(current) if rule.pattern.len() > current.pattern.len() => true,
                    // A disallow and an allow of equal length: the allow wins.
                    Some(current) if rule.pattern.len() == current.pattern.len() => {
                        rule.allow && !current.allow
                    }
                    Some(_) => false,
                };
                if better {
                    best = Some(rule);
                }
            }
        }
        match best {
            Some(rule) if !rule.allow => RobotsVerdict::Disallowed {
                rule: rule.pattern.clone(),
            },
            _ => RobotsVerdict::Allowed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str, agent: &str, url: &str) -> RobotsVerdict {
        Robots::parse(text, agent).check(&Url::parse(url).expect("valid url"))
    }

    fn disallowed(text: &str, agent: &str, url: &str) -> String {
        match check(text, agent, url) {
            RobotsVerdict::Disallowed { rule } => rule,
            RobotsVerdict::Allowed => panic!("{url} should be disallowed"),
        }
    }

    #[test]
    fn an_empty_file_allows_everything() {
        assert_eq!(
            check("", "radar", "https://example.com/a"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn the_star_group_applies_to_unlisted_crawlers() {
        let text = "User-agent: *\nDisallow: /private/\n";
        assert_eq!(
            disallowed(text, "radar", "https://example.com/private/x"),
            "/private/"
        );
        assert_eq!(
            check(text, "radar", "https://example.com/private"),
            RobotsVerdict::Allowed
        );
        assert_eq!(
            check(text, "radar", "https://example.com/public"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn a_named_group_overrides_the_star_group() {
        let text = "User-agent: *\nDisallow: /\n\nUser-agent: radar\nAllow: /\n";
        assert_eq!(
            check(text, "jdm-radar/0.1", "https://example.com/anything"),
            RobotsVerdict::Allowed
        );
        disallowed(text, "other-bot", "https://example.com/anything");
    }

    #[test]
    fn the_longest_agent_match_wins_and_ties_merge() {
        let text = "User-agent: radar\nDisallow: /a\n\nUser-agent: radar\nDisallow: /b\nUser-agent: *\nDisallow: /\n";
        disallowed(text, "radar", "https://example.com/a");
        disallowed(text, "radar", "https://example.com/b");
        assert_eq!(
            check(text, "radar", "https://example.com/c"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn longest_rule_wins_and_allow_beats_disallow_on_a_tie() {
        let text = "User-agent: *\nDisallow: /p\nAllow: /p/my\nDisallow: /p/my\n";
        assert_eq!(
            check(text, "bot", "https://example.com/other"),
            RobotsVerdict::Allowed
        );
        disallowed(text, "bot", "https://example.com/p/x");
        assert_eq!(
            check(text, "bot", "https://example.com/p/my"),
            RobotsVerdict::Allowed
        );
        assert_eq!(
            check(text, "bot", "https://example.com/p/my/file"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn a_longer_disallow_beats_a_shorter_allow() {
        let text = "User-agent: *\nAllow: /\nDisallow: /private\n";
        assert_eq!(
            check(text, "bot", "https://example.com/public"),
            RobotsVerdict::Allowed
        );
        disallowed(text, "bot", "https://example.com/private/x");
    }

    #[test]
    fn rules_match_path_and_query_together() {
        // Examples from RFC 9309 section 2.2.2.
        let text = "User-agent: *\nDisallow: /foo/bar\nAllow: /foo/bar?baz=qux\n";
        assert_eq!(
            check(text, "bot", "https://example.com/foo/bar?baz=qux"),
            RobotsVerdict::Allowed
        );
        disallowed(text, "bot", "https://example.com/foo/bar?other=1");
        let text = "User-agent: *\nDisallow: /foo/bar?\n";
        disallowed(text, "bot", "https://example.com/foo/bar?baz=qux");
        assert_eq!(
            check(text, "bot", "https://example.com/foo/bar"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn wildcards_and_end_anchors_work() {
        // The rules Goo-net Exchange and CARSENSOR really publish.
        let text = "User-agent: *\nDisallow: /php/\nDisallow: /*/php/\nDisallow: /usedcar/search.php\nDisallow: /car/\nDisallow: *_ga*\n";
        disallowed(text, "bot", "https://example.com/php/search/summary.php");
        disallowed(text, "bot", "https://example.com/en/php/search/x");
        assert_eq!(
            check(text, "bot", "https://example.com/usedcars/TOYOTA/SUPRA/"),
            RobotsVerdict::Allowed
        );
        disallowed(
            text,
            "bot",
            "https://example.com/usedcar/search.php?KW=supra",
        );
        assert_eq!(
            check(
                text,
                "bot",
                "https://example.com/usedcar/bTO/s086/index.html?SORT=19"
            ),
            RobotsVerdict::Allowed
        );
        disallowed(text, "bot", "https://example.com/car/");
        disallowed(text, "bot", "https://example.com/car/x");
        assert_eq!(
            check(text, "bot", "https://example.com/car"),
            RobotsVerdict::Allowed
        );
        disallowed(text, "bot", "https://example.com/usedcars/x/?_ga=1");
        assert_eq!(
            check(text, "bot", "https://example.com/usedcars/x/"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn comments_case_and_bad_lines_are_tolerated() {
        let text =
            "# rules\nUSER-AGENT: *\nDisallow: /secret # hidden\nnot a rule\n\tAllow: /secret/ok\n";
        disallowed(text, "bot", "https://example.com/secret/x");
        assert_eq!(
            check(text, "bot", "https://example.com/secret/ok"),
            RobotsVerdict::Allowed
        );
    }

    #[test]
    fn rules_in_japanese_match_however_they_are_written() {
        for rule in [
            "/carsearch/スープラ",
            "/carsearch/%E3%82%B9%E3%83%BC%E3%83%97%E3%83%A9",
            "/carsearch/%e3%82%b9%e3%83%bc%e3%83%97%e3%83%a9",
        ] {
            let text = format!("User-agent: *\nDisallow: {rule}\n");
            disallowed(&text, "bot", "https://example.com/carsearch/スープラ?b=51");
            assert_eq!(
                check(&text, "bot", "https://example.com/carsearch/シルビア"),
                RobotsVerdict::Allowed
            );
        }
        assert_eq!(encoded("/100%/a%2fb"), "/100%/a%2Fb");
    }

    #[test]
    fn rules_before_any_user_agent_are_ignored() {
        let text = "Disallow: /\nUser-agent: *\nAllow: /\n";
        assert_eq!(
            check(text, "bot", "https://example.com/"),
            RobotsVerdict::Allowed
        );
    }
}
