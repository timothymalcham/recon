//! The few things the app reads from disk about itself: settings a person
//! may write by hand, and the folder that was open last.
//!
//! `settings.json` in Recon's data folder may hold `codex` (the one Codex
//! binary Recon may run), `model`, `token_cap` (the most tokens a session
//! may use), `theme` (`system`, `light` or `dark`) and `motion` (`system`,
//! `reduced` or `full`). An app started from the Finder has no environment
//! to speak of, so this file is how those are set there; the window's
//! Settings panel writes the last three. `RECON_CODEX`, `RECON_MODEL` and
//! `RECON_TOKEN_CAP` win over the file when they are set.

use std::path::{Path, PathBuf};

use recon_core::index::data_dir;
use serde_json::{Value, json};

/// A choice that can be left to the system.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Choice {
    #[default]
    System,
    /// Light, or reduced motion.
    On,
    /// Dark, or full motion.
    Off,
}

impl Choice {
    fn read(word: Option<&str>, on: &str, off: &str) -> Choice {
        match word {
            Some(w) if w == on => Choice::On,
            Some(w) if w == off => Choice::Off,
            _ => Choice::System,
        }
    }

    fn word(self, on: &'static str, off: &'static str) -> &'static str {
        match self {
            Choice::System => "system",
            Choice::On => on,
            Choice::Off => off,
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Settings {
    pub codex: Option<PathBuf>,
    pub model: Option<String>,
    pub token_cap: Option<i64>,
    /// The token limit came from the environment, which the panel cannot change.
    pub cap_fixed: bool,
    /// Light (`On`), dark (`Off`) or as the system is.
    pub theme: Choice,
    /// Reduced motion (`On`), full (`Off`) or as the system asks.
    pub motion: Choice,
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
            cap_fixed: cap.is_some(),
            token_cap: cap.and_then(|v| v.parse().ok()).or_else(|| file.get("token_cap").and_then(Value::as_i64)).filter(|n| *n > 0),
            theme: Choice::read(file.get("theme").and_then(Value::as_str), "light", "dark"),
            motion: Choice::read(file.get("motion").and_then(Value::as_str), "reduced", "full"),
        }
    }

    /// Writes what the panel can change, leaving everything else in the
    /// file as it was, a hand-written `codex` or `model` included.
    pub fn save(&self) -> std::io::Result<()> {
        let path = data_dir().join("settings.json");
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, self.written_into(&before))
    }

    fn written_into(&self, before: &str) -> String {
        let mut file = match serde_json::from_str(before) {
            Ok(Value::Object(map)) => map,
            _ => serde_json::Map::new(),
        };
        file.insert("theme".into(), json!(self.theme.word("light", "dark")));
        file.insert("motion".into(), json!(self.motion.word("reduced", "full")));
        // A limit the environment set is not the file's to record.
        if !self.cap_fixed {
            match self.token_cap {
                Some(cap) => file.insert("token_cap".into(), json!(cap)),
                None => file.remove("token_cap"),
            };
        }
        serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_default() + "\n"
    }
}

/// Whether macOS is set to reduce motion (System Settings, Accessibility, Display).
#[cfg(target_os = "macos")]
pub fn system_reduces_motion() -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: both are plain messages to AppKit objects, sent on the main
    // thread, where the app's drawing and settings code runs.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        if workspace.is_null() {
            return false;
        }
        msg_send![workspace, accessibilityDisplayShouldReduceMotion]
    }
}

#[cfg(not(target_os = "macos"))]
pub fn system_reduces_motion() -> bool {
    false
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
        assert_eq!(from_file, Settings { codex: Some("/opt/codex".into()), model: Some("m-file".into()), token_cap: Some(50_000), ..Settings::default() });
        let from_env = Settings::read(file, true, Some("m-env".into()), Some("900".into()));
        assert_eq!(from_env, Settings { codex: None, model: Some("m-env".into()), token_cap: Some(900), cap_fixed: true, ..Settings::default() });
        // A file that is missing, empty or broken changes nothing.
        assert_eq!(Settings::read("", false, None, None), Settings::default());
        assert_eq!(Settings::read("{ not json", false, None, None), Settings::default());
        assert_eq!(Settings::read(r#"{ "token_cap": 0, "model": "" }"#, false, None, None), Settings::default());
    }

    #[test]
    fn saving_keeps_what_the_panel_does_not_own() {
        let before = r#"{ "codex": "~/bin/codex", "model": "m", "token_cap": 50000, "note": "mine" }"#;
        let mut settings = Settings::read(before, false, None, None);
        settings.theme = Choice::On;
        settings.motion = Choice::Off;
        settings.token_cap = None;
        let after = settings.written_into(before);
        let again = Settings::read(&after, false, None, None);
        assert_eq!((again.theme, again.motion, again.token_cap), (Choice::On, Choice::Off, None));
        assert_eq!(again.model.as_deref(), Some("m"));
        assert!(after.contains("\"note\": \"mine\"") && after.contains("~/bin/codex"));
        // A limit from the environment is left out of the file, and the file's own stays.
        let fixed = Settings::read(before, false, None, Some("900".into()));
        assert!(fixed.written_into(before).contains("50000"));
        assert_eq!(Settings::read("", false, None, None).written_into("not json").matches("system").count(), 2);
    }

    #[test]
    fn a_file_address_becomes_a_path() {
        assert_eq!(folder_of_url("file:///Users/me/My%20Code/app/"), Some(PathBuf::from("/Users/me/My Code/app/")));
        assert_eq!(folder_of_url("file://localhost/tmp/x"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(folder_of_url("file:///tmp/100%"), Some(PathBuf::from("/tmp/100%")));
        assert_eq!(folder_of_url("https://example.com/x"), None);
    }
}
