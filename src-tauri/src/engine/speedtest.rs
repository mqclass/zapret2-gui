//! Read-only YouTube video sampling. Neither signed playback URLs nor HTTP
//! errors containing them may be returned over IPC, logged or persisted.
use super::youtube_probe::{
    media_host, media_redirects, media_type, BROWSER_UA, PROBE_RANGE_BYTES, THROTTLE_THRESHOLD_BPS,
};
use super::youtube_sources::{find, Missing};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const SAMPLE_VIDEO: &str = "aqz-KE-bpKQ"; // Blender Foundation: Big Buck Bunny
const QUICK_BYTES: u64 = 256 * 1024;
const MIN_RETRY_BUDGET: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoStatus {
    Received,
    Slow,
    Unavailable,
    Adaptive,
    Rejected,
    Unexpected,
    Unreachable,
    Interrupted,
    ConnectTimeout,
    ConnectFailed,
    ResponseTimeout,
    ReadTimeout,
    Truncated,
    RateLimited,
    Recovered,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeedtestResult {
    pub status: VideoStatus,
    pub host: Option<String>,
    pub http_status: Option<u16>,
    pub bytes_downloaded: u64,
    pub duration_ms: u64,
    pub speed_mbps: Option<f64>,
    /// Present only if a second request was actually attempted. Never expose
    /// the underlying error as reqwest may include the signed playback URL.
    #[serde(default)]
    pub first_failure: Option<VideoStatus>,
    #[serde(default)]
    pub first_attempt_ms: Option<u64>,
}

impl SpeedtestResult {
    fn empty(status: VideoStatus) -> Self {
        Self {
            status,
            host: None,
            http_status: None,
            bytes_downloaded: 0,
            duration_ms: 0,
            speed_mbps: None,
            first_failure: None,
            first_attempt_ms: None,
        }
    }

    fn finish(&mut self, start: Instant, target: u64, prefix: &[u8]) {
        self.duration_ms = start.elapsed().as_millis().max(1) as u64;
        // A good first chunk followed by a reset or stall isn't proof of a
        // working download. Keep the byte count, but never publish a speed.
        if prefix.len() >= 8 && !super::youtube_probe::media_prefix(prefix) {
            self.status = VideoStatus::Unexpected;
            return;
        }
        if self.bytes_downloaded < target {
            if !matches!(
                self.status,
                VideoStatus::ReadTimeout | VideoStatus::Truncated
            ) {
                self.status = VideoStatus::Interrupted;
            }
            return;
        }
        if prefix.len() < 8 {
            self.status = VideoStatus::Unexpected;
            return;
        }
        // Recovery is useful evidence, but a retry must never turn a flaky
        // profile into a verified winner or inflate the reported throughput.
        if self.first_failure.is_some() {
            self.status = VideoStatus::Recovered;
            return;
        }
        let bps = self.bytes_downloaded as f64 * 8000.0 / self.duration_ms as f64;
        self.speed_mbps = Some(bps / 1_000_000.0);
        self.status = if bps < THROTTLE_THRESHOLD_BPS {
            VideoStatus::Slow
        } else {
            VideoStatus::Received
        };
    }
}

fn video_url(urls: &[String]) -> Option<reqwest::Url> {
    // Prefer a video format over an audio format on the same CDN node.
    // Never modify the query string or attempt to derive missing signatures.
    urls.iter()
        .filter_map(|s| reqwest::Url::parse(s).ok())
        .filter(|url| media_host(url).is_some())
        .find(|url| {
            url.query_pairs()
                .any(|(k, v)| k == "mime" && v.starts_with("video/"))
        })
}

fn response_error(code: u16, mime: &str) -> Option<VideoStatus> {
    match code {
        429 => Some(VideoStatus::RateLimited),
        200 | 206 if matches!(mime, "video/mp4" | "video/webm") => None,
        200 | 206 => Some(VideoStatus::Unexpected),
        _ => Some(VideoStatus::Rejected),
    }
}

fn transport_failure(connect: bool, timeout: bool) -> VideoStatus {
    match (connect, timeout) {
        (true, true) => VideoStatus::ConnectTimeout,
        (true, false) => VideoStatus::ConnectFailed,
        (false, true) => VideoStatus::ResponseTimeout,
        (false, false) => VideoStatus::Unreachable,
    }
}

// Retry at most once, on the same URL, before receiving any HTTP response.
// Both requests and body reads spend the original measurement's budget.
async fn transfer<F: std::future::Future<Output = Result<reqwest::Response, VideoStatus>>>(
    mut result: SpeedtestResult,
    target: u64,
    deadline: Instant,
    mut send: impl FnMut(Duration) -> F,
) -> SpeedtestResult {
    let start = Instant::now();
    let mut response = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            result.status = VideoStatus::ResponseTimeout;
            result.duration_ms = start.elapsed().as_millis() as u64;
            return result;
        }
        let reply = tokio::time::timeout(left, send(left))
            .await
            .unwrap_or(Err(VideoStatus::ResponseTimeout));
        match reply {
            Ok(response) => break response,
            Err(reason) => {
                result.duration_ms = start.elapsed().as_millis().max(1) as u64;
                if result.first_failure.is_some()
                    || !matches!(
                        reason,
                        VideoStatus::ConnectTimeout
                            | VideoStatus::ConnectFailed
                            | VideoStatus::Unreachable
                    )
                    || deadline.saturating_duration_since(Instant::now()) < MIN_RETRY_BUDGET
                {
                    result.status = reason;
                    return result;
                }
                result.first_failure = Some(reason);
                result.first_attempt_ms = Some(result.duration_ms);
            }
        }
    };
    let code = response.status().as_u16();
    result.http_status = Some(code);
    result.host = media_host(response.url()).map(str::to_owned);
    if let Some(status) = response_error(code, media_type(response.headers())) {
        result.status = status;
        result.duration_ms = start.elapsed().as_millis().max(1) as u64;
        return result;
    }
    let mut prefix = Vec::with_capacity(8);
    while result.bytes_downloaded < target {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            result.status = VideoStatus::ReadTimeout;
            break;
        }
        let read =
            tokio::time::timeout(remaining.min(Duration::from_secs(5)), response.chunk()).await;
        let chunk = match read {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => {
                result.status = VideoStatus::Truncated;
                break;
            }
            Ok(Err(err)) if !err.is_timeout() => {
                result.status = VideoStatus::Interrupted;
                break;
            }
            _ => {
                result.status = VideoStatus::ReadTimeout;
                break;
            }
        };
        prefix.extend_from_slice(&chunk[..chunk.len().min(8 - prefix.len())]);
        result.bytes_downloaded += (chunk.len() as u64).min(target - result.bytes_downloaded);
        if prefix.len() == 8 && !super::youtube_probe::media_prefix(&prefix) {
            break;
        }
    }
    result.finish(start, target, &prefix);
    result
}

