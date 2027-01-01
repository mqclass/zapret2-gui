//! Shared by speed sampling and the node check. Player lookup and the fallback
//! order are adapted from kumaxim's PR #37 (f7ad101, 7ace49d). Never persist
//! or log player responses, signed URLs, or errors that could contain a URL.
use super::youtube_probe::{media_host, watch_sources, WatchSources};
use reqwest::{Client, StatusCode, Url};
use std::{
    collections::HashSet,
    future::Future,
    time::{Duration, Instant},
};

const PLAYER: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const VERSION: &str = "20.10.38";
const MAX_BODY: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Player,
    Page,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Missing {
    Unavailable,
    Adaptive,
    RateLimited,
}

fn player_sources(body: &[u8]) -> Option<WatchSources> {
    let data = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    if data
        .pointer("/playabilityStatus/status")
        .is_some_and(|v| v != "OK")
    {
        return None;
    }
    let streams = data.get("streamingData")?;
    let mut seen = HashSet::new();
    let mut urls = vec![];
    for key in ["adaptiveFormats", "formats"] {
        let Some(formats) = streams.get(key).and_then(|v| v.as_array()) else {
            continue;
        };
        for format in formats {
            // A cipher or an adaptive manifest cannot be used as a range URL.
            let Some(raw) = format.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            if raw.len() > 4096 || !seen.insert(raw) {
                continue;
            }
            let Ok(url) = Url::parse(raw) else { continue };
            if media_host(&url).is_some() {
                urls.push(raw.to_owned());
            }
        }
    }
    Some(WatchSources {
        urls,
        adaptive: streams
            .get("serverAbrStreamingUrl")
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.is_empty()),
    })
}

