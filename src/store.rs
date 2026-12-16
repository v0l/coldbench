//! Settings, behind one small interface.
//!
//! The window changes a setting at run time and the change lands in the store: a JSON file in the
//! wallet folder, written on every change, read on every start. The store is the source of truth
//! while the app runs, and a `config.json` beside it is the seed: when there is no store yet and
//! that file exists, it is read once and left where it is, so a fresh install of an older build
//! keeps its settings. The app never writes settings back into the seed file.
//!
//! Everything the store can do is here (get, set, list, export, import) so the CLI, the window and
//! a test all go through the same code, and the engine can change without touching them. Tests take
//! a sandbox folder, never the real one. The store holds no key and no password: the wallet file is
//! encrypted with its own password and the key is never written down.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use crate::units::Unit;

pub const FILE: &str = "config.json";
pub const SEED: &str = "config.seed.json";

/// The data folder, `~/.local/share/coldbench`, moving the folder over from when the app was
/// called wallet. It lives here so the library and the binary agree on where the store is.
pub fn data_dir() -> Option<PathBuf> {
    let base = dirs::data_dir()?;
    let new = base.join("coldbench");
    let old = base.join("wallet");
    if !new.exists() && old.join("wallets").is_dir() && std::fs::rename(&old, &new).is_err() {
        return Some(old);
    }
    Some(new)
}

/// What a person can change in the window, and what `config get|set` reads and writes.
///
/// Adding a field: give it a `#[serde(default)]` or a default function, so a store written by an
/// older build still reads.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Settings {
    /// What amounts are shown in, `btc` or `sats`.
    #[serde(default, deserialize_with = "unit")]
    pub unit: Unit,
    /// The currency to show values in; none asks no one for a price.
    #[serde(default)]
    pub fiat: Option<String>,
    /// The wallet that was open last, by file name.
    #[serde(default)]
    pub last: Option<String>,
    /// What the log writes. Nothing here is `COLD_BENCH_LOG` or `RUST_LOG`, then `info`.
    #[serde(default)]
    pub log_level: Option<String>,
    /// How many requests a sync runs at once across all servers.
    #[serde(default)]
    pub parallel: u32,
    /// Show the price of a bitcoin beside amounts, when a currency is chosen.
    #[serde(default = "default_worth")]
    pub worth: bool,
    /// Spread a sync over the public servers, one address to one operator.
    #[serde(default = "default_spread")]
    pub spread: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            unit: Unit::default(),
            fiat: None,
            last: None,
            log_level: None,
            parallel: default_parallel(),
            worth: default_worth(),
            spread: default_spread(),
        }
    }
}

/// The unit as a person writes it, `btc` or `sats`, or the older build's `Btc` and `Sats`.
fn unit<'de, D>(d: D) -> Result<Unit, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let text = String::deserialize(d)?;
    Unit::named(&text).ok_or_else(|| serde::de::Error::custom(format!("{text} is not btc or sats")))
}

impl serde::Serialize for Settings {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut out = s.serialize_struct("Settings", 7)?;
        out.serialize_field("unit", self.unit.word())?;
        out.serialize_field("fiat", &self.fiat)?;
        out.serialize_field("last", &self.last)?;
        out.serialize_field("log_level", &self.log_level)?;
        out.serialize_field("parallel", &self.parallel)?;
        out.serialize_field("worth", &self.worth)?;
        out.serialize_field("spread", &self.spread)?;
        out.end()
    }
}

fn default_parallel() -> u32 {
    8
}

fn default_worth() -> bool {
    true
}

fn default_spread() -> bool {
    true
}

/// Every setting there is, in the order they are listed.
pub fn keys() -> Vec<String> {
    serde_json::to_value(Settings::default())
        .ok()
        .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
        .unwrap_or_default()
}

fn known(key: &str) -> bool {
    keys().iter().any(|k| k == key)
}

pub struct Store {
    path: PathBuf,
    settings: Settings,
    seeded: bool,
}

