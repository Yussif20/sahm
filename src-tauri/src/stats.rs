//! How much Sahm downloaded per day, for the numbers under the speed graph.
//!
//! Once a second the app hands over every download's byte count; growth
//! since the last look is added to today's total. Kept in `<data>/stats.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// "YYYY-MM-DD" (local time) → bytes.
    days: BTreeMap<String, u64>,
}

pub struct Stats {
    path: PathBuf,
    saved: Mutex<Saved>,
    /// Byte count of each download at the last look.
    seen: Mutex<HashMap<String, u64>>,
    dirty: Mutex<u32>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub today: u64,
    pub month: u64,
    pub all: u64,
    /// The last 7 days, oldest first (today last).
    pub week: Vec<u64>,
}

impl Stats {
    pub fn load(path: PathBuf) -> Self {
        let saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { path, saved: Mutex::new(saved), seen: Mutex::new(HashMap::new()), dirty: Mutex::new(0) }
    }

    /// `downloads`: id → bytes downloaded so far. A download seen for the
    /// first time only sets its starting point (so restarting Sahm, or bytes
    /// already on disk, don't count twice).
    pub fn sample(&self, today: &str, downloads: impl IntoIterator<Item = (String, u64)>) -> u64 {
        let mut seen = self.seen.lock().unwrap();
        let mut grew = 0;
        let mut now = HashMap::new();
        for (id, bytes) in downloads {
            if let Some(&before) = seen.get(&id) {
                grew += bytes.saturating_sub(before);
            }
            now.insert(id, bytes);
        }
        *seen = now;
        if grew > 0 {
            *self.saved.lock().unwrap().days.entry(today.to_string()).or_default() += grew;
            *self.dirty.lock().unwrap() += 1;
        }
        // Written every 30 changes, and by `save` when Sahm closes.
        if *self.dirty.lock().unwrap() >= 30 {
            self.save();
        }
        grew
    }

    pub fn save(&self) {
        let json = serde_json::to_vec(&*self.saved.lock().unwrap());
        if let Ok(json) = json {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, &self.path);
            }
        }
        *self.dirty.lock().unwrap() = 0;
    }

    /// `days`: the last 7 days as "YYYY-MM-DD", oldest first (today last).
    pub fn totals(&self, days: &[String]) -> Totals {
        let saved = self.saved.lock().unwrap();
        let today = days.last().cloned().unwrap_or_default();
        let month = today.get(..7).unwrap_or("");
        Totals {
            today: saved.days.get(&today).copied().unwrap_or(0),
            month: saved.days.iter().filter(|(d, _)| d.starts_with(month) && !month.is_empty()).map(|(_, b)| b).sum(),
            all: saved.days.values().sum(),
            week: days.iter().map(|d| saved.days.get(d).copied().unwrap_or(0)).collect(),
        }
    }
}

/// The last 7 local dates, oldest first.
pub fn last_days() -> Vec<String> {
    let today = chrono::Local::now().date_naive();
    (0..7).rev().map(|n| (today - chrono::Days::new(n)).format("%Y-%m-%d").to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_growth_only() {
        let dir = std::env::temp_dir().join(format!("sahm-stats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Stats::load(dir.join("stats.json"));
        // First look: starting points only.
        assert_eq!(s.sample("2026-12-19", [("a".into(), 500), ("b".into(), 100)]), 0);
        assert_eq!(s.sample("2026-12-19", [("a".into(), 800), ("b".into(), 100)]), 300);
        // A new download counts from its first look; a removed one is forgotten.
        assert_eq!(s.sample("2026-12-20", [("a".into(), 1000), ("c".into(), 50)]), 200);
        assert_eq!(s.sample("2026-12-20", [("a".into(), 1000), ("c".into(), 150)]), 100);
        // A download that restarts from zero doesn't go negative.
        assert_eq!(s.sample("2026-12-20", [("a".into(), 10), ("c".into(), 150)]), 0);
        s.save();

        let again = Stats::load(dir.join("stats.json"));
        let days: Vec<String> = (14..=20).map(|d| format!("2026-12-{d}")).collect();
        let t = again.totals(&days);
        assert_eq!((t.today, t.month, t.all), (300, 600, 600));
        assert_eq!(t.week, vec![0, 0, 0, 0, 0, 300, 300]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
