use crate::units::Unit;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "config.json";
pub const SEED: &str = "config.seed.json";

pub fn data_dir() -> Option<PathBuf> {
    let base = dirs::data_dir()?;
    let new = base.join("coldbench");
    let old = base.join("wallet");
    if !new.exists() && old.join("wallets").is_dir() && std::fs::rename(&old, &new).is_err() {
        return Some(old);
    }
    Some(new)
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct Settings {
    #[serde(default, deserialize_with = "unit")]
    pub unit: Unit,
    #[serde(default)]
    pub fiat: Option<String>,
    #[serde(default)]
    pub last: Option<String>,
    #[serde(default)]
    pub log_level: Option<String>,
    #[serde(default)]
    pub parallel: u32,
    #[serde(default = "default_worth")]
    pub worth: bool,
    #[serde(default = "default_spread")]
    pub spread: bool,
    #[serde(default = "default_log_keep")]
    pub log_keep: u32,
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
            log_keep: default_log_keep(),
        }
    }
}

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
        let mut out = s.serialize_struct("Settings", 8)?;
        out.serialize_field("unit", self.unit.word())?;
        out.serialize_field("fiat", &self.fiat)?;
        out.serialize_field("last", &self.last)?;
        out.serialize_field("log_level", &self.log_level)?;
        out.serialize_field("parallel", &self.parallel)?;
        out.serialize_field("worth", &self.worth)?;
        out.serialize_field("spread", &self.spread)?;
        out.serialize_field("log_keep", &self.log_keep)?;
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

fn default_log_keep() -> u32 {
    5
}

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
    pub fn open(dir: &Path) -> Store {
        let path = dir.join(FILE);
        let s = Self::at(&path);
        if s.seeded
            && let Err(e) = write(&path, &s.settings)
        {
            tracing::warn!(why = %crate::redact::text(&e), "the settings seed could not be written into the store");
        }
        s
    }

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

    pub fn seeded(&self) -> bool {
        self.seeded
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn update(&mut self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        f(&mut self.settings);
        write(&self.path, &self.settings)
    }

    pub fn get(&self, key: &str) -> Result<serde_json::Value, String> {
        let value = serde_json::to_value(&self.settings).map_err(|e| e.to_string())?;
        value
            .get(key)
            .cloned()
            .ok_or_else(|| format!("no setting called {key}, one of: {}", keys().join(", ")))
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let parsed: serde_json::Value = serde_json::from_str(value)
            .map_err(|_| "that is not JSON, write true, false, a number or \"text\"".to_string())?;
        if !known(key) {
            return Err(format!("no setting called {key}, one of: {}", keys().join(", ")));
        }
        let mut whole = serde_json::to_value(self.settings.clone()).map_err(|e| e.to_string())?;
        whole[key] = parsed;
        self.settings = serde_json::from_value(whole).map_err(|e| format!("{key}: {e}"))?;
        write(&self.path, &self.settings)
    }

    pub fn export(&self) -> serde_json::Value {
        serde_json::to_value(&self.settings).unwrap_or(serde_json::Value::Null)
    }

    pub fn import(&mut self, text: &str) -> Result<usize, String> {
        let came: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(text).map_err(|e| e.to_string())?;
        let unknown: Vec<String> = came.keys().filter(|k| !known(k)).cloned().collect();
        if !unknown.is_empty() {
            return Err(format!(
                "these are not settings: {}, nothing was changed",
                unknown.join(", ")
            ));
        }
        let mut whole = serde_json::to_value(self.settings.clone()).map_err(|e| e.to_string())?;
        for (k, v) in came {
            whole[k] = v;
        }
        self.settings =
            serde_json::from_value(whole).map_err(|e| format!("those settings do not fit: {e}"))?;
        write(&self.path, &self.settings)?;
        Ok(keys().len())
    }
}

fn read(p: &Path) -> Result<Settings, String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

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
fn unique() -> u64 {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) * 1_000_003 + std::process::id() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("cb-store-{name}-{}", unique()));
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

    #[test]
    fn every_setting_is_named_and_exported() {
        let d = sandbox("keys");
        let s = Store::open(&d);
        let all = keys();
        assert_eq!(all.len(), 8, "{all:?}");
        for k in &all {
            assert!(s.get(k).is_ok(), "{k}");
            assert!(s.export().get(k).is_some(), "{k}");
        }
        std::fs::remove_dir_all(&d).ok();
    }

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
