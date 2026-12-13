//! Preallocated, append-only structure-of-arrays storage for rooted part forests.
//!
//! This is a foundation, not a full KSP part, attachment, resource-flow, or
//! decoupler simulation. In particular, crossfeed flags are metadata only;
//! KSP's node rules, resource routing, vessels, joints, forces and events are
//! not implemented. Detaching only cuts the parent edge.

/// Stable index within one forest. IDs from different forests are not interchangeable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PartId(pub usize);

/// How the child is attached to its parent. The meaning of node IDs is owned
/// by the caller; this storage does not validate them against a part definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentKind {
    Stack { parent_node: u32, child_node: u32 },
    Surface,
}

/// Metadata for the edge from a child to its parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub kind: AttachmentKind,
    /// Whether this edge permits crossfeed, independent of part-level flags.
    pub crossfeed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartError {
    CapacityExceeded,
    InvalidPart(PartId),
    /// Parent and attachment must either both be present or both be absent.
    InvalidAttachment,
}

/// Append-only forest. No part is removed or renumbered, including after detach.
///
/// All arrays reserve `capacity` slots at construction. Successful insertion and
/// detachment do not allocate. The forest cannot be grown beyond that limit.
#[derive(Debug)]
pub struct PartForest {
    capacity: usize,
    parents: Vec<Option<PartId>>,
    attachments: Vec<Option<Attachment>>,
    crossfeed: Vec<bool>,
}

impl PartForest {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            parents: Vec::with_capacity(capacity),
            attachments: Vec::with_capacity(capacity),
            crossfeed: Vec::with_capacity(capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.parents.len()
    }
    pub fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn contains(&self, id: PartId) -> bool {
        id.0 < self.len()
    }

    /// Dense, parallel arrays indexed by `PartId.0`.
    pub fn parents(&self) -> &[Option<PartId>] {
        &self.parents
    }
    pub fn attachments(&self) -> &[Option<Attachment>] {
        &self.attachments
    }
    pub fn crossfeed(&self) -> &[bool] {
        &self.crossfeed
    }

    /// Append a root or a child of an existing part. All validation happens
    /// before mutation; since parents predate children, cycles cannot form.
    pub fn insert(
        &mut self,
        parent: Option<PartId>,
        attachment: Option<Attachment>,
        crossfeed: bool,
    ) -> Result<PartId, PartError> {
        if parent.is_some() != attachment.is_some() {
            return Err(PartError::InvalidAttachment);
        }
        if let Some(id) = parent
            && !self.contains(id)
        {
            return Err(PartError::InvalidPart(id));
        }
        if self.len() == self.capacity {
            return Err(PartError::CapacityExceeded);
        }
        let id = PartId(self.len());
        self.parents.push(parent);
        self.attachments.push(attachment);
        self.crossfeed.push(crossfeed);
        Ok(id)
    }

    /// Cut the edge above `root`, making its entire subtree another tree.
    /// Returns the former parent, or `None` if already a root. The removed edge
    /// metadata is discarded; descendants and all IDs remain unchanged.
    pub fn detach_subtree(&mut self, root: PartId) -> Result<Option<PartId>, PartError> {
        if !self.contains(root) {
            return Err(PartError::InvalidPart(root));
        }
        let parent = self.parents[root.0].take();
        self.attachments[root.0] = None;
        Ok(parent)
    }

    /// Iterate direct children in insertion order without allocating. This scans
    /// the dense parent array, so it takes O(number of parts) per call.
    pub fn children(&self, parent: PartId) -> Result<impl Iterator<Item = PartId> + '_, PartError> {
        if !self.contains(parent) {
            return Err(PartError::InvalidPart(parent));
        }
        Ok(self
            .parents
            .iter()
            .enumerate()
            .filter_map(move |(i, p)| (*p == Some(parent)).then_some(PartId(i))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDGE: Attachment = Attachment {
        kind: AttachmentKind::Stack {
            parent_node: 1,
            child_node: 2,
        },
        crossfeed: false,
    };

    #[test]
    fn forest_and_detachment_preserve_descendants_and_metadata() {
        let mut f = PartForest::with_capacity(5);
        let root = f.insert(None, None, true).unwrap();
        let a = f.insert(Some(root), Some(EDGE), false).unwrap();
        let b = f.insert(Some(root), Some(EDGE), true).unwrap();
        let child = f.insert(Some(a), Some(EDGE), true).unwrap();
        let other = f.insert(None, None, false).unwrap();
        assert_eq!(f.children(root).unwrap().collect::<Vec<_>>(), vec![a, b]);
        assert_eq!(f.detach_subtree(a), Ok(Some(root)));
        assert_eq!(f.parents(), &[None, None, Some(root), Some(a), None]);
        assert_eq!(f.attachments(), &[None, None, Some(EDGE), Some(EDGE), None]);
        assert_eq!(f.crossfeed(), &[true, false, true, true, false]);
        assert_eq!(f.children(a).unwrap().collect::<Vec<_>>(), vec![child]);
        assert_eq!(f.children(root).unwrap().collect::<Vec<_>>(), vec![b]);
        assert_eq!(f.detach_subtree(a), Ok(None));
        assert_eq!(f.detach_subtree(other), Ok(None));
    }

    #[test]
    fn invalid_insertions_are_atomic_and_capacity_is_fixed() {
        let mut f = PartForest::with_capacity(1);
        assert!(f.is_empty());
        assert_eq!(
            f.insert(None, Some(EDGE), true),
            Err(PartError::InvalidAttachment)
        );
        assert_eq!(
            f.insert(Some(PartId(0)), None, true),
            Err(PartError::InvalidAttachment)
        );
        assert_eq!(
            f.insert(Some(PartId(0)), Some(EDGE), true),
            Err(PartError::InvalidPart(PartId(0)))
        );
        assert!(f.is_empty());
        let root = f.insert(None, None, true).unwrap();
        assert_eq!(
            f.insert(Some(root), Some(EDGE), true),
            Err(PartError::CapacityExceeded)
        );
        assert_eq!(f.len(), 1);
        assert_eq!(f.parents(), &[None]);
        assert_eq!(f.attachments(), &[None]);
        assert_eq!(f.crossfeed(), &[true]);
        assert_eq!(
            f.detach_subtree(PartId(1)),
            Err(PartError::InvalidPart(PartId(1)))
        );
        assert!(matches!(
            f.children(PartId(1)),
            Err(PartError::InvalidPart(PartId(1)))
        ));
        assert_eq!(
            PartForest::with_capacity(0).insert(None, None, true),
            Err(PartError::CapacityExceeded)
        );
    }
}
