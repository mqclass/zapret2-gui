//! Windows DNS Management & DNS Spoofing Protection (DoH / Secure DNS)
//!
//! Provides one-click configuration of trusted anti-censorship and anti-spoofing DNS resolvers
//! directly on active network interfaces using PowerShell DnsClient cmdlets:
//! - Cloudflare (1.1.1.1, 1.0.0.1)
//! - Google Public DNS (8.8.8.8, 8.8.4.4)
//! - Quad9 Security (9.9.9.9, 149.112.112.112)
//! - Comss.one (92.223.109.31, 91.217.137.37)
//! - Default DHCP / ISP DNS

use crate::platform::settings::{settings_snapshot, update_settings, AppSettings, DnsScope};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsProviderInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary: String,
    pub secondary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsStatus {
    pub current_provider: String,
    pub active_provider_id: String,
    pub active_servers: Vec<String>,
    pub current_dns: Vec<String>,
    pub adapter_name: String,
    pub available_providers: Vec<DnsProviderInfo>,
    pub dns_scope: String,
    pub split_dns_active: bool,
    pub split_dns_servers: Vec<String>,
}

fn get_available_providers(settings: &AppSettings) -> Vec<DnsProviderInfo> {
    let mut providers = vec![
        DnsProviderInfo {
            id: "system".into(),
            name: "По умолчанию (DHCP / Провайдер)".into(),
            description: "Стандартные DNS-сервера, выданные вашим роутером или провайдером".into(),
            primary: "DHCP".into(),
            secondary: "DHCP".into(),
        },
        DnsProviderInfo {
            id: "cloudflare".into(),
            name: "Cloudflare DNS (1.1.1.1)".into(),
            description: "Самый быстрый глобальный DNS с защитой приватности (DoH/DoT)".into(),
            primary: "1.1.1.1".into(),
            secondary: "1.0.0.1".into(),
        },
        DnsProviderInfo {
            id: "comss".into(),
            name: "Comss.one DNS (Анти-блокировка)".into(),
            description: "Специальный DNS для РФ с защитой от DNS-спуфинга и блокировок РКН".into(),
            primary: "92.223.109.31".into(),
            secondary: "91.217.137.37".into(),
        },
        DnsProviderInfo {
            id: "google".into(),
            name: "Google Public DNS (8.8.8.8)".into(),
            description: "Надежный высокоскоростной глобальный резолвер от Google".into(),
            primary: "8.8.8.8".into(),
            secondary: "8.8.4.4".into(),
        },
        DnsProviderInfo {
            id: "quad9".into(),
            name: "Quad9 Security (9.9.9.9)".into(),
            description: "Швейцарский безопасный DNS с блокировкой вредоносных фишинговых сайтов"
                .into(),
            primary: "9.9.9.9".into(),
            secondary: "149.112.112.112".into(),
        },
    ];
    // Append user-defined DNS servers after the built-ins.
    for custom in &settings.custom_dns {
        providers.push(DnsProviderInfo {
            id: format!("custom:{}", custom.id),
            name: format!("{} (свой)", custom.name),
            description: "Пользовательский DNS-сервер".into(),
            primary: custom.primary.clone(),
            secondary: if custom.secondary.is_empty() {
                "-".into()
            } else {
                custom.secondary.clone()
            },
        });
    }
    providers
}

#[derive(Deserialize)]
struct Snapshot {
    adapter: String,
    automatic: bool,
    servers: Vec<String>,
    split: bool,
    split_servers: Vec<String>,
}

