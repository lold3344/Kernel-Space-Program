//! Fixed-capacity staged decouplers for explicitly specified child edges.
//!
//! `ModuleDecouple.OnActive` invokes decoupling only when staged; its
//! non-omnidirectional child case detaches the attached child. This is a
//! deliberately narrower model: the caller supplies both endpoints and stage.
//! Parent-facing and omni decouplers, empty nodes, ejection forces, effects,
//! events, focus changes, UI staging and automatic stage progression are not
//! implemented. Insertion order is our deterministic ordering, not a claim
//! about KSP's ordering. Part and vessel IDs belong to one `VesselStore`.

use crate::part::PartId;
use crate::vessel::{VesselError, VesselId, VesselStore};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DecouplerId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleError {
    CapacityExceeded,
    Vessel(VesselError),
    /// The configured edge is no longer a direct parent-child attachment.
    InvalidChildEdge {
        parent: PartId,
        child: PartId,
    },
    /// Two pending modules in the selected stage target the same edge.
    DuplicateChild(PartId),
}

/// Append-only dense SoA; construction is the only allocation point.
#[derive(Debug)]
pub struct Decouplers {
    capacity: usize,
    parents: Vec<PartId>,
    children: Vec<PartId>,
    stages: Vec<u32>,
    staged: Vec<bool>,
    decoupled: Vec<bool>,
    selected: Vec<bool>,
}

