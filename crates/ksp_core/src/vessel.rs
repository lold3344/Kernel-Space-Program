//! Fixed-capacity ownership of a part forest by vessels.
//!
//! This only tracks roots and membership when parts are inserted or detached;
//! it is not a complete KSP vessel, physics, staging, or resource simulation.
//! IDs are stable within this store and are not interchangeable between stores.

use crate::part::{Attachment, PartError, PartForest, PartId};

/// Stable index of an append-only vessel in one store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VesselId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VesselError {
    Part(PartError),
    InvalidVessel(VesselId),
    VesselCapacityExceeded,
    /// A vessel state passed to [`Vessels::add`] contains non-finite or
    /// non-positive values and cannot be inserted safely.
    InvalidState(&'static str),
}

/// A forest and parallel dense arrays of vessel roots and part owners.
///
/// Capacities are fixed at construction. Insertions and detachments allocate no
/// memory. A root detach is a no-op, returning its existing vessel ID. A split
/// scans parts in insertion order, relying on the forest's parent-before-child
/// invariant; its cost is O(number of parts). No parts or vessels are removed.
#[derive(Debug)]
pub struct VesselStore {
    forest: PartForest,
    vessel_capacity: usize,
    roots: Vec<PartId>,
    owners: Vec<VesselId>,
}

impl VesselStore {
    pub fn with_capacity(part_capacity: usize, vessel_capacity: usize) -> Self {
        Self {
            forest: PartForest::with_capacity(part_capacity),
            vessel_capacity,
            roots: Vec::with_capacity(vessel_capacity),
            owners: Vec::with_capacity(part_capacity),
        }
    }

    /// Read-only access prevents bypassing ownership bookkeeping.
    pub fn forest(&self) -> &PartForest {
        &self.forest
    }
    pub fn roots(&self) -> &[PartId] {
        &self.roots
    }
    pub fn owners(&self) -> &[VesselId] {
        &self.owners
    }
    pub fn vessel_capacity(&self) -> usize {
        self.vessel_capacity
    }

    /// Number of parts owned by this store.
    pub fn len(&self) -> usize {
        self.owners.len()
    }

    pub fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }

    pub fn owner(&self, part: PartId) -> Result<VesselId, VesselError> {
        self.owners
            .get(part.0)
            .copied()
            .ok_or(VesselError::Part(PartError::InvalidPart(part)))
    }

    pub fn root(&self, vessel: VesselId) -> Result<PartId, VesselError> {
        self.roots
            .get(vessel.0)
            .copied()
            .ok_or(VesselError::InvalidVessel(vessel))
    }

    /// Insert a new root and its vessel. Failure leaves the store unchanged.
    pub fn insert_root(&mut self, crossfeed: bool) -> Result<(VesselId, PartId), VesselError> {
        if self.roots.len() == self.vessel_capacity {
            return Err(VesselError::VesselCapacityExceeded);
        }
        let part = self
            .forest
            .insert(None, None, crossfeed)
            .map_err(VesselError::Part)?;
        let vessel = VesselId(self.roots.len());
        self.roots.push(part);
        self.owners.push(vessel);
        Ok((vessel, part))
    }

    /// Insert a child into its parent's vessel.
    pub fn insert_child(
        &mut self,
        parent: PartId,
        attachment: Attachment,
        crossfeed: bool,
    ) -> Result<PartId, VesselError> {
        let vessel = self.owner(parent)?;
        let part = self
            .forest
            .insert(Some(parent), Some(attachment), crossfeed)
            .map_err(VesselError::Part)?;
        self.owners.push(vessel);
        Ok(part)
    }

    /// Detach a subtree into a new vessel, retaining all part and old vessel IDs.
    /// A root needs no capacity and returns its current vessel unchanged.
    pub fn detach_subtree(&mut self, root: PartId) -> Result<VesselId, VesselError> {
        let old = self.owner(root)?;
        if self.forest.parents()[root.0].is_none() {
            return Ok(old);
        }
        if self.roots.len() == self.vessel_capacity {
            return Err(VesselError::VesselCapacityExceeded);
        }
        // The part was validated above; no subsequent operation can fail.
        self.forest
            .detach_subtree(root)
            .map_err(VesselError::Part)?;
        let new = VesselId(self.roots.len());
        self.roots.push(root);
        self.owners[root.0] = new;
        for i in root.0 + 1..self.owners.len() {
            if let Some(parent) = self.forest.parents()[i]
                && self.owners[parent.0] == new
            {
                self.owners[i] = new;
            }
        }
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::part::AttachmentKind;

    const EDGE: Attachment = Attachment {
        kind: AttachmentKind::Surface,
        crossfeed: true,
    };

    #[test]
    fn split_tracks_interleaved_descendants_and_stable_ids() {
        let mut s = VesselStore::with_capacity(8, 4);
        let (v, r) = s.insert_root(true).unwrap();
        let a = s.insert_child(r, EDGE, true).unwrap();
        let (other, other_root) = s.insert_root(false).unwrap();
        let b = s.insert_child(r, EDGE, false).unwrap();
        let child = s.insert_child(a, EDGE, true).unwrap();
        let grandchild = s.insert_child(child, EDGE, true).unwrap();
        let split = s.detach_subtree(a).unwrap();
        assert_eq!(s.roots(), &[r, other_root, a]);
        assert_eq!(s.owners(), &[v, split, other, v, split, split]);
        assert_eq!(s.forest().parents()[a.0], None);
        assert_eq!(s.forest().attachments()[a.0], None);
        assert_eq!(s.forest().parents()[grandchild.0], Some(child));
        assert_eq!(s.detach_subtree(a), Ok(split));
        let second = s.detach_subtree(child).unwrap();
        assert_eq!(s.owner(grandchild), Ok(second));
        assert_eq!(s.owner(b), Ok(v));
        assert_eq!(s.root(split), Ok(a));
    }

    #[test]
    fn failures_are_atomic_and_root_detach_needs_no_capacity() {
        let mut s = VesselStore::with_capacity(2, 1);
        let (v, r) = s.insert_root(true).unwrap();
        let child = s.insert_child(r, EDGE, false).unwrap();
        assert_eq!(
            s.detach_subtree(child),
            Err(VesselError::VesselCapacityExceeded)
        );
        assert_eq!(s.forest().parents(), &[None, Some(r)]);
        assert_eq!(s.forest().attachments(), &[None, Some(EDGE)]);
        assert_eq!(s.owners(), &[v, v]);
        assert_eq!(s.roots(), &[r]);
        assert_eq!(s.detach_subtree(r), Ok(v));
        assert_eq!(
            s.detach_subtree(PartId(9)),
            Err(VesselError::Part(PartError::InvalidPart(PartId(9))))
        );
        assert_eq!(
            s.insert_child(PartId(9), EDGE, true),
            Err(VesselError::Part(PartError::InvalidPart(PartId(9))))
        );
        assert_eq!(
            s.insert_child(r, EDGE, true),
            Err(VesselError::Part(PartError::CapacityExceeded))
        );
        assert_eq!(
            s.root(VesselId(1)),
            Err(VesselError::InvalidVessel(VesselId(1)))
        );
        assert_eq!(s.roots(), &[r]);
        assert_eq!(s.owners(), &[v, v]);
        assert_eq!(
            VesselStore::with_capacity(1, 0).insert_root(true),
            Err(VesselError::VesselCapacityExceeded)
        );
        assert_eq!(
            VesselStore::with_capacity(0, 1).insert_root(true),
            Err(VesselError::Part(PartError::CapacityExceeded))
        );
    }
}