// PowerShell owns the adapter and NRPT snapshots until the settings file is
// durable. Closing stdin without a commit also aborts on an early GUI exit.
fn transaction<T>(
    plan: serde_json::Value,
    accept: impl FnOnce(Snapshot) -> Result<T, String>,
) -> Result<T, String> {
    let mut child = Command::new(crate::platform::system32(
        r"WindowsPowerShell\v1.0\powershell.exe",
    ))
    .creation_flags(CREATE_NO_WINDOW)
    .args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        include_str!("dns_transaction.ps1"),
    ])
    .env("ZAPRET2_DNS_PLAN", plan.to_string())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| e.to_string())?;
    // Drain errors concurrently: a long PowerShell error can otherwise fill
    // the pipe before the child has written anything to stdout.
    let mut stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let mut line = String::new();
    let result = BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .map_err(|e| e.to_string())
        .and_then(|_| {
            serde_json::from_str(line.trim())
                .map_err(|_| "Не удалось прочитать DNS Windows".to_string())
        })
        .and_then(accept);
    let mut input = child.stdin.take().unwrap();
    let ack = if result.is_ok() && plan["action"] != "read" {
        input.write_all(b"commit\r\n")
    } else {
        Ok(())
    };
    drop(input);
    let exit = child.wait_with_output().map_err(|e| e.to_string())?;
    let bytes = errors.join().unwrap_or_default();
    if !exit.status.success() || ack.is_err() {
        let detail = String::from_utf8_lossy(&bytes);
        let reason = result
            .err()
            .unwrap_or_else(|| "Не удалось применить DNS".into());
        return Err(match detail.lines().next().unwrap_or("") {
            "RESTORED" => format!("{reason}. Прежние настройки восстановлены."),
            line if line.starts_with("RESTORE_FAILED ") => format!(
                "{reason}. Проверьте настройки {}. Восстановление не подтверждено.",
                line.trim_start_matches("RESTORE_FAILED ")
            ),
            _ => format!(
                "{reason}. {}",
                detail
                    .lines()
                    .next()
                    .unwrap_or("Обновите состояние адаптера.")
            ),
        });
    }
    result
}

/// Target domain namespaces for Windows NRPT Split-DNS rules.
pub const SPLIT_DNS_NAMESPACES: &[&str] = &[
    ".discord.gg",
    ".discord.com",
    ".discord.media",
    ".discordapp.com",
    ".discordapp.net",
    ".discordcdn.com",
    ".dis.gd",
    ".tenor.com",
    ".tenor.co",
    ".giphy.com",
    ".youtube.com",
    ".googlevideo.com",
    ".ytimg.com",
    ".ggpht.com",
    ".youtu.be",
    ".gvt1.com",
    ".instagram.com",
    ".cdninstagram.com",
    ".facebook.com",
    ".fbcdn.net",
    ".x.com",
    ".twitter.com",
    ".t.co",
    ".twimg.com",
    ".t.me",
    ".telegram.org",
    ".rutracker.org",
    ".ntc.party",
];

fn namespaces(custom: &[String]) -> Vec<String> {
    SPLIT_DNS_NAMESPACES
        .iter()
        .copied()
        .chain(
            custom
                .iter()
                .map(String::as_str)
                .filter(|s| is_valid_domain(s)),
        )
        .flat_map(|ns| {
            let clean = ns.trim().trim_start_matches('.');
            [format!(".{clean}"), clean.to_string()]
        })
        .collect()
}

/// Validates a domain name for the Split-DNS custom list.
/// Accepts "example.com" or ".example.com"; rejects IPs, wildcards, ports, paths.
fn is_valid_domain(s: &str) -> bool {
    let s = s.trim().trim_start_matches('.');
    if s.is_empty() || s.len() > 253 {
        return false;
    }
    // Reject anything that looks like an IP address.
    if s.chars()
        .next()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false)
        && s.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return false;
    }
    let labels: Vec<&str> = s.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn save_domains(previous: &[String], next: Vec<String>) -> Result<Vec<String>, String> {
    let plan = serde_json::json!({"action": "domains", "namespaces": namespaces(&next)});
    transaction(plan, |_| {
        update_settings(|s| {
            if s.dns_split_custom_domains != previous {
                return Err("Список доменов изменён. Откройте его заново.".into());
            }
            s.dns_split_custom_domains = next.clone();
            Ok(next)
        })?
    })
}

