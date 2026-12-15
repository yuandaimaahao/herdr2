//! Private lifecycle metadata. Never exposed in coordinator or worker task payloads.
use super::*;
use crate::drove::retention::Checkout;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::drove) struct OrphanCheckout {
    pub run_id: String,
    pub path: String,
    pub reason: String,
    #[serde(default)]
    pub discovered_at: String,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Ledger {
    #[serde(default)]
    retired: BTreeMap<String, Checkout>,
    #[serde(default)]
    checkpoints: BTreeMap<String, Option<String>>,
    #[serde(default)]
    orphans: BTreeMap<String, OrphanCheckout>,
}

impl Store {
    pub(in crate::drove) fn record_checkpoint(&self, id: &str, reference: Option<&str>) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.data.checkouts.checkpoints.insert(id.to_owned(), reference.map(str::to_owned));
        let snapshot = g.dirty_then_snapshot();
        drop(g);
        self.write_snapshot(snapshot).map_err(|e| e.to_string())
    }

    pub(in crate::drove) fn checkpoint_ref(&self, id: &str) -> Option<String> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Prior releases only used the attempt ID as the recovery ref suffix.
        g.data.checkouts.checkpoints.get(id).cloned().unwrap_or_else(|| Some(id.to_owned()))
    }

    pub(in crate::drove) fn retired(&self) -> Vec<Checkout> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).data.checkouts.retired.values().cloned().collect()
    }

    pub(in crate::drove) fn save_checkout(&self, entry: Checkout, insert_only: bool) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let key = entry.path.clone();
        if insert_only && g.data.checkouts.retired.contains_key(&key) {
            return Ok(());
        }
        g.data.checkouts.orphans.remove(&key);
        if entry.state == "released" && entry.refs.is_empty() {
            g.data.checkouts.retired.remove(&key);
        } else {
            g.data.checkouts.retired.insert(key, entry);
        }
        let snapshot = g.dirty_then_snapshot();
        drop(g);
        self.write_snapshot(snapshot).map_err(|e| e.to_string())
    }

    pub(in crate::drove) fn orphans(&self) -> Vec<OrphanCheckout> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).data.checkouts.orphans.values().cloned().collect()
    }

    pub(in crate::drove) fn replace_orphans(&self, entries: Vec<OrphanCheckout>) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = BTreeMap::new();
        for mut e in entries {
            if let Some(prev) = g.data.checkouts.orphans.get(&e.path)
                && prev.run_id == e.run_id
                && prev.reason == e.reason
            {
                e.discovered_at = prev.discovered_at.clone();
            }
            next.insert(e.path.clone(), e);
        }
        if g.data.checkouts.orphans == next {
            return Ok(());
        }
        g.data.checkouts.orphans = next;
        let snapshot = g.dirty_then_snapshot();
        drop(g);
        self.write_snapshot(snapshot).map_err(|e| e.to_string())
    }
}
