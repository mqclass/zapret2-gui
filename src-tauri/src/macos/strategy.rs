use serde::Serialize;
use std::collections::HashSet;

pub(crate) const MAX_LIST_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Strategy {
    Split,
    Disorder,
    TlsRecords,
}

impl Strategy {
    const ALL: [Self; 3] = [Self::Split, Self::Disorder, Self::TlsRecords];

    pub(crate) fn parse(id: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|item| item.id() == id)
            .ok_or_else(|| "This strategy is unavailable on macOS".into())
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Disorder => "disorder",
            Self::TlsRecords => "tls-records",
        }
    }

    pub(crate) fn args(self) -> &'static [&'static str] {
        match self {
            Self::Split => &["--split-pos=1,midsld"],
            Self::Disorder => &["--split-pos=1,midsld", "--disorder=tls"],
            Self::TlsRecords => &["--split-pos=1,midsld", "--tlsrec=midsld"],
        }
    }
}

#[derive(Serialize)]
pub(crate) struct StrategyInfo {
    id: &'static str,
    name: &'static str,
    description: &'static str,
}

pub(crate) fn strategies() -> Vec<StrategyInfo> {
    Strategy::ALL
        .into_iter()
        .map(|item| {
            let (name, description) = match item {
                Strategy::Split => (
                    "TCP split",
                    "Split TCP data at byte 1 and in the middle of the domain label.",
                ),
                Strategy::Disorder => {
                    ("TLS disorder", "Send the split TLS fragments out of order.")
                }
                Strategy::TlsRecords => (
                    "TLS record split",
                    "Split the TLS ClientHello into two TLS records.",
                ),
            };
            StrategyInfo {
                id: item.id(),
                name,
                description,
            }
        })
        .collect()
}

pub(crate) struct Configuration {
    pub(crate) strategy: Strategy,
    pub(crate) domains: Vec<String>,
    pub(crate) uid: u32,
}

pub(crate) fn parse_domains(contents: &str) -> Result<Vec<String>, String> {
    if contents.len() > MAX_LIST_BYTES {
        return Err(format!(
            "The domain list exceeds {} KiB",
            MAX_LIST_BYTES / 1024
        ));
    }
    let mut seen = HashSet::new();
    let mut domains = Vec::new();
    for (index, line) in contents.trim_start_matches('\u{feff}').lines().enumerate() {
        let entry = line.split('#').next().unwrap_or_default().trim();
        if entry.is_empty() {
            continue;
        }
        let hostname = entry.strip_prefix('^').unwrap_or(entry);
        let hostname = hostname.strip_suffix('.').unwrap_or(hostname);
        if hostname.len() > 253
            || !hostname.contains('.')
            || hostname.parse::<std::net::IpAddr>().is_ok()
            || !hostname.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return Err(format!("Invalid domain at line {}", index + 1));
        }
        let normalized = if entry.starts_with('^') {
            format!("^{}", hostname.to_ascii_lowercase())
        } else {
            hostname.to_ascii_lowercase()
        };
        if seen.insert(normalized.clone()) {
            domains.push(normalized);
        }
    }
    if domains.is_empty() {
        return Err("The domain list must contain at least one domain".into());
    }
    Ok(domains)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_only_supported_profiles() {
        assert_eq!(
            Strategy::parse("split").unwrap().args(),
            ["--split-pos=1,midsld"]
        );
        assert_eq!(
            Strategy::parse("disorder").unwrap().args(),
            ["--split-pos=1,midsld", "--disorder=tls"]
        );
        assert_eq!(
            Strategy::parse("tls-records").unwrap().args(),
            ["--split-pos=1,midsld", "--tlsrec=midsld"]
        );
        for unavailable in ["fake", "hostfakesplit", "quic", "--daemon", "Split"] {
            assert!(Strategy::parse(unavailable).is_err(), "{unavailable}");
        }
    }

    #[test]
    fn normalizes_lists_and_preserves_exact_host_markers() {
        assert_eq!(
            parse_domains(
                "\u{feff}# comment\r\n^YouTube.Com.\r\nFoo.Youtube.com # note\nfoo.youtube.com\n"
            )
            .unwrap(),
            ["^youtube.com", "foo.youtube.com"]
        );
        for invalid in [
            "",
            "# only comment",
            "example..com",
            "https://example.com",
            "--daemon.com",
            "1.2.3.4",
            "example.com,other.com",
            "*.example.com",
            "example.com\0",
        ] {
            assert!(parse_domains(invalid).is_err(), "{invalid:?}");
        }
        assert!(parse_domains(&"x".repeat(MAX_LIST_BYTES + 1)).is_err());
    }
}
