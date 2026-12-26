//! What the map remembers about a repository between runs: where the camera
//! was, which boxes were open and how each box's children were arranged, so
//! that everything is where it was left.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::geom::Camera;

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Saved {
    pub camera: Option<Camera>,
    /// Keys of the open items.
    pub open: Vec<String>,
    /// Container key → rows of child keys.
    pub rows: HashMap<String, Vec<Vec<String>>>,
}

/// Kept beside the index, never inside the repository.
pub fn path_for(db: &Path) -> PathBuf {
    db.with_extension("map.json")
}

impl Saved {
    pub fn load(path: &Path) -> Saved {
        let Ok(text) = std::fs::read_to_string(path) else { return Saved::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Saved::default() };
        if v["version"] != 1 {
            return Saved::default();
        }
        let num = |v: &Value| v.as_f64().map(|f| f as f32).filter(|f| f.is_finite());
        let camera = match (num(&v["camera"][0]), num(&v["camera"][1]), num(&v["camera"][2])) {
            (Some(cx), Some(cy), Some(zoom)) if zoom > 0.0 => Some(Camera { cx, cy, zoom }),
            _ => None,
        };
        let strings = |v: &Value| -> Vec<String> {
            v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let rows = v["rows"]
            .as_object()
            .map(|o| o.iter().map(|(k, rows)| (k.clone(), rows.as_array().map(|r| r.iter().map(strings).collect()).unwrap_or_default())).collect())
            .unwrap_or_default();
        Saved { camera, open: strings(&v["open"]), rows }
    }

    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        let v = json!({
            "version": 1,
            "camera": self.camera.map(|c| vec![c.cx, c.cy, c.zoom]),
            "open": self.open,
            "rows": self.rows,
        });
        // Written whole under another name first, so a crash cannot leave half a file.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&v)?)?;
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
        let saved = Saved {
            camera: Some(Camera { cx: 12.5, cy: -40.0, zoom: 0.75 }),
            open: vec!["crates".into(), "crates/core/main.rs#run".into()],
            rows: HashMap::from([(String::new(), vec![vec!["a".into(), "b".into()], vec!["c".into()]])]),
        };
        saved.store(&path).unwrap();
        assert_eq!(Saved::load(&path), saved);
        assert_eq!(Saved::load(&dir.join("missing.json")), Saved::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
