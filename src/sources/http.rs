//! The HTTP client every adapter shares. It keeps the bot polite on its own:
//! requests to a site are spaced out, failures are retried a couple of times
//! with backoff, and each site's robots.txt is fetched once a day.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;
use url::Url;

use super::robots::{Robots, RobotsVerdict};

/// How many attempts a single page fetch gets.
const ATTEMPTS: u8 = 3;
/// The largest `Retry-After` the bot will wait for before giving up.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// How long a robots.txt file is remembered.
const ROBOTS_TTL: Duration = Duration::from_secs(24 * 3600);

/// A page as fetched from a site.
#[derive(Debug, Clone)]
pub struct Page {
    pub status: u16,
    /// The address the response came from (after redirects).
    pub url: Url,
    pub text: String,
}

impl Page {
    /// Whether the server delivered content.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.status == 200
    }
}

/// Why a page could not be fetched.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("could not build the HTTP client: {0}")]
    Client(String),
    #[error("network error while fetching {url}: {message}")]
    Transport { url: String, message: String },
    #[error("{url} answered HTTP {status} each of {attempts} attempts")]
    Status {
        url: String,
        status: u16,
        attempts: u8,
    },
}

struct RobotsCache {
    fetched_at: Instant,
    /// `None` means the site has no robots.txt file (or it could not be read),
    /// which leaves everything allowed.
    robots: Option<Robots>,
}

/// A rate-limited web client bound to one user agent.
pub struct Fetcher {
    client: reqwest::Client,
    user_agent: String,
    spacing: Duration,
    /// Per host: when the last request was actually sent to it.
    last_sent: Mutex<HashMap<String, Arc<Mutex<Option<Instant>>>>>,
    robots: Mutex<HashMap<String, Arc<RobotsCache>>>,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher")
            .field("user_agent", &self.user_agent)
            .field("spacing", &self.spacing)
            .finish()
    }
}