impl Store {
    /// The store in `dir`, seeded from the seed file beside it when there is no store yet.
    pub fn open(dir: &Path) -> Store {
        let path = dir.join(FILE);
        let mut s = Self::at(&path);
        if s.seeded {
            if let Err(e) = write(&path, &s.settings) {
                tracing::warn!(why = %crate::redact::text(&e), "the settings seed could not be written into the store");
            }
        }
        s
    }

    /// The store at `path`, seeded from the seed file beside it when there is no store yet.
    pub fn at(path: impl AsRef<Path>) -> Store {
        let path = path.as_ref().to_path_buf();
        match read(&path) {
            Ok(settings) => Store { path, settings, seeded: false },
            Err(_) => {
                let seed = path.with_file_name(SEED);
                match read(&seed) {
                    Ok(settings) => {
                        tracing::info!(path = %seed.display(), "the settings seed was read once");
                        Store { path, settings, seeded: true }
                    }
                    Err(_) => Store { path, settings: Settings::default(), seeded: false },
                }
            }
        }
    }

    /// Whether the settings came from the seed file rather than from a store.
    pub fn seeded(&self) -> bool {
        self.seeded
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Change settings and write them.
    pub fn update(&mut self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        f(&mut self.settings);
        write(&self.path, &self.settings)
    }

    /// One setting as JSON, for `config get`.
    pub fn get(&self, key: &str) -> Result<serde_json::Value, String> {
        let value = serde_json::to_value(&self.settings).map_err(|e| e.to_string())?;
        value.get(key).cloned().ok_or_else(|| format!("no setting called {key}, one of: {}", keys().join(", ")))
    }

    /// Change one setting from its text, as `config set` takes it.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let parsed: serde_json::Value = serde_json::from_str(value).map_err(|_| "that is not JSON, write true, false, a number or \"text\"".to_string())?;
        if !known(key) {
            return Err(format!("no setting called {key}, one of: {}", keys().join(", ")));
        }
        let mut whole = serde_json::to_value(self.settings.clone()).map_err(|e| e.to_string())?;
        whole[key] = parsed;
        self.settings = serde_json::from_value(whole).map_err(|e| format!("{key}: {e}"))?;
        write(&self.path, &self.settings)
    }

    /// Every setting and its value, for `config export`.
    pub fn export(&self) -> serde_json::Value {
        serde_json::to_value(&self.settings).unwrap_or(serde_json::Value::Null)
    }

    /// Take settings from a string, keep the ones it does not mention, and write. The settings it
    /// does not know are named and refused, and nothing changes.
    pub fn import(&mut self, text: &str) -> Result<usize, String> {
        let came: BTreeMap<String, serde_json::Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let unknown: Vec<String> = came.keys().filter(|k| !known(k)).cloned().collect();
        if !unknown.is_empty() {
            return Err(format!("these are not settings: {}, nothing was changed", unknown.join(", ")));
        }
        let mut whole = serde_json::to_value(self.settings.clone()).map_err(|e| e.to_string())?;
        for (k, v) in came {
            whole[k] = v;
        }
        self.settings = serde_json::from_value(whole).map_err(|e| format!("those settings do not fit: {e}"))?;
        write(&self.path, &self.settings)?;
        Ok(keys().len())
    }
}

fn read(p: &Path) -> Result<Settings, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

