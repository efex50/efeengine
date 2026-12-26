//! Package asset routing, package-level checks, granted commits and release.

use std::collections::BTreeMap;

use efemod::Manifest;

use super::{Grant, ModError};
use crate::engine::resources::Resources;
use crate::engine::scripting::load::AssetHandler;
use crate::engine::scripting::{ModuleId, Scripting};

impl Scripting {
    /// Reject reserved names, run every handler's `check_package`, then route every asset to
    /// the first handler that matches and run its `check`. Nothing is committed.
    pub(super) fn route_assets(&mut self, m: &Manifest, assets: &BTreeMap<String, Vec<u8>>) -> Result<Vec<(String, usize)>, ModError> {
        for path in assets.keys() {
            if path == "manifest.json" || path == "module.efvm" || path == "engine" || path.starts_with("engine/") {
                return Err(ModError::Asset { path: path.clone(), reason: "the name is reserved".to_string() });
            }
        }
        for h in &mut self.handlers {
            h.check_package(m, assets).map_err(|reason| ModError::Asset { path: String::new(), reason })?;
        }
        let mut routes = Vec::new();
        for (path, bytes) in assets {
            if let Some(h) = self.handlers.iter().position(|h| h.matches(path)) {
                self.handlers[h].check(m, path, bytes).map_err(|reason| ModError::Asset { path: path.clone(), reason })?;
                routes.push((path.clone(), h));
            }
        }
        Ok(routes)
    }

    /// Commit the routed assets with the package's effective `grant` and return the ones no
    /// handler took.
    pub(super) fn commit_assets(
        &mut self,
        id: ModuleId,
        m: &Manifest,
        grant: &Grant,
        mut assets: BTreeMap<String, Vec<u8>>,
        routes: Vec<(String, usize)>,
        res: &mut Resources,
    ) -> BTreeMap<String, Vec<u8>> {
        for (path, h) in routes {
            let Some(bytes) = assets.remove(&path) else { continue };
            self.handlers[h].commit_granted(id, m, grant, &path, &bytes, res);
            if !self.committed.contains(&(id, h)) {
                self.committed.push((id, h));
            }
        }
        assets
    }

    /// `unload` on every handler that committed for `id`.
    pub(crate) fn release_assets(&mut self, id: ModuleId, res: &mut Resources) {
        let hs: Vec<usize> = self.committed.iter().filter(|c| c.0 == id).map(|c| c.1).collect();
        self.committed.retain(|c| c.0 != id);
        for h in hs {
            self.handlers[h].unload(id, res);
        }
    }

    /// Forget a module that unloaded: its handlers' `unload` and its source origin.
    pub(crate) fn release_module(&mut self, id: ModuleId, res: &mut Resources) {
        self.release_assets(id, res);
        self.origins.retain(|o| o.id != id);
    }

    pub(crate) fn add_asset_handler(&mut self, h: impl AssetHandler + 'static) {
        self.handlers.push(Box::new(h));
    }
}