impl Fetcher {
    /// Creates a client that sends `user_agent` on every request and keeps at
    /// least `spacing` between two requests to the same site.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be built (almost always a
    /// bad user-agent string).
    pub fn new(user_agent: &str, spacing: Duration) -> Result<Self, FetchError> {
        let client = reqwest::Client::builder()
            .user_agent(user_agent)
            .timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| FetchError::Client(err.to_string()))?;
        Ok(Self::with_client(client, user_agent, spacing))
    }

    /// Wraps an existing HTTP client, for tests and custom TLS settings.
    #[must_use]
    pub fn with_client(client: reqwest::Client, user_agent: &str, spacing: Duration) -> Self {
        Self {
            client,
            user_agent: user_agent.to_string(),
            spacing,
            last_sent: Mutex::new(HashMap::new()),
            robots: Mutex::new(HashMap::new()),
        }
    }

    /// The user agent this client sends, for logs.
    #[must_use]
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    /// Waits until the site is due another request. The wait is tracked per
    /// host, and only a request that is really sent counts, so a cancelled
    /// request does not delay the next one.
    async fn pace(&self, host: &str) {
        let gate = {
            let mut gates = self.last_sent.lock().await;
            gates.entry(host.to_string()).or_default().clone()
        };
        let mut last = gate.lock().await;
        if let Some(next) = last.map(|last| last + self.spacing) {
            let wait = next.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
    }
    fn backoff(attempt: u8, retry_after: Option<Duration>) -> Duration {
        if let Some(delay) = retry_after.filter(|delay| *delay <= MAX_RETRY_AFTER) {
            return delay;
        }
        let base = Duration::from_secs(2 << attempt.saturating_sub(1));
        base + Duration::from_millis(fastrand::u32(0..1000) as u64)
    }

    fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
        headers
            .get(reqwest::header::RETRY_AFTER)?
            .to_str()
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
            .map(Duration::from_secs)
    }

    fn retriable(status: u16) -> bool {
        status == 429 || (500..600).contains(&status)
    }

    /// Fetches a page, spacing requests to its host and retrying transient
    /// failures. HTTP error statuses are not retried into an error: the page
    /// is returned with its status so adapters can tell a block from a
    /// changed layout.
    ///
    /// # Errors
    ///
    /// Returns an error when the network fails or the site keeps answering
    /// 429/5xx after the retries.
    pub async fn get(&self, url: &Url) -> Result<Page, FetchError> {
        self.pace(&host_key(url)).await;
        self.get_now(url).await
    }

    async fn get_now(&self, url: &Url) -> Result<Page, FetchError> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            match self.client.get(url.clone()).send().await {
                Err(err) if attempts < ATTEMPTS => {
                    tracing::warn!(url = %url, error = %err, "request failed, retrying");
                    tokio::time::sleep(Self::backoff(attempts, None)).await;
                }
                Err(err) => {
                    return Err(FetchError::Transport {
                        url: url.to_string(),
                        message: err.to_string(),
                    });
                }
                Ok(response) => {
                    let status = response.status().as_u16();
                    let retry_after = Self::retry_after(response.headers());
                    if Self::retriable(status) && attempts < ATTEMPTS {
                        tracing::warn!(url = %url, status, "server is busy, retrying");
                        tokio::time::sleep(Self::backoff(attempts, retry_after)).await;
                        continue;
                    }
                    let final_url = response.url().clone();
                    let text = match response.text().await {
                        Ok(text) => text,
                        Err(err) if attempts < ATTEMPTS => {
                            tracing::warn!(url = %url, error = %err, "the connection broke off, retrying");
                            tokio::time::sleep(Self::backoff(attempts, None)).await;
                            continue;
                        }
                        Err(err) => {
                            return Err(FetchError::Transport {
                                url: url.to_string(),
                                message: err.to_string(),
                            });
                        }
                    };
                    if Self::retriable(status) {
                        return Err(FetchError::Status {
                            url: url.to_string(),
                            status,
                            attempts,
                        });
                    }
                    return Ok(Page {
                        status,
                        url: final_url,
                        text,
                    });
                }
            }
        }
    }

    /// Reads the site's robots.txt (at most once a day) and decides whether
    /// the URL may be fetched. A site without a readable robots.txt allows
    /// everything.
    ///
    /// # Errors
    ///
    /// Returns an error when robots.txt cannot be fetched at all.
    pub async fn robots_verdict(&self, url: &Url) -> Result<RobotsVerdict, FetchError> {
        let host = host_key(url);
        let cached = {
            let cache = self.robots.lock().await;
            cache
                .get(&host)
                .filter(|entry| entry.fetched_at.elapsed() < ROBOTS_TTL)
                .cloned()
        };
        let entry = match cached {
            Some(entry) => entry,
            None => {
                let robots_url = robots_url(url);
                let robots = match self.get(&robots_url).await {
                    Ok(page) if page.is_ok() => Some(Robots::parse(&page.text, &self.user_agent)),
                    Ok(_) => None,
                    Err(err) => {
                        tracing::warn!(url = %robots_url, error = %err, "could not read robots.txt; treating as empty");
                        None
                    }
                };
                let entry = Arc::new(RobotsCache {
                    fetched_at: Instant::now(),
                    robots,
                });
                self.robots.lock().await.insert(host.clone(), entry.clone());
                entry
            }
        };
        Ok(entry
            .robots
            .as_ref()
            .map_or(RobotsVerdict::Allowed, |robots| robots.check(url)))
    }
}

fn host_key(url: &Url) -> String {
    format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""))
}

