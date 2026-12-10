//! YouTube asset-host repair («починка превьюшек»).
//!
//! Sometimes the site works but the pictures stay blank: previews on the
//! home page, avatars, the player's own scripts. The cause is narrow — the
//! DNS answer for an asset host points at a Google frontend that is
//! unreachable on the user's route, while other frontends of the very same
//! Google edge answer fine. A desync strategy cannot fix that: the
//! connection is not being mangled, its destination is simply dead.
//!
//! The repair measured and shipped here:
//! 1. probe every known asset host against its own DNS answer;
//! 2. pool the IPv4 addresses of the hosts that answered;
//! 3. re-probe each dead host against that pool with the original
//!    hostname kept in the TLS handshake (SNI), so the frontend still
//!    serves the right site;
//! 4. pin the first address that answered for that host in hosts.
//!
//! Verified 2026-12-09 against a live route (Flowseal #18730 thread):
//! `i2.ytimg.com`, `i3.ytimg.com`, `s.ytimg.com` and `yt3.ggpht.com` were
//! dead on their own DNS answers and served byte-identical content once
//! pointed at a frontend address taken from a host that answered. The
//! address named in that thread (`142.250.150.91`) was itself dead on the
//! same route — which is exactly why this is measured per machine instead
//! of hardcoded.
//!
//! Honest caveats, stated so nobody reads more into it than it does:
//! - a probe is a TCP+TLS handshake plus one small response, not a full
//!   thumbnail download; it proves the frontend answers for that name,
//!   not that every path works;
//! - a pinned address is a snapshot of a working route and expires after
//!   [`ASSET_FIX_TTL_SECS`]; the next check re-measures instead of
//!   trusting it;
//! - a host that is dead because the provider blocks the traffic itself
//!   will not heal, and nothing is written for it — [`AssetVerdict::Dead`]
//!   is reported honestly rather than papered over.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::platform::settings::YoutubeAssetFix;

/// The only host names this lane may ever rewrite, in probe order.
///
/// A compile-time constant on purpose: unlike the throttled-node list this
/// never comes from a download, so downloaded data can never point an
/// arbitrary domain at an attacker's address through our hosts section.
pub const ASSET_HOSTS: &[&str] = &[
    "i.ytimg.com",
    "i1.ytimg.com",
    "i2.ytimg.com",
    "i3.ytimg.com",
    "i4.ytimg.com",
    "i9.ytimg.com",
    "s.ytimg.com",
    "yt3.ggpht.com",
    "yt4.ggpht.com",
];

/// True when `host` is one of [`ASSET_HOSTS`]. Lowercase input, exact
/// match — no suffix or wildcard matching, so `evil-i.ytimg.com` and
/// `i.ytimg.com.example.org` are rejected.
pub fn is_asset_host(host: &str) -> bool {
    ASSET_HOSTS.contains(&host)
}

/// Google's standard "no content" endpoint. Every frontend in the edge
/// answers it, and it costs no bandwidth — the point is the handshake,
/// not the payload.
const PROBE_PATH: &str = "/generate_204";

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

/// A repair expires after 7 days without re-measurement: a pinned
/// frontend address is a snapshot, and a stale one is worse than none.
pub const ASSET_FIX_TTL_SECS: u64 = 7 * 24 * 3600;

/// Connect cap per attempt. A dead frontend on this route fails by never
/// completing the handshake, so this is what a dead host costs.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// Wall clock cap for one whole attempt, handshake included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Budget for one check, from the first probe: 9 own-DNS probes plus the
/// heal attempts share it. When it runs out the result is honestly
/// partial — whatever was measured, the rest stays as it was.
const OVERALL_BUDGET: Duration = Duration::from_secs(120);

/// How many pooled addresses are kept for healing.
const MAX_POOL_IPS: usize = 16;

/// How many pooled addresses are tried per dead host. The first two
/// pooled answers heal every case seen in practice; the cap keeps the
/// worst case (all 9 hosts dead) bounded.
const MAX_HEAL_ATTEMPTS_PER_HOST: usize = 6;

/// Verdict for one asset host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetVerdict {
    /// Answered on its own DNS answer; nothing to repair.
    Alive,
    /// Dead on its own DNS answer, answered once pointed at a pooled
    /// address; that address is pinned for it.
    Healed,
    /// Nothing answered even through the pool. Nothing is written.
    Dead,
}

/// One asset host and what the check found for it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetHostProbe {
    pub host: String,
    pub verdict: AssetVerdict,
    /// The pinned address for a [`AssetVerdict::Healed`] host.
    pub pinned_ip: Option<String>,
}

/// Full result of one check, as returned to the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetCheckResult {
    pub hosts: Vec<AssetHostProbe>,
    pub alive: usize,
    pub healed: usize,
    pub dead: usize,
    /// Whether the repair toggle is on.
    pub lane_enabled: bool,
    /// Whether smart hosts is on (the repairs live in its section).
    pub smart_hosts_enabled: bool,
    /// Whether this check re-applied the hosts section.
    pub applied: bool,
    /// Repairs in effect after the check.
    pub fixed_now: usize,
    /// Hosts refresh failure while applying, if any.
    pub apply_error: Option<String>,
}