/// Adds a custom domain to the Split-DNS list.
pub fn add_split_dns_domain(domain: &str) -> Result<Vec<String>, String> {
    let domain = domain.trim().trim_start_matches('.').to_lowercase();
    if !is_valid_domain(&domain) {
        return Err(format!("Некорректное доменное имя: {}", domain));
    }
    // Don't add duplicates of built-in namespaces.
    let built_in: std::collections::HashSet<String> = SPLIT_DNS_NAMESPACES
        .iter()
        .map(|s| s.trim_start_matches('.').to_lowercase())
        .collect();
    if built_in.contains(&domain) {
        return Err("Этот домен уже есть во встроенном списке".into());
    }
    let settings = settings_snapshot();
    let mut domains = settings.dns_split_custom_domains.clone();
    if domains.contains(&domain) {
        return Ok(domains);
    }
    if domains.len() >= 50 {
        return Err("В списке уже 50 доменов. Удалите ненужный домен.".into());
    }
    domains.push(domain);
    save_domains(&settings.dns_split_custom_domains, domains)
}

/// Removes a custom domain from the Split-DNS list.
pub fn remove_split_dns_domain(domain: &str) -> Result<Vec<String>, String> {
    let domain = domain.trim().trim_start_matches('.').to_lowercase();
    let settings = settings_snapshot();
    let mut domains = settings.dns_split_custom_domains.clone();
    domains.retain(|d| d != &domain);
    if domains == settings.dns_split_custom_domains {
        return Ok(domains);
    }
    save_domains(&settings.dns_split_custom_domains, domains)
}

/// Retrieves the comprehensive DNS configuration status silently without console popup windows.
pub fn get_dns_status() -> Result<DnsStatus, String> {
    transaction(serde_json::json!({"action":"read"}), |snapshot| {
        let settings = settings_snapshot();
        Ok(status_from(
            snapshot,
            get_available_providers(&settings),
            settings.dns_scope,
            &settings.dns_provider,
        ))
    })
}

fn status_from(
    snapshot: Snapshot,
    providers: Vec<DnsProviderInfo>,
    scope: DnsScope,
    preferred: &str,
) -> DnsStatus {
    let Snapshot {
        adapter,
        servers: active_servers,
        automatic,
        split: split_active,
        split_servers,
    } = snapshot;
    let actual = if split_active {
        &split_servers
    } else {
        &active_servers
    };
    let active_id = if !split_active && (automatic || scope == DnsScope::Split) {
        "system".to_string()
    } else {
        providers
            .iter()
            .filter(|p| {
                p.id != "system"
                    && [p.primary.as_str(), p.secondary.as_str()]
                        .into_iter()
                        .filter(|ip| !ip.is_empty() && *ip != "-")
                        .eq(actual.iter().map(String::as_str))
            })
            .min_by_key(|p| p.id != preferred)
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "external".into())
    };

    let scope_str = if split_active {
        "split"
    } else {
        match scope {
            crate::platform::settings::DnsScope::Split => "split",
            crate::platform::settings::DnsScope::Full => "full",
        }
    };

    DnsStatus {
        current_provider: active_id.clone(),
        active_provider_id: active_id,
        active_servers: active_servers.clone(),
        current_dns: if split_active && !split_servers.is_empty() {
            split_servers.clone()
        } else {
            active_servers
        },
        adapter_name: adapter,
        available_providers: providers,
        dns_scope: scope_str.into(),
        split_dns_active: split_active,
        split_dns_servers: split_servers,
    }
}

/// Custom DNS management: add / remove user-defined resolvers.
/// These are stored in settings and appear in get_available_providers()
/// with id "custom:<id>". Validation rejects anything that is not a
/// valid IPv4 address.
fn is_valid_ipv4(s: &str) -> bool {
    s.parse::<std::net::Ipv4Addr>().is_ok()
}

pub fn add_custom_dns(name: &str, primary: &str, secondary: &str) -> Result<DnsStatus, String> {
    let name = name.trim();
    let primary = primary.trim();
    let secondary = secondary.trim();
    if name.is_empty() {
        return Err("Укажите название DNS-сервера".into());
    }
    if name.chars().count() > 60 {
        return Err("Название слишком длинное (максимум 60 символов)".into());
    }
    if !is_valid_ipv4(primary) {
        return Err(format!("Некорректный IP-адрес: {}", primary));
    }
    if !secondary.is_empty() && !is_valid_ipv4(secondary) {
        return Err(format!("Некорректный IP-адрес: {}", secondary));
    }
    if primary == secondary && !secondary.is_empty() {
        return Err("Основной и дополнительный адреса совпадают".into());
    }

    let id = format!(
        "custom-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let entry = crate::platform::settings::CustomDnsEntry {
        id: id.clone(),
        name: name.to_string(),
        primary: primary.to_string(),
        secondary: secondary.to_string(),
    };
    update_settings(|s| {
        if s.custom_dns.len() >= 10 {
            return Err("Уже добавлено 10 DNS-серверов. Удалите ненужный сервер.".to_string());
        }
        s.custom_dns.push(entry);
        Ok(())
    })??;
    get_dns_status()
}

