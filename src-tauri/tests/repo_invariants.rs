//! Repository consistency tests.
//!
//! These run with `cargo test` on any machine, offline, in well under a
//! second. They assert the invariants a human could break by hand and
//! that no compiler checks for us: divergent Lua copies, missing IPC
//! handlers and empty translations.
//!
//! Everything here is about the *repository layout*, not about runtime
//! behaviour, so the tests need no network, no elevation, no WebView2 and
//! no engine binary. Missing files are reported as failures rather than
//! panics, so a fresh checkout with no `bin/` still gives a readable
//! answer instead of a stack trace.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is src-tauri/; the repository root is its parent.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri must have a parent directory")
        .to_path_buf()
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Collect file names and sizes for one extension.
fn file_stems(dir: &Path, ext: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if let Ok(meta) = entry.metadata() {
                    out.insert(name.to_string(), meta.len());
                }
            }
        }
    }
    out
}

/// The Lua presets ship twice on purpose: `strategies/` is the readable
/// source of truth that people edit and review, `bin/` is what the engine
/// actually loads at runtime (the engine resolves `bin/` first). If the
/// copies drift, a review of `strategies/` says nothing about what runs.
/// Byte equality is the only property that keeps that honest, so compare
/// bytes rather than size.
#[test]
fn lua_presets_in_bin_match_strategies_byte_for_byte() {
    let root = repo_root();
    let strategies = root.join("strategies");
    let bin = root.join("bin");

    let src = file_stems(&strategies, "lua");
    assert!(!src.is_empty(), "no Lua files in {}", strategies.display());

    let mut missing = Vec::new();
    let mut differing = Vec::new();

    for name in src.keys() {
        let a = strategies.join(name);
        let b = bin.join(name);
        match (std::fs::read(&a), std::fs::read(&b)) {
            (Ok(left), Ok(right)) => {
                if left != right {
                    differing.push(name.clone());
                }
            }
            _ => missing.push(name.clone()),
        }
    }

    assert!(
        missing.is_empty(),
        "presets present in strategies/ but not byte-comparable in bin/: {:?}",
        missing
    );
    assert!(
        differing.is_empty(),
        "presets drifted between strategies/ and bin/ (run the copy step): {:?}",
        differing
    );
}

/// `bin/` must not contain a preset that `strategies/` does not. The
/// reverse direction matters because an orphan in `bin/` is code that
/// ships and runs but has no reviewable source.
#[test]
fn bin_has_no_orphan_lua_presets() {
    let root = repo_root();
    let strategies: BTreeSet<String> = file_stems(&root.join("strategies"), "lua")
        .into_keys()
        .collect();
    let bin: BTreeSet<String> = file_stems(&root.join("bin"), "lua").into_keys().collect();

    assert!(!bin.is_empty(), "no Lua files in bin/");

    let orphans: Vec<&String> = bin.difference(&strategies).collect();
    assert!(
        orphans.is_empty(),
        "bin/ ships presets with no source under strategies/: {:?}",
        orphans
    );
}

/// Pulls every `commands::<name>` out of the `generate_handler![...]`
/// block in desktop.rs. The block is the single place that decides which
/// commands the webview may call.
fn registered_commands(desktop_rs: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some((_, rest)) = desktop_rs.split_once("generate_handler![") else {
        return out;
    };
    let Some(end) = rest.find(']') else {
        return out;
    };
    let block = &rest[..end];
    for piece in block.split(',') {
        let name: String = piece
            .rsplit("::")
            .next()
            .unwrap()
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            out.insert(name);
        }
    }
    out
}

/// Every `invoke("name")` the frontend makes needs a registered handler,
/// or the call fails at runtime with "command not found" — a bug no
/// compiler or bundler catches, and one users see as a dead button.
///
/// macOS has a separate handler registry and frontend directory.
#[test]
fn every_frontend_invoke_has_a_backend_handler() {
    let root = repo_root();
    let desktop = read(&root.join("src-tauri/src/desktop.rs"))
        .expect("desktop.rs must exist; it owns generate_handler!");
    let handlers = registered_commands(&desktop);
    assert!(
        !handlers.is_empty(),
        "parsed zero handlers from desktop.rs — the parser is stale, fix it before trusting this test"
    );

    let mac = registered_commands(&read(&root.join("src-tauri/src/macos/gui.rs")).unwrap());
    assert!(!mac.is_empty(), "missing macOS handlers");
    let mut invoked = BTreeSet::new();
    let mut unregistered = BTreeSet::new();
    let src = root.join("src");
    let mac_src = src.join("macos");
    let mut stack = vec![src];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_ts = matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("ts") | Some("tsx")
            );
            if !is_ts {
                continue;
            }
            let registry = if path.starts_with(&mac_src) {
                &mac
            } else {
                &handlers
            };
            let text = read(&path).unwrap();
            for name in invoke_names(&text) {
                if !registry.contains(&name) {
                    unregistered.insert(format!("{}: {}", path.display(), name));
                }
                invoked.insert(name);
            }
        }
    }

    assert!(
        !invoked.is_empty(),
        "parsed zero invoke() calls from src/ — the parser is stale"
    );

    assert!(
        unregistered.is_empty(),
        "frontend calls commands with no handler: {:?}",
        unregistered
    );
}