/// Classifies one probe by the HTTP status it produced.
///
/// `None` means no status at all: timeout, TLS failure or a reset, which
/// is how a dead frontend looks from here. Explicit refusals (403, 451)
/// are what provider block pages and geo-blocks return, so they are not
/// treated as a live frontend either. The three statuses that do count
/// are the ones a real Google edge returns for this path: 204 for the
/// endpoint itself, 404 when the host has no such route, and 400 when the
/// path needs a signed token. All three prove the handshake reached a
/// frontend that serves this name.
pub fn classify_probe(status: Option<u16>) -> AssetVerdict {
    match status {
        Some(200) | Some(204) | Some(400) | Some(404) => AssetVerdict::Alive,
        _ => AssetVerdict::Dead,
    }
}

/// Picks the heal order for one dead host: every pooled address, in the
/// order the pool was built, deduplicated and capped.
pub fn heal_candidates(pool: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    let mut seen: HashSet<Ipv4Addr> = HashSet::new();
    let mut out = Vec::new();
    for ip in pool {
        if out.len() >= MAX_HEAL_ATTEMPTS_PER_HOST {
            break;
        }
        if seen.insert(*ip) {
            out.push(*ip);
        }
    }
    out
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// Client for one attempt. With `ip` set, `host` resolves to that address
/// for every connection while the TLS handshake keeps the original name
/// for SNI and certificate checks — only the destination changes.
fn client_for(host: &str, ip: Option<Ipv4Addr>) -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(BROWSER_UA);
    if let Some(ip) = ip {
        builder = builder.resolve(host, SocketAddr::new(IpAddr::V4(ip), 443));
    }
    builder.build().ok()
}

/// One probe: the HTTP status `host` answers with, or `None` when nothing
/// answered before the deadline.
async fn probe_status(host: &str, ip: Option<Ipv4Addr>, deadline: Instant) -> Option<u16> {
    if Instant::now() >= deadline {
        return None;
    }
    let client = client_for(host, ip)?;
    let url = format!("https://{}{}", host, PROBE_PATH);
    let send = client.get(&url).send();
    let response = tokio::time::timeout(remaining(deadline), send).await.ok()?.ok()?;
    Some(response.status().as_u16())
}

/// Resolves one host to its unique IPv4 addresses. Bounded by the
/// deadline; an empty result simply contributes nothing to the pool.
async fn resolve_ipv4(host: &str, deadline: Instant) -> Vec<Ipv4Addr> {
    let lookup = tokio::net::lookup_host((host, 443));
    let Ok(Ok(addrs)) = tokio::time::timeout(remaining(deadline), lookup).await else {
        return Vec::new();
    };
    let mut seen: HashSet<Ipv4Addr> = HashSet::new();
    let mut out = Vec::new();
    for addr in addrs {
        if let IpAddr::V4(v4) = addr.ip() {
            if seen.insert(v4) {
                out.push(v4);
            }
        }
    }
    out
}

