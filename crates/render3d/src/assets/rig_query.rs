//! Node, joint and bone-mask queries on [`Assets3D`].

use efeengine_core::prelude::MeshHandle;

use super::Assets3D;
use crate::contract::{BoneMask, MAX_MASK_NODES};

impl Assets3D {
    /// The node names of the current revision, indexed by node index (empty if unnamed or missing).
    pub fn nodes(&self, handle: MeshHandle) -> &[String] {
        self.snapshot.models.get(&handle.id).map_or(&[], |m| &m.model.node_names)
    }

    /// Finds the index of the first node named `name`, or `None` if missing or `name` is empty.
    pub fn find_node(&self, handle: MeshHandle, name: &str) -> Option<u32> {
        if name.is_empty() {
            return None;
        }
        let model = self.snapshot.models.get(&handle.id)?;
        let idx = model.model.node_names.iter().position(|n| n == name)?;
        (idx < model.model.nodes.len()).then_some(idx as u32)
    }

    /// Finds the node index of a joint named `name` belonging to any skin of the model.
    pub fn find_joint(&self, handle: MeshHandle, name: &str) -> Option<u32> {
        if name.is_empty() {
            return None;
        }
        let model = self.snapshot.models.get(&handle.id)?;
        for skin in &model.model.rig.skins {
            for &joint in &skin.joints {
                if model.model.node_names.get(joint as usize).is_some_and(|n| n == name) {
                    return Some(joint);
                }
            }
        }
        None
    }

    /// Builds a [`BoneMask`] containing `root_node` and all of its descendants.
    ///
    /// Returns [`BoneMask::EMPTY`] if the model is missing, `root_node` is out of range, or
    /// `root_node >= MAX_MASK_NODES`. Descendants at index `>= MAX_MASK_NODES` are ignored.
    pub fn subtree_mask(&self, handle: MeshHandle, root_node: u32) -> BoneMask {
        let Some(model) = self.snapshot.models.get(&handle.id) else {
            return BoneMask::EMPTY;
        };
        let nodes = &model.model.nodes;
        let root = root_node as usize;
        if root >= nodes.len() || root >= MAX_MASK_NODES {
            return BoneMask::EMPTY;
        }
        let mut mask = BoneMask::EMPTY;
        mask.include(root_node);
        let end = nodes.len().min(MAX_MASK_NODES);
        // Parents always precede children in `ModelAsset::nodes`, so every ancestor of a node
        // below `MAX_MASK_NODES` is also below `MAX_MASK_NODES`.
        for (i, node) in nodes.iter().enumerate().take(end).skip(root + 1) {
            if let Some(p) = node.parent
                && (p as usize) < i
                && mask.contains(p)
            {
                mask.include(i as u32);
            }
        }
        mask
    }
}
