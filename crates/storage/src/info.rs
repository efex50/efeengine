//! Keeps the [`StorageInfo`] resource (shown in the debug menu) current, and asks the system once
//! not to evict the data: after the first save, when the player has something to lose, rather than
//! at page load.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use efeengine_core::prelude::{Engine, Stage};
use efeengine_platform::{Request, fs::Estimate, fs::Persistence, fs::StorageInfo};

use crate::state::Shared;

pub(crate) fn add(engine: &mut Engine, shared: Arc<Shared>) {
    let mut info = StorageInfo {
        persistence: shared.mounts.capabilities.persistence,
        eviction_protected: shared.mounts.capabilities.eviction_protected,
        estimate: None,
    };
    engine.insert_resource(info);
    let mut asked = info.eviction_protected || info.persistence == Persistence::Memory;
    let mut grant: Option<Request<bool>> = None;
    let mut estimate: Option<Request<Estimate>> = None;
    // The number of changes the latest estimate was asked after.
    let mut estimated = None;
    engine
        .add_system(Stage::PreUpdate, move |ctx| {
            let saved = shared.saved.load(Ordering::Relaxed);
            if !asked && saved > 0 {
                asked = true;
                grant = shared.mounts.user.request_persistence().inspect_err(|e| log::warn!("storage: {e}")).ok();
            }
            if let Some(result) = grant.as_mut().and_then(Request::try_take) {
                grant = None;
                info.eviction_protected = result.unwrap_or(false);
            }
            let changes = saved + shared.deleted.load(Ordering::Relaxed);
            if estimate.is_none() && estimated != Some(changes) {
                estimated = Some(changes);
                estimate = shared.mounts.user.estimate().ok();
            }
            if let Some(result) = estimate.as_mut().and_then(Request::try_take) {
                estimate = None;
                info.estimate = result.ok().or(info.estimate);
            }
            // Written only on a change: a write wakes the views that show it.
            if ctx.resources.get::<StorageInfo>().is_some_and(|r| *r != info)
                && let Some(resource) = ctx.resources.get_mut::<StorageInfo>()
            {
                *resource = info;
            }
        })
        .name("efeengine-storage-info");
}
