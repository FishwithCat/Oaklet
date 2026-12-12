//! Serialize read-modify-write operations on resolved workspace paths.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

// Folder deletion and rename affect an entire subtree.
static TREE: RwLock<()> = RwLock::new(());
static STRIPES: [Mutex<()>; 128] = [const { Mutex::new(()) }; 128];

pub(crate) struct FileLocks {
    _paths: Vec<MutexGuard<'static, ()>>,
    _tree: RwLockReadGuard<'static, ()>,
}

pub(crate) fn lock_paths<'a>(paths: impl IntoIterator<Item = &'a Path>) -> FileLocks {
    let tree = TREE.read().unwrap_or_else(|e| e.into_inner());
    // Acquire all stripes in one order, including both endpoints of moves.
    let mut indices: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let mut hash = DefaultHasher::new();
            path.hash(&mut hash);
            hash.finish() as usize % STRIPES.len()
        })
        .collect();
    indices.sort_unstable();
    indices.dedup();
    let guards = indices
        .into_iter()
        .map(|i| STRIPES[i].lock().unwrap_or_else(|e| e.into_inner()))
        .collect();
    FileLocks {
        _paths: guards,
        _tree: tree,
    }
}

pub(crate) fn lock_tree() -> RwLockWriteGuard<'static, ()> {
    TREE.write().unwrap_or_else(|e| e.into_inner())
}