fn robots_url(url: &Url) -> Url {
    url.join("/robots.txt")
        .expect("every page URL has a robots.txt sibling")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn url(server: &MockServer, path: &str) -> Url {
        format!("{}{path}", server.uri())
            .parse()
            .expect("valid url")
    }
    #[tokio::test(start_paused = true)]
    async fn pages_are_returned_with_their_status_and_final_url() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/page"))
            .respond_with(ResponseTemplate::new(200).set_body_string("hello"))
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let url = url(&server, "/page");
        let page = fetcher.get(&url).await.expect("fetch");
        assert!(page.is_ok());
        assert_eq!(page.text, "hello");
    }

    #[tokio::test(start_paused = true)]
    async fn transient_failures_are_retried_then_reported() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/busy"))
            .respond_with(ResponseTemplate::new(503))
            .expect(3)
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let url = url(&server, "/busy");
        let err = fetcher.get(&url).await.expect_err("gives up");
        assert!(
            matches!(
                err,
                FetchError::Status {
                    status: 503,
                    attempts: 3,
                    ..
                }
            ),
            "{err:?}"
        );
        server.verify().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_recovers_is_returned() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "1"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .expect(1)
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let url = url(&server, "/flaky");
        let page = fetcher.get(&url).await.expect("recovers");
        assert_eq!(page.text, "ok");
    }

    #[tokio::test]
    async fn a_connection_that_breaks_off_is_retried() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a local port");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            // The first answer promises more than it delivers.
            for body in ["hel", "hello"] {
                let (mut stream, _) = listener.accept().await.expect("a request");
                let _ = stream.read(&mut [0; 1024]).await;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n{body}"
                );
                stream.write_all(answer.as_bytes()).await.expect("answer");
            }
        });
        let fetcher = Fetcher::with_client(
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("client"),
            "radar-test/1",
            Duration::ZERO,
        );
        let url = format!("http://{address}/page").parse().expect("url");
        assert_eq!(fetcher.get(&url).await.expect("recovers").text, "hello");
    }

    #[tokio::test(start_paused = true)]
    async fn client_errors_are_returned_without_retrying() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/missing"))
            .respond_with(ResponseTemplate::new(404).set_body_string("not here"))
            .expect(1)
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let url = url(&server, "/missing");
        let page = fetcher.get(&url).await.expect("no retry on 404");
        assert_eq!(page.status, 404);
        assert_eq!(page.text, "not here");
    }

    #[tokio::test(start_paused = true)]
    async fn robots_txt_is_read_once_and_applied() {
        let server = MockServer::start().await;
        let robots = "User-agent: *\nDisallow: /private\n";
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(robots))
            .expect(1)
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let private = url(&server, "/private/x");
        let public = url(&server, "/public/x");
        assert_eq!(
            fetcher.robots_verdict(&private).await.expect("verdict"),
            RobotsVerdict::Disallowed {
                rule: "/private".into()
            }
        );
        assert_eq!(
            fetcher.robots_verdict(&public).await.expect("verdict"),
            RobotsVerdict::Allowed
        );
        server.verify().await;
    }

    #[tokio::test(start_paused = true)]
    async fn sites_without_robots_txt_allow_everything() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let fetcher = Fetcher::with_client(
            reqwest::Client::new(),
            "radar-test/1",
            Duration::from_secs(0),
        );
        let url = url(&server, "/anything");
        assert_eq!(
            fetcher.robots_verdict(&url).await.expect("verdict"),
            RobotsVerdict::Allowed
        );
    }

    #[tokio::test]
    async fn requests_to_the_same_host_are_spaced() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let spacing = Duration::from_millis(80);
        let fetcher = Fetcher::with_client(reqwest::Client::new(), "radar-test/1", spacing);
        let url = url(&server, "/a");

        let start = std::time::Instant::now();
        let first = fetcher.get(&url).await.expect("first");
        assert!(first.is_ok());
        assert!(
            start.elapsed() < spacing,
            "the first request goes out at once"
        );

        // Each further request waits for the spacing to pass since the previous one was sent.
        let mut sent = Vec::new();
        for _ in 0..3 {
            fetcher.get(&url).await.expect("request");
            sent.push(start.elapsed());
        }
        assert!(sent[0] >= spacing, "{sent:?}");
        assert!(sent[1] >= sent[0] + spacing, "{sent:?}");
        assert!(sent[2] >= sent[1] + spacing, "{sent:?}");
    }
    #[test]
    fn the_user_agent_is_kept_for_logs() {
        let fetcher = Fetcher::new("radar/1", Duration::from_secs(1)).expect("client");
        assert_eq!(fetcher.user_agent(), "radar/1");
    }
}