/// `invoke("x")` and `invoke<Type>("x")` are both used in this codebase;
/// the generic form must not hide the command name.
fn invoke_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let needle = b"invoke";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] != needle {
            i += 1;
            continue;
        }
        // Require a word boundary before `invoke`.
        if i > 0 {
            let prev = bytes[i - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                i += needle.len();
                continue;
            }
        }
        let mut j = i + needle.len();
        // Skip a type parameter: `<...>` balanced on angle brackets.
        let ws = |k: &mut usize| {
            while *k < bytes.len() && (bytes[*k] as char).is_whitespace() {
                *k += 1;
            }
        };
        ws(&mut j);
        if j < bytes.len() && bytes[j] == b'<' {
            let mut depth = 0usize;
            while j < bytes.len() {
                match bytes[j] {
                    b'<' => depth += 1,
                    b'>' => {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            ws(&mut j);
        }
        if j < bytes.len() && bytes[j] == b'(' {
            j += 1;
            ws(&mut j);
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let quote = bytes[j];
                j += 1;
                let start = j;
                while j < bytes.len() && bytes[j] != quote {
                    j += 1;
                }
                if j > start {
                    if let Ok(name) = std::str::from_utf8(&bytes[start..j]) {
                        out.push(name.to_string());
                    }
                }
            }
        }
        i = j.max(i + needle.len());
    }
    out
}

/// The three locales are hand-maintained TypeScript objects. `tsc` proves
/// each one satisfies the shared `Translations` interface, so the shapes
/// already match; what it cannot prove is that no key was left as an
/// empty string, which is what a half-finished translation looks like.
#[test]
fn locales_have_no_empty_translation_strings() {
    let root = repo_root();
    let files = ["ru", "en", "uk"];
    let mut problems: Vec<String> = Vec::new();

    for lang in files {
        let path = root.join(format!("src/i18n/{}.ts", lang));
        let Some(text) = read(&path) else {
            problems.push(format!("{}: file missing", lang));
            continue;
        };
        for (line_no, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            // Entries look like: key: "value",  (or 'value')
            let Some(colon) = trimmed.find(':') else {
                continue;
            };
            let key = trimmed[..colon].trim();
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let rest = trimmed[colon + 1..].trim_start();
            let Some(first) = rest.chars().next() else {
                continue;
            };
            if first != '"' && first != '\'' && first != '`' {
                continue;
            }
            let body: String = rest[1..].chars().take_while(|c| *c != first).collect();
            if body.trim().is_empty() {
                problems.push(format!("{}:{} key '{}' is empty", lang, line_no + 1, key));
            }
        }
    }

    assert!(
        problems.is_empty(),
        "empty translations found:\n{}",
        problems.join("\n")
    );
}

#[cfg(test)]
mod invoke_parser_tests {
    use super::*;

    #[test]
    fn parses_plain_and_generic_invoke_calls() {
        let src = r#"
            a = await invoke("plain_one");
            b = await invoke<Foo | null>("generic_one");
            c = await invoke<{ id: string }[]>("generic_obj");
            d = await invoke( 'single_quoted' );
            e = myinvoke("not_a_command");
        "#;
        let names = invoke_names(src);
        assert!(names.contains(&"plain_one".to_string()));
        assert!(names.contains(&"generic_one".to_string()));
        assert!(names.contains(&"generic_obj".to_string()));
        assert!(names.contains(&"single_quoted".to_string()));
        assert!(
            !names.contains(&"not_a_command".to_string()),
            "must not match inside a longer identifier"
        );
    }

    #[test]
    fn parses_registered_command_list() {
        let src = r#"
            .invoke_handler(tauri::generate_handler![
                commands::alpha,
                commands::beta_two,
                commands::gamma,
            ])
        "#;
        let set = registered_commands(src);
        assert!(
            registered_commands("generate_handler![macos_status, macos_stop]")
                .contains("macos_status")
        );
        assert_eq!(set.len(), 3);
        assert!(set.contains("beta_two"));
    }
}