/// A separate client per measurement prevents reuse of a socket opened under
/// a different strategy. Both sources share a deadline; no hosts modifications.
pub async fn sample_video(quick: bool) -> SpeedtestResult {
    let mut result = SpeedtestResult::empty(VideoStatus::Unavailable);
    let deadline = Instant::now() + Duration::from_secs(if quick { 8 } else { 22 });
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .user_agent(BROWSER_UA)
        .redirect(media_redirects())
        .connect_timeout(Duration::from_secs(4))
        .build()
    else {
        return result;
    };
    let page_deadline =
        deadline.min(Instant::now() + Duration::from_secs(if quick { 4 } else { 7 }));
    let url = match find(&client, &[SAMPLE_VIDEO], page_deadline, video_url).await {
        Ok(url) => url,
        Err(reason) => {
            match reason {
                Missing::Adaptive => result.status = VideoStatus::Adaptive,
                Missing::RateLimited => {
                    result.status = VideoStatus::RateLimited;
                    result.http_status = Some(429);
                }
                Missing::Unavailable => {}
            }
            return result;
        }
    };
    let target = if quick {
        QUICK_BYTES
    } else {
        PROBE_RANGE_BYTES
    };
    result.host = media_host(&url).map(str::to_owned);
    transfer(result, target, deadline, |remaining| {
        let request = client
            .get(url.clone())
            .header("Range", format!("bytes=0-{}", target - 1))
            .header("Cache-Control", "no-cache")
            .timeout(remaining);
        async move {
            request
                .send()
                .await
                .map_err(|e| transport_failure(e.is_connect(), e.is_timeout()))
        }
    })
    .await
}