pub fn remove_custom_dns(id: &str) -> Result<DnsStatus, String> {
    let key = format!("custom:{}", id);
    if get_dns_status()?.active_provider_id == key {
        return Err("Сначала выберите другой DNS-сервер".into());
    }
    update_settings(|s| {
        s.custom_dns.retain(|e| e.id != id);
        if s.dns_provider == key {
            s.dns_provider = "system".into();
        }
    })?;
    get_dns_status()
}

/// Verify Windows state before persisting the user's choice.
pub fn set_system_dns(provider_id: &str, scope: Option<&str>) -> Result<DnsStatus, String> {
    let settings = settings_snapshot();
    let providers = get_available_providers(&settings);
    let effective_scope = match scope {
        Some("split") => DnsScope::Split,
        Some("full") => DnsScope::Full,
        None => settings.dns_scope,
        _ => return Err("Некорректный режим DNS".into()),
    };
    let split = effective_scope == DnsScope::Split;
    let reset = matches!(provider_id, "system" | "dhcp");
    let mut servers = Vec::new();
    if !reset {
        let target = providers
            .iter()
            .find(|p| p.id == provider_id)
            .ok_or("Неизвестный DNS-сервер")?;
        servers.push(target.primary.as_str());
        if !matches!(target.secondary.as_str(), "" | "-") {
            servers.push(&target.secondary);
        }
        if !servers.iter().all(|address| is_valid_ipv4(address)) {
            return Err("Некорректный IPv4-адрес в настройках DNS".into());
        }
    }
    let plan = serde_json::json!({
        "action": if split { "split" } else { "full" }, "servers": servers,
        "namespaces": if split && !reset { namespaces(&settings.dns_split_custom_domains) } else { Vec::new() },
    });
    let status = transaction(plan, |snapshot| {
        let status = status_from(snapshot, providers, effective_scope, provider_id);
        if status.split_dns_active != (split && !reset)
            || status.active_provider_id != if reset { "system" } else { provider_id }
        {
            return Err("Windows не подтвердила выбранные настройки DNS".into());
        }
        update_settings(|s| {
            if s.dns_provider != settings.dns_provider
                || s.dns_scope != settings.dns_scope
                || (split && s.dns_split_custom_domains != settings.dns_split_custom_domains)
                || (provider_id.starts_with("custom:")
                    && !get_available_providers(s).iter().any(|p| {
                        p.id == provider_id
                            && status.available_providers.iter().any(|old| {
                                old.id == p.id
                                    && old.primary == p.primary
                                    && old.secondary == p.secondary
                            })
                    }))
            {
                return Err("Настройки DNS были изменены. Обновите список серверов.".to_string());
            }
            s.dns_provider = provider_id.to_string();
            s.dns_scope = effective_scope;
            Ok(())
        })??;
        Ok(status)
    })?;
    let _ = Command::new(crate::platform::system32("ipconfig.exe"))
        .creation_flags(CREATE_NO_WINDOW)
        .arg("/flushdns")
        .output();
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_dns_commit_rollback_and_external_changes() {
        // Inject the fixture after JSON parsing. Each case runs in a fresh
        // PowerShell process. No real network configuration is read or changed.
        let script = include_str!("dns_transaction.ps1").replace(
            "$adapter = Get-PrimaryAdapter",
            concat!(
                include_str!("../../../tests/dns_transaction_mock.ps1"),
                "\n$adapter = Get-PrimaryAdapter"
            ),
        );
        assert!(script.contains("function Set-DnsClientServerAddress"));
        let script = format!(
            "{}\ntry {{\n{}\n}} finally {{\n{}\n}}",
            "$ErrorActionPreference = 'Stop'",
            script,
            r#"[Console]::Error.WriteLine(('FINAL {0}|{1}|{2}|{3}' -f $script:manual, ($script:rule.NameServers -join ','), ($script:rule.Namespace -join ','), $script:writes))"#
        );
        let run = |action: &str,
                   fault: &str,
                   old_rule: bool,
                   dhcp: bool,
                   commit: bool,
                   expected: &str| {
            let plan = serde_json::json!({"action": action, "fault": fault, "oldRule": old_rule,
                "dhcp": dhcp, "servers": ["192.0.2.7"], "namespaces": ["new.test", ".new.test"]});
            let mut child = Command::new(crate::platform::system32(
                r"WindowsPowerShell\v1.0\powershell.exe",
            ))
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("ZAPRET2_DNS_PLAN", plan.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
            if commit {
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(b"commit\r\n")
                    .unwrap();
            }
            let out = child.wait_with_output().unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.success(), commit && fault.is_empty(), "{err}");
            assert!(err.contains(expected), "expected {expected}, got {err}");
            if fault.is_empty() {
                let snapshot: Snapshot = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(snapshot.adapter, "Test :: adapter");
                assert_eq!(
                    snapshot.split,
                    action == "split" || (action == "domains" && old_rule)
                );
            } else if fault == "outside" {
                assert!(err.contains("RESTORE_FAILED IPv4"), "{err}");
            } else {
                assert!(err.contains("RESTORED"), "{err}");
            }
        };
        run("full", "", true, false, true, "FINAL 192.0.2.7|||1");
        run(
            "full",
            "",
            true,
            true,
            false,
            "FINAL |192.0.2.6|.old.test,old.test|2",
        );
        run(
            "full",
            "remove",
            true,
            false,
            true,
            "FINAL 192.0.2.1,192.0.2.2|192.0.2.6|old.test,.old.test|2",
        );
        run(
            "full",
            "outside",
            true,
            false,
            true,
            "FINAL 192.0.2.99|192.0.2.6|old.test,.old.test|1",
        );
        run(
            "full",
            "route",
            false,
            false,
            true,
            "FINAL 192.0.2.1,192.0.2.2|||2",
        );
        run(
            "split",
            "",
            false,
            false,
            false,
            "FINAL 192.0.2.1,192.0.2.2|||0",
        );
        run(
            "split",
            "",
            true,
            false,
            false,
            "FINAL 192.0.2.1,192.0.2.2|192.0.2.6|.old.test,old.test|0",
        );
        run(
            "domains",
            "",
            true,
            false,
            true,
            "FINAL 192.0.2.1,192.0.2.2|192.0.2.6|.new.test,new.test|0",
        );
        run("domains", "", false, true, true, "FINAL |||0");
    }

    #[test]
    fn test_split_dns_must_match_apex_and_subdomains() {
        let rules = namespaces(&["test.example".into(), "not valid".into()]);
        assert!(rules.contains(&".test.example".to_string()));
        assert!(!rules.contains(&"not valid".to_string()));

        // Apex domains must be included verbatim
        assert!(
            rules.iter().any(|r| r == "discord.com"),
            "discord.com apex rule missing"
        );
        assert!(
            rules.iter().any(|r| r == "youtube.com"),
            "youtube.com apex rule missing"
        );
        assert!(
            rules.iter().any(|r| r == "x.com"),
            "x.com apex rule missing"
        );
        assert!(rules.iter().any(|r| r == "t.me"), "t.me apex rule missing");
        assert!(
            rules.iter().any(|r| r == "rutracker.org"),
            "rutracker.org apex rule missing"
        );

        // Subdomain suffix rules must also be present
        assert!(
            rules.iter().any(|r| r == ".discord.com"),
            ".discord.com suffix rule missing"
        );
        assert!(
            rules.iter().any(|r| r == ".youtube.com"),
            ".youtube.com suffix rule missing"
        );
        assert!(
            rules.iter().any(|r| r == ".x.com"),
            ".x.com suffix rule missing"
        );
    }

    #[test]
    fn test_split_dns_namespaces_not_empty() {
        assert!(!SPLIT_DNS_NAMESPACES.is_empty());
        for ns in SPLIT_DNS_NAMESPACES {
            assert!(
                ns.starts_with('.'),
                "namespace should specify canonical suffix format"
            );
        }
    }
}