/// Runs the full user-initiated check: probe every asset host, heal the
/// dead ones from the pool, persist the repairs and — when both switches
/// are on — re-apply the hosts section so they take effect immediately.
pub async fn run_youtube_asset_check() -> AssetCheckResult {
    let settings = crate::platform::settings::load_settings();
    let lane_enabled = settings.youtube_asset_healing_enabled;
    let smart_hosts_enabled = settings.smart_hosts_enabled;
    // Whether the previous run left pins behind: if it did, this run must
    // re-apply even when it healed nothing, or the stale pins would keep
    // pointing hosts at addresses that no longer answered.
    let had_pins = !settings.youtube_asset_fixes.is_empty();

    let deadline = Instant::now() + OVERALL_BUDGET;

    // Phase 1: every host on its own DNS answer. Sequential on purpose:
    // these are cheap, and a parallel burst is what a provider's DNS or
    // flow accounting notices.
    let mut probes: Vec<AssetHostProbe> = Vec::new();
    let mut alive_hosts: Vec<&str> = Vec::new();
    for host in ASSET_HOSTS {
        let status = probe_status(host, None, deadline).await;
        let verdict = classify_probe(status);
        if verdict == AssetVerdict::Alive {
            alive_hosts.push(*host);
        }
        probes.push(AssetHostProbe {
            host: (*host).to_string(),
            verdict,
            pinned_ip: None,
        });
    }

    // Phase 2: pool the addresses behind the hosts that answered. If not
    // a single host answered there is no proven-good address to borrow
    // and healing would be guesswork, so it is skipped.
    let mut pool: Vec<Ipv4Addr> = Vec::new();
    {
        let mut seen: HashSet<Ipv4Addr> = HashSet::new();
        for host in &alive_hosts {
            for ip in resolve_ipv4(host, deadline).await {
                if pool.len() >= MAX_POOL_IPS {
                    break;
                }
                if seen.insert(ip) {
                    pool.push(ip);
                }
            }
            if pool.len() >= MAX_POOL_IPS {
                break;
            }
        }
    }

    // Phase 3: heal each dead host from the pool.
    if !pool.is_empty() {
        let candidates = heal_candidates(&pool);
        for probe in probes.iter_mut() {
            if probe.verdict != AssetVerdict::Dead {
                continue;
            }
            for ip in &candidates {
                if Instant::now() >= deadline {
                    break;
                }
                if classify_probe(probe_status(&probe.host, Some(*ip), deadline).await)
                    == AssetVerdict::Alive
                {
                    probe.verdict = AssetVerdict::Healed;
                    probe.pinned_ip = Some(ip.to_string());
                    break;
                }
            }
        }
    }

    let alive = probes.iter().filter(|p| p.verdict == AssetVerdict::Alive).count();
    let healed = probes.iter().filter(|p| p.verdict == AssetVerdict::Healed).count();
    let dead = probes.iter().filter(|p| p.verdict == AssetVerdict::Dead).count();

    // The stored repairs are replaced wholesale by this run's result:
    // a host that answers on its own DNS again must lose its pin, or a
    // stale pin would outlive the problem it was written for.
    let now = unix_now();
    let fixes: Vec<YoutubeAssetFix> = probes
        .iter()
        .filter_map(|p| {
            p.pinned_ip.as_ref().map(|ip| YoutubeAssetFix {
                host: p.host.clone(),
                ip: ip.clone(),
                measured_at: now,
            })
        })
        .collect();
    if let Err(e) = crate::platform::settings::update_settings(|s| {
        s.youtube_asset_fixes = fixes;
    }) {
        eprintln!("youtube-assets: failed to persist repairs: {}", e);
    }

    let mut result = AssetCheckResult {
        hosts: probes,
        alive,
        healed,
        dead,
        lane_enabled,
        smart_hosts_enabled,
        applied: false,
        fixed_now: healed,
        apply_error: None,
    };

    if lane_enabled && smart_hosts_enabled && (healed > 0 || had_pins) {
        match crate::platform::smart_hosts::refresh_smart_hosts().await {
            Ok(st) => {
                result.applied = true;
                result.fixed_now = st.youtube_asset_fixed_count;
            }
            Err(e) => {
                result.apply_error = Some(e);
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_guard_is_exact_and_never_wildcards() {
        assert!(is_asset_host("i.ytimg.com"));
        assert!(is_asset_host("yt3.ggpht.com"));
        assert!(is_asset_host("s.ytimg.com"));
        assert!(!is_asset_host("ytimg.com"));
        assert!(!is_asset_host("ggpht.com"));
        assert!(!is_asset_host("evil-i.ytimg.com"));
        assert!(!is_asset_host("i.ytimg.com.example.org"));
        assert!(!is_asset_host("I.YTIMG.COM"));
        assert!(!is_asset_host(""));
    }

    #[test]
    fn classify_counts_google_answers_and_rejects_block_pages() {
        // A real Google edge answering this path.
        assert_eq!(classify_probe(Some(204)), AssetVerdict::Alive);
        assert_eq!(classify_probe(Some(200)), AssetVerdict::Alive);
        // The host exists but has no such route / needs a signed token.
        assert_eq!(classify_probe(Some(404)), AssetVerdict::Alive);
        assert_eq!(classify_probe(Some(400)), AssetVerdict::Alive);
        // No status at all: timeout, TLS failure, reset.
        assert_eq!(classify_probe(None), AssetVerdict::Dead);
        // Provider block page / geo-block.
        assert_eq!(classify_probe(Some(403)), AssetVerdict::Dead);
        assert_eq!(classify_probe(Some(451)), AssetVerdict::Dead);
        // Server-side trouble is not a served frontend either.
        assert_eq!(classify_probe(Some(502)), AssetVerdict::Dead);
    }

    #[test]
    fn heal_candidates_dedupes_and_caps() {
        let pool: Vec<Ipv4Addr> = (1..=20).map(|n| Ipv4Addr::new(10, 0, 0, n)).collect();
        let mut with_dupes = pool.clone();
        with_dupes.push(Ipv4Addr::new(10, 0, 0, 1));
        let out = heal_candidates(&with_dupes);
        assert_eq!(out.len(), MAX_HEAL_ATTEMPTS_PER_HOST);
        assert_eq!(out[0], Ipv4Addr::new(10, 0, 0, 1));
        // Order is preserved, and a duplicate never takes a slot.
        let all_unique: HashSet<_> = out.iter().collect();
        assert_eq!(all_unique.len(), out.len());
        assert_eq!(heal_candidates(&[]).len(), 0);
    }

    #[test]
    fn every_asset_host_passes_its_own_guard() {
        // The probe set and the guard must never drift apart: whatever
        // gets probed is exactly what smart hosts will accept.
        for host in ASSET_HOSTS {
            assert!(is_asset_host(host), "not accepted by the guard: {host}");
            assert_eq!(*host, host.to_lowercase(), "asset host must be lowercase");
        }
    }
}
