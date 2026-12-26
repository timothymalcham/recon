//! The few things the app reads from disk about itself: settings a person
//! may write by hand, and the folder that was open last.
//!
//! `settings.json` in Recon's data folder may hold `codex` (the one Codex
//! binary Recon may run), `model` and `token_cap` (the most tokens a session
//! may use). An app started from the Finder has no environment to speak of,
//! so this file is how those are set there. `RECON_CODEX`, `RECON_MODEL`
//! and `RECON_TOKEN_CAP` win over it when they are set.

use std::path::{Path, PathBuf};

use recon_core::index::data_dir;
use serde_json::{Value, json};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Settings {
    pub codex: Option<PathBuf>,
    pub model: Option<String>,
    pub token_cap: Option<i64>,
}

impl Settings {
    pub fn load() -> Settings {
        let text = std::fs::read_to_string(data_dir().join("settings.json")).unwrap_or_default();
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Settings::read(&text, env("RECON_CODEX").is_some(), env("RECON_MODEL"), env("RECON_TOKEN_CAP"))
    }

    /// `codex_named` is true when the environment names the Codex to run:
    /// then the session finds it there and the file's choice is not used.
    fn read(text: &str, codex_named: bool, model: Option<String>, cap: Option<String>) -> Settings {
        let file: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        let word = |key: &str| file.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        Settings {
            codex: if codex_named { None } else { word("codex").map(|p| home(&p)) },
            model: model.or_else(|| word("model")),
            token_cap: cap.and_then(|v| v.parse().ok()).or_else(|| file.get("token_cap").and_then(Value::as_i64)).filter(|n| *n > 0),
        }
    }
}

/// A path as a person writes it: `~/` is their home folder.
fn home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

/// The folder that was open when the app was last used, if it is still there.
pub fn last_folder() -> Option<PathBuf> {
    let state: Value = serde_json::from_str(&std::fs::read_to_string(state_path()).ok()?).ok()?;
    let folder = PathBuf::from(state.get("last_folder")?.as_str()?);
    folder.is_dir().then_some(folder)
}

pub fn remember_folder(folder: &Path) {
    let path = state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, json!({ "last_folder": folder }).to_string());
}

/// The folder a `file://` address names, as the system hands one over when
/// a folder is dropped on the app or picked from its recent items.
pub fn folder_of_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((a * 16 + b) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let path = PathBuf::from(String::from_utf8(out).ok()?);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_the_file() {
        let file = r#"{ "codex": "/opt/codex", "model": "m-file", "token_cap": 50000 }"#;
        let from_file = Settings::read(file, false, None, None);
        assert_eq!(from_file, Settings { codex: Some("/opt/codex".into()), model: Some("m-file".into()), token_cap: Some(50_000) });
        let from_env = Settings::read(file, true, Some("m-env".into()), Some("900".into()));
        assert_eq!(from_env, Settings { codex: None, model: Some("m-env".into()), token_cap: Some(900) });
        // A file that is missing, empty or broken changes nothing.
        assert_eq!(Settings::read("", false, None, None), Settings::default());
        assert_eq!(Settings::read("{ not json", false, None, None), Settings::default());
        assert_eq!(Settings::read(r#"{ "token_cap": 0, "model": "" }"#, false, None, None), Settings::default());
    }

    #[test]
    fn a_file_address_becomes_a_path() {
        assert_eq!(folder_of_url("file:///Users/me/My%20Code/app/"), Some(PathBuf::from("/Users/me/My Code/app/")));
        assert_eq!(folder_of_url("file://localhost/tmp/x"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(folder_of_url("file:///tmp/100%"), Some(PathBuf::from("/tmp/100%")));
        assert_eq!(folder_of_url("https://example.com/x"), None);
    }
}