pub async fn run_youtube_speedtest() -> Result<SpeedtestResult, String> {
    Ok(sample_video(false).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media_response(status: u16, data: &[u8]) -> reqwest::Response {
        use reqwest::ResponseBuilderExt;
        tauri::http::Response::builder()
            .url(
                "https://rr1---sn-fake.googlevideo.com/videoplayback?sig=private"
                    .parse()
                    .unwrap(),
            )
            .status(status)
            .header("Content-Type", "video/mp4; codecs=av01")
            .body(data.to_vec())
            .unwrap()
            .into()
    }

    async fn simulate(
        replies: Vec<Result<reqwest::Response, VideoStatus>>,
        budget: Duration,
    ) -> SpeedtestResult {
        let mut replies = replies.into_iter();
        let result = transfer(
            SpeedtestResult::empty(VideoStatus::Unavailable),
            16,
            Instant::now() + budget,
            |_| std::future::ready(replies.next().expect("unexpected retry")),
        )
        .await;
        assert_eq!(replies.len(), 0);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("private") && !json.contains("videoplayback"));
        result
    }

    #[tokio::test]
    async fn transient_error_then_complete_video_is_recovered_not_a_winner() {
        for first in [
            VideoStatus::ConnectTimeout,
            VideoStatus::ConnectFailed,
            VideoStatus::Unreachable,
        ] {
            let result = simulate(
                vec![Err(first), Ok(media_response(206, b"....ftyp0123456789"))],
                Duration::from_secs(5),
            )
            .await;
            assert_eq!(result.first_failure, Some(first));
            assert!(result
                .first_attempt_ms
                .is_some_and(|ms| ms > 0 && ms <= result.duration_ms));
            assert_eq!(result.bytes_downloaded, 16);
            assert_eq!(result.status, VideoStatus::Recovered);
            assert!(result.speed_mbps.is_none());
        }
    }

    #[tokio::test]
    async fn no_retry_after_http_response_partial_body_or_exhausted_budget() {
        for (code, content, expected) in [
            (403, &b""[..], VideoStatus::Rejected),
            (429, b"", VideoStatus::RateLimited),
            (200, b"<html>....", VideoStatus::Unexpected),
            (206, b"....ftyp", VideoStatus::Truncated),
        ] {
            let result = simulate(
                vec![Ok(media_response(code, content))],
                Duration::from_secs(5),
            )
            .await;
            assert_eq!(result.status, expected);
            assert_eq!(result.http_status, Some(code));
            assert!(result.first_failure.is_none() && result.speed_mbps.is_none());
        }
        let result = simulate(
            vec![Err(VideoStatus::ConnectTimeout)],
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(result.status, VideoStatus::ConnectTimeout);
        assert!(result.first_failure.is_none());
        let expired = simulate(vec![], Duration::ZERO).await;
        assert_eq!(expired.status, VideoStatus::ResponseTimeout);
    }

    #[tokio::test]
    async fn retry_rejected_by_server_preserves_limit_and_first_error() {
        let result = simulate(
            vec![
                Err(VideoStatus::ConnectFailed),
                Ok(media_response(429, b"")),
            ],
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(result.first_failure, Some(VideoStatus::ConnectFailed));
        assert_eq!(result.status, VideoStatus::RateLimited);
        assert_eq!(result.http_status, Some(429));
        assert_eq!(result.bytes_downloaded, 0);
        assert!(result.speed_mbps.is_none());
    }

    #[tokio::test]
    async fn second_transport_failure_preserves_both_reasons_and_stops() {
        let result = simulate(
            vec![
                Err(transport_failure(true, false)),
                Err(transport_failure(true, true)),
            ],
            Duration::from_secs(4),
        )
        .await;
        assert_eq!(result.first_failure, Some(VideoStatus::ConnectFailed));
        assert_eq!(result.status, VideoStatus::ConnectTimeout);
        assert!(result.http_status.is_none() && result.speed_mbps.is_none());
        assert_eq!(transport_failure(false, true), VideoStatus::ResponseTimeout);
        assert_eq!(transport_failure(false, false), VideoStatus::Unreachable);
    }

    #[tokio::test]
    async fn pending_request_cannot_extend_deadline() {
        let result = transfer(
            SpeedtestResult::empty(VideoStatus::Unavailable),
            16,
            Instant::now() + Duration::from_millis(30),
            |_| std::future::pending(),
        )
        .await;
        assert_eq!(result.status, VideoStatus::ResponseTimeout);
        assert!(result.speed_mbps.is_none() && result.first_failure.is_none());
    }

    #[test]
    fn adaptive_endpoint_is_not_a_failed_video_transfer() {
        use crate::engine::youtube_probe::watch_sources;
        let html = r#"{"streamingData":{"serverAbrStreamingUrl":"https://rr1---sn-test.googlevideo.com/videoplayback?mime=video/mp4&sig=private"}}"#;
        let sources = watch_sources(html);
        assert!(sources.adaptive && video_url(&sources.urls).is_none());
        let mixed = watch_sources(&format!(
            r#"{html} {{"url":"https://rr1---sn-test.googlevideo.com/videoplayback?mime=video/mp4"}}"#
        ));
        assert!(mixed.adaptive && video_url(&mixed.urls).is_some());
        assert!(!watch_sources("<html>consent</html>").adaptive);
    }

    #[test]
    fn selects_only_video_and_keeps_signed_parameters_out_of_reports() {
        let base = "https://rr1---sn-test.googlevideo.com/videoplayback";
        let urls = [
            format!("{base}?mime=audio%2Fwebm"),
            format!("{base}?mime=video%2Fmp4&sig=private"),
        ];
        let url = video_url(&urls).unwrap();
        assert_eq!(url.as_str(), urls[1]);
        let mut report = SpeedtestResult::empty(VideoStatus::Rejected);
        report.host = media_host(&url).map(str::to_owned);
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("rr1---sn-test.googlevideo.com"));
        assert!(!json.contains("private") && !json.contains("videoplayback"));
        assert!(video_url(&urls[..1]).is_none());
        for host in [
            "example.org",
            "rr1---sn-test.googlevideo.com.evil.org",
            "rr1---sn-test.googlevideo.com:8443",
            "user@rr1---sn-test.googlevideo.com",
        ] {
            assert!(video_url(&[format!("https://{host}/videoplayback?mime=video/mp4")]).is_none());
        }
        assert!(video_url(&[
            "https://r2---sn-test.googlevideo.com/videoplayback?mime=video/webm".into()
        ])
        .is_some());
    }

    #[test]
    fn rejects_consent_pages_audio_and_expired_urls() {
        assert_eq!(
            response_error(200, "text/html"),
            Some(VideoStatus::Unexpected)
        );
        assert_eq!(
            response_error(206, "audio/webm"),
            Some(VideoStatus::Unexpected)
        );
        assert_eq!(
            response_error(403, "video/mp4"),
            Some(VideoStatus::Rejected)
        );
        assert_eq!(response_error(206, "video/webm"), None);
    }

    #[test]
    fn only_complete_video_samples_publish_a_speed() {
        for (prefix, bytes, seconds, expected) in [
            (b"....ftyp", QUICK_BYTES, 1, VideoStatus::Received),
            (b"\x1a\x45\xdf\xa3....", QUICK_BYTES, 4, VideoStatus::Slow),
            (b"....ftyp", QUICK_BYTES - 1, 1, VideoStatus::Interrupted),
            (b"<html>..", QUICK_BYTES, 1, VideoStatus::Unexpected),
        ] {
            let mut result = SpeedtestResult::empty(VideoStatus::Unavailable);
            result.bytes_downloaded = bytes;
            result.finish(
                Instant::now() - Duration::from_secs(seconds),
                QUICK_BYTES,
                prefix,
            );
            assert_eq!(result.status, expected);
            assert_eq!(
                result.speed_mbps.is_some(),
                matches!(expected, VideoStatus::Received | VideoStatus::Slow)
            );
        }
    }
}
