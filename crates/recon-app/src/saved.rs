//! What the map remembers about a repository between runs: the part of the
//! code it was looking into, so that it opens where it was left.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Saved {
    /// The key of the item looked into, and whether it was at its small parts.
    pub focus: String,
    pub rest: bool,
}

/// Kept beside the index, never inside the repository.
pub fn path_for(db: &Path) -> PathBuf {
    db.with_extension("map.json")
}

impl Saved {
    pub fn load(path: &Path) -> Saved {
        let Ok(text) = std::fs::read_to_string(path) else { return Saved::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Saved::default() };
        // Version 1 kept where the camera was over a map that is no longer drawn.
        if v["version"] != 2 {
            return Saved::default();
        }
        Saved { focus: v["focus"].as_str().unwrap_or("").to_string(), rest: v["rest"] == true }
    }

    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        // Written whole under another name first, so a crash cannot leave half a file.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json!({ "version": 2, "focus": self.focus, "rest": self.rest }).to_string())?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_stored_comes_back() {
        let dir = std::env::temp_dir().join(format!("recon-saved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.map.json");
        let saved = Saved { focus: "crates/core/main.rs".into(), rest: true };
        saved.store(&path).unwrap();
        assert_eq!(Saved::load(&path), saved);
        assert_eq!(Saved::load(&dir.join("missing.json")), Saved::default());
        std::fs::write(&path, r#"{"version":1,"camera":[1,2,3],"open":["a"],"rows":{}}"#).unwrap();
        assert_eq!(Saved::load(&path), Saved::default(), "one from an older map is passed over");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
