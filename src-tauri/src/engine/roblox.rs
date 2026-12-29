//! Opt-in public HTTPS checks. No account, game packets, settings or filesystem.
use serde::{Deserialize, Serialize};
use std::{future::Future, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RobloxCheckStatus {
    Received,
    RateLimited,
    Redirect,
    HttpError,
    TooLarge,
    UnexpectedContent,
    Timeout,
    NetworkError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobloxAttempt {
    pub status: RobloxCheckStatus,
    pub http_status: Option<u16>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobloxEndpointResult {
    pub id: String,
    pub attempts: Vec<RobloxAttempt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobloxReport {
    pub schema_version: u16,
    pub scope: String,
    pub checked_at: u64,
    pub stopped_on_rate_limit: bool,
    pub game_udp: String,
    pub login: String,
    pub fps: String,
    pub endpoints: Vec<RobloxEndpointResult>,
}

#[derive(Clone, Copy)]
struct Endpoint {
    id: &'static str,
    url: &'static str,
    content_type: &'static str,
    limit: usize,
}

const ENDPOINTS: [Endpoint; 3] = [
    Endpoint { id: "site", url: "https://www.roblox.com/", content_type: "text/html", limit: 96 * 1024 },
    Endpoint { id: "client", url: "https://clientsettingscdn.roblox.com/v2/client-version/WindowsPlayer/channel/LIVE", content_type: "application/json", limit: 4096 },
    Endpoint { id: "cdn", url: "https://setup.rbxcdn.com/version", content_type: "text/plain", limit: 256 },
];
static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST_CHECK: parking_lot::Mutex<Option<Instant>> = parking_lot::Mutex::new(None);

fn valid_version(value: &str) -> bool {
    value.strip_prefix("version-").is_some_and(|value| value.len() == 16 && value.bytes().all(|b| b.is_ascii_hexdigit()))
}

// A tiny attribute reader for bounded HTML metadata. Require quoted values;
// do not treat a marker inside a script or another attribute as a site shell.
fn attribute<'a>(mut tag: &'a str, wanted: &str) -> Option<&'a str> {
    while !tag.is_empty() {
        tag = tag.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        let end = tag.find(|c: char| c.is_ascii_whitespace() || c == '=').unwrap_or(tag.len());
        let name = &tag[..end];
        tag = tag[end..].trim_start();
        if !tag.starts_with('=') { continue; }
        tag = tag[1..].trim_start();
        let quote = tag.chars().next()?;
        if quote != '\'' && quote != '"' { return None; }
        tag = &tag[1..];
        let end = tag.find(quote)?;
        let value = &tag[..end];
        tag = &tag[end + 1..];
        if name == wanted { return Some(value); }
    }
    None
}

fn valid_body(id: &str, body: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else { return false; };
    match id {
        "site" => {
            let lower = text.to_ascii_lowercase();
            let title = lower.split_once("<title>").and_then(|(_, value)| value.split_once("</title>")).map(|(value, _)| value).unwrap_or("");
            let wall = ["captcha", "access denied", "verify", "just a moment"].iter().any(|word| title.contains(word));
            let tags: Vec<_> = lower.split("<meta").skip(1).filter_map(|part| part.split_once('>').map(|(tag, _)| tag)).collect();
            title.contains("roblox") && !wall
                && tags.iter().any(|tag| attribute(tag, "data-internal-page-name").is_some_and(|value| !value.is_empty()))
                && tags.iter().any(|tag| attribute(tag, "property") == Some("og:site_name") && attribute(tag, "content") == Some("roblox"))
        }
        "client" => {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else { return false; };
            let version = value["version"].as_str().unwrap_or("");
            let parts: Vec<_> = version.split('.').collect();
            (3..=5).contains(&parts.len()) && parts.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                && value["clientVersionUpload"].as_str().is_some_and(valid_version)
        }
        "cdn" => valid_version(text.trim()),
        _ => false,
    }
}

async fn response_status(mut response: reqwest::Response, endpoint: Endpoint) -> Result<RobloxCheckStatus, reqwest::Error> {
    use RobloxCheckStatus::*;
    match response.status().as_u16() {
        429 => return Ok(RateLimited),
        300..=399 => return Ok(Redirect),
        200 => (),
        _ => return Ok(HttpError),
    }
    let content_type = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("")
        .split(';').next().unwrap_or("").trim();
    if !content_type.eq_ignore_ascii_case(endpoint.content_type) { return Ok(UnexpectedContent); }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let remaining = endpoint.limit - body.len();
        if chunk.len() > remaining && endpoint.id != "site" { return Ok(TooLarge); }
        body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if endpoint.id == "site" && body.len() == endpoint.limit { break; }
    }
    Ok(if valid_body(endpoint.id, &body) { Received } else { UnexpectedContent })
}

async fn measure(client: &reqwest::Client, endpoint: Endpoint, url: &str, budget: Duration) -> RobloxAttempt {
    let start = Instant::now();
    let mut http_status = None;
    let result = tokio::time::timeout(budget, async {
        let response = client.get(url).header(reqwest::header::ACCEPT, endpoint.content_type).send().await?;
        http_status = Some(response.status().as_u16());
        response_status(response, endpoint).await
    }).await;
    let status = match result {
        Ok(Ok(status)) => status,
        Ok(Err(error)) if error.is_timeout() => RobloxCheckStatus::Timeout,
        Err(_) => RobloxCheckStatus::Timeout,
        Ok(Err(_)) => RobloxCheckStatus::NetworkError,
    };
    RobloxAttempt { status, http_status, elapsed_ms: start.elapsed().as_millis() as u64 }
}

async fn collect<F, Fut>(mut measure: F) -> RobloxReport
where F: FnMut(usize) -> Fut, Fut: Future<Output = RobloxAttempt> {
    let mut endpoints: Vec<_> = ENDPOINTS.iter().map(|endpoint| RobloxEndpointResult { id: endpoint.id.into(), attempts: Vec::new() }).collect();
    let mut stopped_on_rate_limit = false;
    for (index, endpoint) in endpoints.iter_mut().enumerate() {
        for _ in 0..2 {
            let attempt = measure(index).await;
            stopped_on_rate_limit = attempt.status == RobloxCheckStatus::RateLimited;
            endpoint.attempts.push(attempt);
            if stopped_on_rate_limit { break; }
        }
        if stopped_on_rate_limit { break; }
    }
    RobloxReport {
        schema_version: 1, scope: "public_https_only".into(),
        checked_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        stopped_on_rate_limit, game_udp: "not_tested".into(), login: "not_tested".into(), fps: "not_tested".into(), endpoints,
    }
}

pub async fn check() -> Result<RobloxReport, String> {
    let _guard = RUNNING.try_lock().map_err(|_| "PROBE_BUSY")?;
    if LAST_CHECK.lock().is_some_and(|last| last.elapsed() < Duration::from_secs(30)) { return Err("ROBLOX_COOLDOWN".into()); }
    *LAST_CHECK.lock() = Some(Instant::now());
    let client = reqwest::Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4)).timeout(Duration::from_secs(8)).pool_max_idle_per_host(0)
        .build().map_err(|_| "ROBLOX_UNAVAILABLE")?;
    let report = collect(|index| measure(&client, ENDPOINTS[index], ENDPOINTS[index].url, Duration::from_secs(8))).await;
    *LAST_CHECK.lock() = Some(Instant::now());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HTML: &str = "<!doctype html><title>Roblox: Play</title><meta property=\"og:site_name\" content=\"Roblox\"><meta name='page-meta' data-internal-page-name = 'Landing'><script>const captcha = true;</script>";

    #[test]
    fn validates_expected_content_and_rejects_walls_and_error_json() {
        assert!(valid_body("site", HTML.as_bytes()));
        for html in [HTML.replace("Roblox: Play", "Roblox: Verify you are human"), "<title>Roblox</title>".into(), "<title>Portal</title>".into()] {
            assert!(!valid_body("site", html.as_bytes()));
        }
        assert!(valid_body("client", br#"{"version":"0.751.0.7511608","clientVersionUpload":"version-dad5a61e875c45b3"}"#));
        for json in ["{}", "null", "[]", "{", r#"{"version":"0..1","clientVersionUpload":"version-dad5a61e875c45b3"}"#] {
            assert!(!valid_body("client", json.as_bytes()));
        }
        assert!(valid_body("cdn", b"version-6552be68b05d41a5\n"));
        for body in [b"version-123".as_slice(), b"<html>version-6552be68b05d41a5</html>", b"version-gg52be68b05d41a5", b"\xff"] { assert!(!valid_body("cdn", body)); }
    }

    #[tokio::test]
    async fn bounded_rounds_stop_on_rate_limit_and_never_claim_game_success() {
        for stop_at in [None, Some(1), Some(2), Some(3), Some(6)] {
            let mut count = 0;
            let report = collect(|_| {
                count += 1;
                std::future::ready(RobloxAttempt { status: if stop_at == Some(count) { RobloxCheckStatus::RateLimited } else { RobloxCheckStatus::Received }, http_status: Some(200), elapsed_ms: 1 })
            }).await;
            assert_eq!(count, stop_at.unwrap_or(6));
            assert_eq!(report.stopped_on_rate_limit, stop_at.is_some());
            assert_eq!(report.game_udp, "not_tested");
            assert_eq!(report.login, "not_tested");
            assert_eq!(report.fps, "not_tested");
            assert_eq!(report.scope, "public_https_only");
            assert_eq!(report.endpoints.len(), 3);
        }
    }

    async fn server_response(status: u16, content_type: &str, body: &str, delay: bool) -> RobloxAttempt {
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let response = format!("HTTP/1.1 {status} Test\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let task = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let _ = socket.read(&mut [0; 4096]).await;
            if delay { tokio::time::sleep(Duration::from_secs(1)).await; }
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let url = format!("http://{address}/");
        // Private test transport only. Production check() requires HTTPS and
        // accepts no URL or TLS override from the caller.
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let result = measure(&client, ENDPOINTS[2], &url, Duration::from_millis(500)).await;
        task.abort();
        let _ = task.await;
        result
    }

    #[tokio::test]
    async fn actual_http_reader_obeys_status_type_limit_and_deadline() {
        use RobloxCheckStatus::*;
        for (code, content_type, body, expected) in [
            (200, "text/plain", "version-6552be68b05d41a5", Received),
            (200, "text/html", "version-6552be68b05d41a5", UnexpectedContent),
            (200, "text/plain", "portal", UnexpectedContent),
            (302, "text/plain", "", Redirect),
            (403, "text/plain", "", HttpError),
            (429, "text/plain", "", RateLimited),
        ] { assert_eq!(server_response(code, content_type, body, false).await.status, expected); }
        assert_eq!(server_response(200, "text/plain", &"x".repeat(257), false).await.status, TooLarge);
        assert_eq!(server_response(200, "text/plain", "", true).await.status, Timeout);
    }

    #[tokio::test]
    #[ignore = "manual public HTTPS requests; no game UDP or settings changes"]
    async fn current_connection_read_only() {
        let report = check().await.unwrap();
        println!("ROBLOX_HTTPS_ONLY {}", serde_json::to_string(&report).unwrap());
        assert_eq!(report.game_udp, "not_tested");
    }
}