/// Write settings to a file, beside it and renamed over, so a crash leaves the old copy.
pub fn write(p: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("cb-store-{name}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_change_is_written_and_read_back() {
        let d = sandbox("round");
        let mut s = Store::open(&d);
        assert_eq!(s.settings(), &Settings::default());
        s.set("unit", "\"sats\"").unwrap();
        s.update(|x| x.fiat = Some("EUR".into())).unwrap();
        drop(s);
        let again = Store::open(&d);
        assert_eq!(again.settings().unit, Unit::Sats);
        assert_eq!(again.settings().fiat.as_deref(), Some("EUR"));
        assert_eq!(again.get("parallel").unwrap(), serde_json::json!(8));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn an_unknown_key_is_named_and_a_bad_value_is_refused() {
        let d = sandbox("bad");
        let mut s = Store::open(&d);
        let e = s.set("colour", "\"red\"").unwrap_err();
        assert!(e.contains("colour"), "{e}");
        assert!(s.set("unit", "\"rubbish\"").is_err());
        assert!(s.set("parallel", "\"eight\"").is_err());
        assert_eq!(s.settings(), &Settings::default());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_seed_file_is_read_once_and_left_alone() {
        let d = sandbox("seed");
        std::fs::write(
            d.join(SEED),
            r#"{"unit":"sats","fiat":"GBP","last":"old.json","log_level":"debug","parallel":4,"worth":false,"spread":false}"#,
        )
        .unwrap();
        let s = Store::open(&d);
        assert_eq!(s.settings().unit, Unit::Sats);
        assert_eq!(s.settings().fiat.as_deref(), Some("GBP"));
        assert_eq!(s.settings().last.as_deref(), Some("old.json"));
        assert_eq!(s.settings().log_level.as_deref(), Some("debug"));
        assert_eq!(s.settings().parallel, 4);
        assert!(!s.settings().worth);
        assert!(!s.settings().spread);
        assert!(d.join(SEED).exists(), "the seed file is left in place");
        assert!(s.path().exists(), "and the store is written from it");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_store_that_exists_is_not_seeded_over() {
        let d = sandbox("both");
        std::fs::write(d.join(SEED), r#"{"unit":"sats"}"#).unwrap();
        std::fs::write(d.join(FILE), r#"{"unit":"btc","fiat":"JPY"}"#).unwrap();
        let s = Store::open(&d);
        assert_eq!(s.settings().unit, Unit::Btc);
        assert_eq!(s.settings().fiat.as_deref(), Some("JPY"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn an_old_store_without_the_new_fields_still_reads() {
        let d = sandbox("old");
        std::fs::write(d.join(FILE), r#"{"unit":"sats","parallel":0}"#).unwrap();
        let s = Store::open(&d);
        assert_eq!(s.settings().unit, Unit::Sats);
        assert_eq!(s.settings().parallel, 0, "what the store holds is kept, not replaced");
        assert!(s.settings().worth);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_round_trip_through_export_and_import_keeps_what_it_mentions() {
        let d = sandbox("trip");
        let mut s = Store::open(&d);
        s.set("unit", "\"sats\"").unwrap();
        let exported = serde_json::to_string(&s.export()).unwrap();
        let other_dir = sandbox("trip-other");
        let mut other = Store::open(&other_dir);
        assert_eq!(other.import(&exported).unwrap(), keys().len());
        assert_eq!(other.settings().unit, Unit::Sats);
        assert_eq!(other.settings().parallel, 8);
        let e = other.import(r#"{"unit":"sats","colour":"red"}"#).unwrap_err();
        assert!(e.contains("colour"), "{e}");
        assert_eq!(other.settings().unit, Unit::Sats);
        std::fs::remove_dir_all(&d).ok();
        std::fs::remove_dir_all(&other_dir).ok();
    }

    /// Every setting the store has must be one the CLI can name, and one a `--json` export carries.
    #[test]
    fn every_setting_is_named_and_exported() {
        let d = sandbox("keys");
        let s = Store::open(&d);
        let all = keys();
        assert_eq!(all.len(), 7, "{all:?}");
        for k in &all {
            assert!(s.get(k).is_ok(), "{k}");
            assert!(s.export().get(k).is_some(), "{k}");
        }
        std::fs::remove_dir_all(&d).ok();
    }

    /// A store written by an older build holds `Btc` and `Sats`, and a person writes `btc`.
    #[test]
    fn the_unit_is_read_either_way_and_written_as_a_word() {
        let d = sandbox("unit");
        std::fs::write(d.join(FILE), r#"{"unit":"Sats"}"#).unwrap();
        let s = Store::open(&d);
        assert_eq!(s.settings().unit, Unit::Sats);
        assert_eq!(s.get("unit").unwrap(), serde_json::json!("sats"));
        let mut again = Store::open(&d);
        again.set("unit", "\"btc\"").unwrap();
        assert_eq!(again.settings().unit, Unit::Btc);
        assert!(again.set("unit", "\"ether\"").is_err());
        std::fs::remove_dir_all(&d).ok();
    }
}