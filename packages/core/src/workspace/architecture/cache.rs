//! Cached architecture models and the per-workspace compiler cancellation slot.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::{PlanningScope, ViewInfo};

const STATE_UNAVAILABLE: &str = "Architecture state is unavailable.";
const SUPERSEDED: &str = "Architecture load was superseded by a newer request.";

#[derive(Clone, Debug)]
pub(crate) struct CachedModel {
    pub(super) workspace: String,
    pub(super) root: String,
    pub(super) digest: String,
    pub(super) model: Arc<Value>,
    pub(super) views: Arc<Vec<ViewInfo>>,
}

#[derive(Default)]
pub struct ArchitectureCache {
    pub(super) cached: HashMap<(String, String), CachedModel>,
    pub(super) loads: HashMap<String, LoadSlot>,
    /// Last model root loaded in the Architecture panel for each workspace.
    pub(super) selected: HashMap<String, PlanningScope>,
    pub(super) generation: u64,
}

impl ArchitectureCache {
    fn owns_slot(&self, workspace: &str, generation: u64) -> bool {
        self.loads
            .get(workspace)
            .is_some_and(|slot| slot.generation == generation)
    }

    fn release_slot(&mut self, workspace: &str, generation: u64) {
        if self.owns_slot(workspace, generation) {
            self.loads.remove(workspace);
        }
    }

    /// The model currently selected in the Architecture panel, if any.
    pub(crate) fn selection(&self, workspace: &str) -> Option<PlanningScope> {
        self.selected.get(workspace).cloned()
    }
}

pub(super) struct LoadSlot {
    pub(super) generation: u64,
    pub(super) cancel: Arc<AtomicBool>,
}

/// One architecture load attempt. Creating it supersedes any older attempt and
/// dropping it releases the cancellation slot when this attempt still owns it.
pub(crate) struct LoadTicket {
    shared: Arc<crate::AppState>,
    pub(super) workspace: String,
    pub(super) generation: u64,
    pub(super) cancel: Arc<AtomicBool>,
}

impl LoadTicket {
    pub(super) fn new(shared: Arc<crate::AppState>, workspace: String) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = {
            let mut cache = shared
                .architecture
                .lock()
                .map_err(|_| STATE_UNAVAILABLE.to_string())?;
            if let Some(previous) = cache.loads.remove(&workspace) {
                previous.cancel.store(true, Ordering::SeqCst);
            }
            cache.generation = cache.generation.wrapping_add(1);
            let generation = cache.generation;
            cache.loads.insert(
                workspace.clone(),
                LoadSlot {
                    generation,
                    cancel: cancel.clone(),
                },
            );
            generation
        };
        Ok(Self {
            shared,
            workspace,
            generation,
            cancel,
        })
    }

    pub(super) fn require_current(&self) -> Result<(), String> {
        let cache = self
            .shared
            .architecture
            .lock()
            .map_err(|_| STATE_UNAVAILABLE.to_string())?;
        self.require_in(&cache)
    }

    fn require_in(&self, cache: &ArchitectureCache) -> Result<(), String> {
        if cache.owns_slot(&self.workspace, self.generation) {
            Ok(())
        } else {
            Err(SUPERSEDED.into())
        }
    }
}

impl Drop for LoadTicket {
    fn drop(&mut self) {
        if let Ok(mut cache) = self.shared.architecture.lock() {
            cache.release_slot(&self.workspace, self.generation);
        }
    }
}

/// Stop compiler work and drop cached models owned by one workspace.
pub fn cancel_workspace(state: &crate::AppState, workspace: &Path) {
    let workspace = workspace.to_string_lossy().into_owned();
    if let Ok(mut cache) = state.architecture.lock() {
        if let Some(slot) = cache.loads.remove(&workspace) {
            slot.cancel.store(true, Ordering::SeqCst);
        }
        cache.cached.retain(|(cached, _), _| cached != &workspace);
        cache.selected.remove(&workspace);
    }
}

/// Stop any compiler process when the application exits.
pub fn cancel_all(state: &crate::AppState) {
    if let Ok(mut cache) = state.architecture.lock() {
        for (_, slot) in cache.loads.drain() {
            slot.cancel.store(true, Ordering::SeqCst);
        }
        cache.selected.clear();
    }
}