// Reject oversized replies even if the server omits Content-Length or uses chunked encoding.
pub(super) async fn bounded_body(
    mut response: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>, Missing> {
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(Missing::Unavailable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Missing::Unavailable)? {
        if chunk.len() > cap - body.len() {
            return Err(Missing::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn load(client: &Client, id: &str, source: Source) -> Result<WatchSources, Missing> {
    let request = match source {
        Source::Player => client
            .post(PLAYER)
            .header("Content-Type", "application/json")
            .header(
                "User-Agent",
                format!("com.google.android.youtube/{VERSION} (Linux; U; Android 11) gzip"),
            )
            .body(
                serde_json::json!({
                    "context": {"client": {"clientName":"ANDROID", "clientVersion":VERSION,
                        "androidSdkVersion":30, "hl":"ru", "gl":"RU"}},
                    "videoId":id,
                })
                .to_string(),
            ),
        Source::Page => client
            .get(format!("https://www.youtube.com/watch?v={id}"))
            .header("Accept-Language", "ru-RU,ru;q=0.9,en;q=0.8"),
    };
    let response = request.send().await.map_err(|_| Missing::Unavailable)?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(Missing::RateLimited);
    }
    if response.status() != StatusCode::OK || response.url().host_str() != Some("www.youtube.com") {
        return Err(Missing::Unavailable);
    }
    let body = bounded_body(response, MAX_BODY).await?;
    match source {
        Source::Player => player_sources(&body).ok_or(Missing::Unavailable),
        Source::Page => Ok(watch_sources(&String::from_utf8_lossy(&body))),
    }
}

// Only the caller knows what counts: the speed check needs a video format,
// while the node check has a narrower hostname allowlist for hosts entries.
async fn select<'a, T, F: Future<Output = Result<WatchSources, Missing>>>(
    ids: &[&'a str],
    deadline: Instant,
    fetch: impl Fn(&'a str, Source) -> F,
    pick: impl Fn(&[String]) -> Option<T>,
) -> Result<T, Missing> {
    let mut reason = Missing::Unavailable;
    for &id in ids {
        for source in [Source::Player, Source::Page] {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(reason);
            }
            // Reserve time for the page even if the player API hangs.
            let budget = match source {
                Source::Player => (left / 2).min(Duration::from_secs(5)),
                Source::Page => left.min(Duration::from_secs(7)),
            };
            match tokio::time::timeout(budget, fetch(id, source)).await {
                Ok(Ok(found)) => {
                    if Instant::now() >= deadline {
                        return Err(reason);
                    }
                    if let Some(value) = pick(&found.urls) {
                        return Ok(value);
                    }
                    if found.adaptive {
                        reason = Missing::Adaptive;
                    }
                }
                Ok(Err(Missing::RateLimited)) => return Err(Missing::RateLimited),
                _ => continue,
            }
        }
    }
    Err(reason)
}

pub(super) async fn find<T>(
    client: &Client,
    ids: &[&str],
    deadline: Instant,
    pick: impl Fn(&[String]) -> Option<T>,
) -> Result<T, Missing> {
    select(ids, deadline, |id, source| load(client, id, source), pick).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[tokio::test]
    async fn cap_applies_with_and_without_a_declared_length() {
        for size in [8, 9] {
            let response = |body| reqwest::Response::from(tauri::http::Response::new(body));
            let data = || response(reqwest::Body::from(vec![1; size]));
            let streamed = response(reqwest::Body::wrap_stream(data().bytes_stream()));
            assert_eq!(streamed.content_length(), None);
            for reply in [data(), streamed] {
                assert_eq!(bounded_body(reply, 8).await.is_ok(), size == 8);
            }
        }
    }

    #[test]
    fn parser_retains_only_direct_media_and_deduplicates_both_arrays() {
        let direct =
            "https://rr1---sn-test.googlevideo.com/videoplayback?mime=video%2Fmp4&sig=private";
        let body = serde_json::json!({"streamingData": {
            "adaptiveFormats":[{"url":direct},{"signatureCipher":direct},{"url":"https://other.example/videoplayback"}],
            "formats":[{"url":direct},{"url":"https://rr1---sn-test.googlevideo.com/initplayback"}],
            "serverAbrStreamingUrl":"opaque"
        }});
        let result = player_sources(body.to_string().as_bytes()).unwrap();
        assert_eq!(result.urls, [direct]);
        assert!(result.adaptive);
        assert!(player_sources(b"<html>").is_none());
        assert!(
            player_sources(br#"{"playabilityStatus":{"status":"ERROR"},"streamingData":{}}"#)
                .is_none()
        );
    }

    #[tokio::test]
    async fn skips_unusable_sources_and_stops_on_first_accepted_sample() {
        let calls = RefCell::new(Vec::new());
        let found = select(
            &["first", "second"],
            Instant::now() + Duration::from_secs(1),
            |id, source| {
                calls.borrow_mut().push((id, source));
                let urls = if id == "second" {
                    vec!["video".into()]
                } else {
                    vec!["audio".into()]
                };
                std::future::ready(Ok(WatchSources {
                    urls,
                    adaptive: true,
                }))
            },
            |urls| urls.iter().find(|v| *v == "video").cloned(),
        )
        .await;
        assert_eq!(found.as_deref(), Ok("video"));
        assert_eq!(
            *calls.borrow(),
            [
                ("first", Source::Player),
                ("first", Source::Page),
                ("second", Source::Player)
            ]
        );
    }

    #[tokio::test]
    async fn stalled_player_leaves_time_for_page_and_cancellation_drops_lookup() {
        let calls = RefCell::new(Vec::new());
        let fetch = |_, source| {
            calls.borrow_mut().push(source);
            async move {
                if source == Source::Player {
                    std::future::pending::<()>().await;
                }
                Ok(WatchSources {
                    urls: vec!["video".into()],
                    adaptive: false,
                })
            }
        };
        let deadline = || Instant::now() + Duration::from_millis(500);
        let pick = |urls: &[String]| urls.first().cloned();
        let cancelled = tokio::time::timeout(
            Duration::from_millis(10),
            select(&["id"], deadline(), fetch, pick),
        )
        .await;
        assert!(cancelled.is_err());
        assert_eq!(*calls.borrow(), [Source::Player]);
        assert_eq!(
            select(&["id"], deadline(), fetch, pick).await.as_deref(),
            Ok("video")
        );
        assert_eq!(
            *calls.borrow(),
            [Source::Player, Source::Player, Source::Page]
        );
    }

    #[tokio::test]
    async fn adaptive_player_and_failed_page_do_not_fabricate_a_node() {
        use super::super::youtube_probe::unique_node_urls;
        let player = br#"{"streamingData":{"serverAbrStreamingUrl":"https://rr1---sn-test.googlevideo.com/videoplayback?opaque=1"}}"#;
        for (page_error, expected, attempts) in [
            (Missing::Unavailable, Missing::Adaptive, 4),
            (Missing::RateLimited, Missing::RateLimited, 2),
        ] {
            let calls = RefCell::new(Vec::new());
            let result = select(
                &["first", "second"],
                Instant::now() + Duration::from_secs(1),
                |id, source| {
                    calls.borrow_mut().push((id, source));
                    std::future::ready(match (id, source) {
                        ("first", Source::Player) => Ok(player_sources(player).unwrap()),
                        _ => Err(page_error),
                    })
                },
                |urls| unique_node_urls(urls).into_iter().next(),
            )
            .await;
            assert_eq!(result, Err(expected));
            assert_eq!(calls.borrow().len(), attempts);
        }
    }

    #[tokio::test]
    async fn expired_budget_and_rate_limit_stop_the_chain() {
        let calls = std::cell::Cell::new(0);
        let fetch = |_, _| {
            calls.set(calls.get() + 1);
            std::future::ready(Err(Missing::RateLimited))
        };
        assert_eq!(
            select(&["a"], Instant::now(), fetch, |_| Some(())).await,
            Err(Missing::Unavailable)
        );
        assert_eq!(calls.get(), 0);
        assert_eq!(
            select(
                &["a", "b"],
                Instant::now() + Duration::from_secs(1),
                fetch,
                |_| Some(())
            )
            .await,
            Err(Missing::RateLimited)
        );
        assert_eq!(calls.get(), 1);
    }
}
