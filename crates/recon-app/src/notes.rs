//! What the model has said about a repository that is worth keeping between
//! launches: where to start, and the domains it grouped the map into. These
//! are kept as what they came to, not as the reply, so they still read
//! after the code has moved on; a place that no longer exists is left out
//! when they are shown, and the reader decides when to ask again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use recon_ai::cards::{Domain, Lead, Spot, Suggested};
use serde_json::{Value, json};

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Notes {
    pub start: Option<Suggested>,
    pub domains: Vec<Domain>,
    /// What the model said each explained box or function is for, by the
    /// item's key on the map. Shown on the item; checked against what the
    /// code is now whenever the item is selected.
    pub cards: BTreeMap<String, String>,
}

/// How many cards are kept for one repository.
const CARDS: usize = 600;

/// Kept beside the index, never inside the repository.
pub fn path_for(db: &Path) -> PathBuf {
    db.with_extension("guide.json")
}

impl Notes {
    pub fn load(path: &Path) -> Notes {
        let Ok(text) = std::fs::read_to_string(path) else { return Notes::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Notes::default() };
        if v["version"] != 1 {
            return Notes::default();
        }
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let start = v["start"].as_object().map(|s| Suggested {
            about: text(&s["about"]),
            leads: s["leads"]
                .as_array()
                .map(|leads| {
                    leads
                        .iter()
                        .map(|l| Lead {
                            spot: Spot { entry: l["entry"].as_bool().unwrap_or(false), name: text(&l["name"]), path: text(&l["path"]), line: l["line"].as_u64().unwrap_or(0) as u32 },
                            why: text(&l["why"]),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        });
        let domains = v["domains"]
            .as_array()
            .map(|all| {
                all.iter()
                    .map(|d| Domain { name: text(&d["name"]), about: text(&d["about"]), parts: d["parts"].as_array().map(|p| p.iter().map(text).collect()).unwrap_or_default() })
                    .filter(|d| !d.name.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let cards = v["cards"].as_object().map(|o| o.iter().filter_map(|(k, t)| Some((k.clone(), t.as_str()?.to_string()))).collect()).unwrap_or_default();
        Notes { start, domains, cards }
    }

    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        let start = self.start.as_ref().map(|s| {
            let leads: Vec<Value> =
                s.leads.iter().map(|l| json!({ "entry": l.spot.entry, "name": l.spot.name, "path": l.spot.path, "line": l.spot.line, "why": l.why })).collect();
            json!({ "about": s.about, "leads": leads })
        });
        let domains: Vec<Value> = self.domains.iter().map(|d| json!({ "name": d.name, "about": d.about, "parts": d.parts })).collect();
        let cards: BTreeMap<&String, &String> = self.cards.iter().take(CARDS).collect();
        let v = json!({ "version": 1, "start": start, "domains": domains, "cards": cards });
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&v)?)?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_comes_back() {
        let dir = std::env::temp_dir().join(format!("recon-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.guide.json");
        let notes = Notes {
            start: Some(Suggested {
                about: "A search tool.".into(),
                leads: vec![Lead { spot: Spot { entry: true, name: "rg".into(), path: "crates/core/main.rs".into(), line: 43 }, why: "Where it begins.".into() }],
            }),
            domains: vec![Domain { name: "Search".into(), about: "Finds matches.".into(), parts: vec!["crates/core".into(), "crates/searcher".into()] }],
            cards: BTreeMap::from([("crates/core".to_string(), "The program itself.".to_string())]),
        };
        notes.store(&path).unwrap();
        assert_eq!(Notes::load(&path), notes);
        assert_eq!(Notes::load(&dir.join("missing.json")), Notes::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