impl Decouplers {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            parents: Vec::with_capacity(capacity),
            children: Vec::with_capacity(capacity),
            stages: Vec::with_capacity(capacity),
            staged: Vec::with_capacity(capacity),
            decoupled: Vec::with_capacity(capacity),
            selected: Vec::with_capacity(capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.parents.len()
    }
    pub fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }
    pub fn parents(&self) -> &[PartId] {
        &self.parents
    }
    pub fn children(&self) -> &[PartId] {
        &self.children
    }
    pub fn stages(&self) -> &[u32] {
        &self.stages
    }
    pub fn staged(&self) -> &[bool] {
        &self.staged
    }
    pub fn decoupled(&self) -> &[bool] {
        &self.decoupled
    }

    /// Register a child edge. Edge validity is checked atomically at activation.
    pub fn insert(
        &mut self,
        parent: PartId,
        child: PartId,
        stage: u32,
        staged: bool,
    ) -> Result<DecouplerId, ModuleError> {
        if self.len() == self.capacity {
            return Err(ModuleError::CapacityExceeded);
        }
        let id = DecouplerId(self.len());
        self.parents.push(parent);
        self.children.push(child);
        self.stages.push(stage);
        self.staged.push(staged);
        self.decoupled.push(false);
        self.selected.push(false);
        Ok(id)
    }

    /// Activate pending staged modules on `vessel` in insertion order.
    ///
    /// Selection uses ownership at the start of the call, so nested edges are
    /// all processed even if an earlier split moves them to a new vessel. An
    /// empty stage succeeds. Every selected edge and the total vessel capacity
    /// are checked before any mutation; errors leave both stores unchanged.
    /// Duplicate child targets are rejected rather than silently firing twice.
    /// Returns the number of splits. No allocations occur during activation.
    pub fn activate_stage(
        &mut self,
        vessels: &mut VesselStore,
        vessel: VesselId,
        stage: u32,
    ) -> Result<usize, ModuleError> {
        vessels.root(vessel).map_err(ModuleError::Vessel)?;
        let mut count = 0;
        for i in 0..self.len() {
            if self.stages[i] != stage || !self.staged[i] || self.decoupled[i] {
                continue;
            }
            let owner = vessels
                .owner(self.parents[i])
                .map_err(ModuleError::Vessel)?;
            if owner != vessel {
                continue;
            }
            let child = self.children[i];
            vessels.owner(child).map_err(ModuleError::Vessel)?;
            if vessels.forest().parents()[child.0] != Some(self.parents[i]) {
                return Err(ModuleError::InvalidChildEdge {
                    parent: self.parents[i],
                    child,
                });
            }
            for j in 0..i {
                if self.stages[j] == stage
                    && self.staged[j]
                    && !self.decoupled[j]
                    && self.children[j] == child
                    && vessels
                        .owner(self.parents[j])
                        .map_err(ModuleError::Vessel)?
                        == vessel
                {
                    return Err(ModuleError::DuplicateChild(child));
                }
            }
            count += 1;
        }
        if count > vessels.vessel_capacity() - vessels.roots().len() {
            return Err(ModuleError::Vessel(VesselError::VesselCapacityExceeded));
        }
        // Capture membership before any split changes vessel ownership.
        for i in 0..self.len() {
            self.selected[i] = self.stages[i] == stage
                && self.staged[i]
                && !self.decoupled[i]
                && vessels.owner(self.parents[i]).ok() == Some(vessel);
        }
        for i in 0..self.len() {
            if self.selected[i] {
                // Valid distinct edges and sufficient capacity were preflighted.
                vessels
                    .detach_subtree(self.children[i])
                    .expect("preflighted child edge");
                self.decoupled[i] = true;
                self.selected[i] = false;
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::{Attachment, AttachmentKind};

    const EDGE: Attachment = Attachment {
        kind: AttachmentKind::Surface,
        crossfeed: true,
    };

    #[test]
    fn nested_edges_are_selected_before_splitting_and_fire_once() {
        let mut vessels = VesselStore::with_capacity(5, 5);
        let (v, root) = vessels.insert_root(true).unwrap();
        let a = vessels.insert_child(root, EDGE, true).unwrap();
        let b = vessels.insert_child(a, EDGE, true).unwrap();
        let c = vessels.insert_child(root, EDGE, true).unwrap();
        let mut modules = Decouplers::with_capacity(4);
        modules.insert(root, a, 2, true).unwrap();
        modules.insert(a, b, 2, true).unwrap();
        modules.insert(root, c, 2, false).unwrap();
        assert_eq!(modules.activate_stage(&mut vessels, v, 2), Ok(2));
        assert_eq!(vessels.roots(), &[root, a, b]);
        assert_eq!(modules.decoupled(), &[true, true, false]);
        assert_eq!(modules.activate_stage(&mut vessels, v, 2), Ok(0));
        assert_eq!(vessels.owner(c), Ok(v));
    }

    #[test]
    fn insufficient_capacity_is_atomic() {
        let mut vessels = VesselStore::with_capacity(3, 2);
        let (v, root) = vessels.insert_root(true).unwrap();
        let a = vessels.insert_child(root, EDGE, true).unwrap();
        let b = vessels.insert_child(root, EDGE, true).unwrap();
        let mut modules = Decouplers::with_capacity(2);
        modules.insert(root, a, 0, true).unwrap();
        modules.insert(root, b, 0, true).unwrap();
        assert_eq!(
            modules.activate_stage(&mut vessels, v, 0),
            Err(ModuleError::Vessel(VesselError::VesselCapacityExceeded))
        );
        assert_eq!(vessels.forest().parents(), &[None, Some(root), Some(root)]);
        assert_eq!(vessels.roots(), &[root]);
        assert_eq!(modules.decoupled(), &[false, false]);
    }

    #[test]
    fn invalid_and_duplicate_edges_do_not_partially_fire() {
        let mut vessels = VesselStore::with_capacity(3, 4);
        let (v, root) = vessels.insert_root(true).unwrap();
        let a = vessels.insert_child(root, EDGE, true).unwrap();
        let b = vessels.insert_child(a, EDGE, true).unwrap();
        let mut modules = Decouplers::with_capacity(2);
        modules.insert(root, a, 0, true).unwrap();
        modules.insert(root, b, 0, true).unwrap();
        assert_eq!(
            modules.activate_stage(&mut vessels, v, 0),
            Err(ModuleError::InvalidChildEdge {
                parent: root,
                child: b
            })
        );
        assert_eq!(modules.decoupled(), &[false, false]);
        assert_eq!(vessels.roots(), &[root]);
        let mut duplicate = Decouplers::with_capacity(2);
        duplicate.insert(root, a, 0, true).unwrap();
        duplicate.insert(root, a, 0, true).unwrap();
        assert_eq!(
            duplicate.activate_stage(&mut vessels, v, 0),
            Err(ModuleError::DuplicateChild(a))
        );
        assert_eq!(
            duplicate.insert(root, b, 1, true),
            Err(ModuleError::CapacityExceeded)
        );
        assert_eq!(vessels.roots(), &[root]);
    }
}
