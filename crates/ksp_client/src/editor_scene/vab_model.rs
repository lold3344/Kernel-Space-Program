//! Editable topology for an imported VAB craft.
//!
//! This model changes graph edges only. Part definitions and saved per-part
//! state remain owned by the imported craft and are addressed by persistent ID.

use ksp_assets::craft::{Attachment, Craft, CraftPart};
use ksp_core::{assembly::AssembledCraft, part::PartId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VabPartId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VabAttachment {
    Surface,
    Stack {
        parent_node: usize,
        parent_offset: [f64; 3],
        child_node: usize,
        child_offset: [f64; 3],
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct VabPartNode {
    pub id: VabPartId,
    pub core_id: PartId,
    pub parent: Option<VabPartId>,
    pub attachment: Option<VabAttachment>,
    source_index: usize,
    saved_parent: Option<VabPartId>,
    saved_attachment: Option<VabAttachment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VabGraphError {
    CoreAssemblyMismatch,
    MissingPart(VabPartId),
    AlreadyRoot(VabPartId),
    AlreadyAttached(VabPartId),
    NoSavedAttachment(VabPartId),
    AttachmentOccupied(VabPartId),
    Cycle(VabPartId),
}

/// An imported craft's editable attachment graph plus a reference to its
/// unchanged saved state. Nodes keep their source file index and core identity
/// even when their current topology is edited.
#[derive(Debug)]
pub struct VabCraftGraph<'c> {
    craft: &'c Craft<'c>,
    nodes: Vec<VabPartNode>,
}

impl<'c> VabCraftGraph<'c> {
    pub fn from_assembled(assembled: &'c AssembledCraft<'c>) -> Result<Self, VabGraphError> {
        let craft = assembled.craft;
        let parts = craft.parts();
        let forest = assembled.vessel.forest();
        if parts.len() != assembled.vessel.len() || parts.len() != forest.len() {
            return Err(VabGraphError::CoreAssemblyMismatch);
        }

        let mut nodes = Vec::with_capacity(parts.len());
        for (source_index, part) in parts.iter().enumerate() {
            let id = VabPartId(part.persistent_id);
            let core_id = assembled
                .part_id(source_index)
                .ok_or(VabGraphError::CoreAssemblyMismatch)?;
            let (saved_parent, saved_attachment) = match &part.attachment {
                Some((parent_index, attachment)) => (
                    Some(VabPartId(
                        parts
                            .get(*parent_index)
                            .ok_or(VabGraphError::CoreAssemblyMismatch)?
                            .persistent_id,
                    )),
                    Some(convert_attachment(attachment)),
                ),
                None => (None, None),
            };
            let expected_core_parent = saved_parent
                .map(|parent| {
                    let parent_index = parts
                        .iter()
                        .position(|candidate| candidate.persistent_id == parent.0)
                        .ok_or(VabGraphError::CoreAssemblyMismatch)?;
                    assembled
                        .part_id(parent_index)
                        .ok_or(VabGraphError::CoreAssemblyMismatch)
                })
                .transpose()?;
            if forest.parents().get(core_id.0).copied().flatten() != expected_core_parent {
                return Err(VabGraphError::CoreAssemblyMismatch);
            }
            nodes.push(VabPartNode {
                id,
                core_id,
                parent: saved_parent,
                attachment: saved_attachment,
                source_index,
                saved_parent,
                saved_attachment,
            });
        }
        Ok(Self { craft, nodes })
    }

    pub fn nodes(&self) -> &[VabPartNode] {
        &self.nodes
    }

    pub fn node(&self, id: VabPartId) -> Option<&VabPartNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// Original imported part data, including transforms, stage fields, saved
    /// engine state, and resource entries. It is never rewritten by graph edits.
    pub fn source_part(&self, id: VabPartId) -> Option<&CraftPart<'c>> {
        let node = self.node(id)?;
        self.craft.parts().get(node.source_index)
    }

    pub fn children(&self, parent: VabPartId) -> Result<Vec<VabPartId>, VabGraphError> {
        if self.node(parent).is_none() {
            return Err(VabGraphError::MissingPart(parent));
        }
        Ok(self
            .nodes
            .iter()
            .filter(|node| node.parent == Some(parent))
            .map(|node| node.id)
            .collect())
    }

    /// Detach a part while retaining every node and descendant identity.
    pub fn detach_subtree(&mut self, id: VabPartId) -> Result<VabPartId, VabGraphError> {
        let node = self
            .nodes
            .iter_mut()
            .find(|node| node.id == id)
            .ok_or(VabGraphError::MissingPart(id))?;
        let parent = node.parent.ok_or(VabGraphError::AlreadyRoot(id))?;
        node.parent = None;
        node.attachment = None;
        Ok(parent)
    }

    /// Restore the exact imported edge. No new part or attachment node is
    /// inferred, and a detached subtree cannot be attached below itself.
    pub fn reattach_saved_edge(&mut self, id: VabPartId) -> Result<VabPartId, VabGraphError> {
        let index = self
            .nodes
            .iter()
            .position(|node| node.id == id)
            .ok_or(VabGraphError::MissingPart(id))?;
        let node = &self.nodes[index];
        if node.parent.is_some() {
            return Err(VabGraphError::AlreadyAttached(id));
        }
        let parent = node
            .saved_parent
            .ok_or(VabGraphError::NoSavedAttachment(id))?;
        let attachment = node
            .saved_attachment
            .ok_or(VabGraphError::NoSavedAttachment(id))?;
        if self.node(parent).is_none() {
            return Err(VabGraphError::MissingPart(parent));
        }
        let mut ancestor = Some(parent);
        while let Some(current) = ancestor {
            if current == id {
                return Err(VabGraphError::Cycle(id));
            }
            ancestor = self.node(current).and_then(|candidate| candidate.parent);
        }
        if self.attachment_is_occupied(index, parent, attachment) {
            return Err(VabGraphError::AttachmentOccupied(id));
        }
        self.nodes[index].parent = Some(parent);
        self.nodes[index].attachment = Some(attachment);
        Ok(parent)
    }

    fn attachment_is_occupied(
        &self,
        detached_index: usize,
        parent: VabPartId,
        attachment: VabAttachment,
    ) -> bool {
        self.nodes.iter().enumerate().any(|(index, node)| {
            if index == detached_index || node.parent != Some(parent) {
                return false;
            }
            match (attachment, node.attachment) {
                (
                    VabAttachment::Stack { parent_node, .. },
                    Some(VabAttachment::Stack {
                        parent_node: used_node,
                        ..
                    }),
                ) => parent_node == used_node,
                (VabAttachment::Surface, Some(VabAttachment::Surface)) => false,
                _ => false,
            }
        })
    }
}

fn convert_attachment(attachment: &Attachment) -> VabAttachment {
    match attachment {
        Attachment::Surface => VabAttachment::Surface,
        Attachment::Stack { parent, child } => VabAttachment::Stack {
            parent_node: parent.node,
            parent_offset: parent.offset,
            child_node: child.node,
            child_offset: child.offset,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksp_assets::{craft::ResourceDensities, part_catalogue::PartCatalogue};
    use ksp_core::assembly;

    const PARTS: &str = "
PART {
    name = pod
    mass = 0.8
    node_stack_bottom = 0, -0.4, 0, 0, -1, 0, 1
    RESOURCE {
        name = ElectricCharge
        amount = 50
        maxAmount = 50
    }
}
PART {
    name = srb
    mass = 0.5
    node_stack_top = 0, 0.75, 0, 0, 1, 0, 1
    node_attach = 0, 0, 0, 0, 1, 0
    MODULE {
        name = ModuleEngines
        maxThrust = 192
        throttleLocked = True
        PROPELLANT {
            name = SolidFuel
            ratio = 1.0
        }
        atmosphereCurve {
            key = 0 165
            key = 1 140
        }
    }
    RESOURCE {
        name = SolidFuel
        amount = 140
        maxAmount = 140
    }
}
PART {
    name = goo
    mass = 0.01
    node_attach = 0, 0, 0, 0, 1, 0
    RESOURCE {
        name = SolidFuel
        amount = 1
        maxAmount = 1
    }
}";

    const DENSITIES: &str = "
RESOURCE_DEFINITION {
    name = SolidFuel
    density = 0.0075
}
RESOURCE_DEFINITION {
    name = ElectricCharge
    density = 0
}";

    fn imported_graph() -> (&'static PartCatalogue, ResourceDensities, Craft<'static>) {
        let catalogue = Box::leak(Box::new(PartCatalogue::synthetic(PARTS).unwrap()));
        let densities = ResourceDensities::parse(DENSITIES).unwrap();
        let text = "ship = graph-test
version = test
type = VAB
PART {
    part = pod_10
    persistentId = 10
    pos = 0, 3.4, 0
    rot = 0, 0, 0, 1
    istg = -1
    dstg = 0
    modMass = 0
    attm = 0
    link = srb_1
    attN = bottom,srb_1_1|1|0
    RESOURCE {
        name = ElectricCharge
        amount = 50
        maxAmount = 50
        flowState = True
    }
}
PART {
    part = srb_1
    persistentId = 1
    pos = 0, 2.4, 0
    rot = 0, 0, 0, 1
    istg = 0
    dstg = 0
    modMass = 0
    attm = 0
    link = goo_2
    attN = top,pod_10_1|-1|0
    MODULE {
        name = ModuleEngines
        isEnabled = True
        EngineIgnited = True
        stagingEnabled = True
        thrustPercentage = 75
    }
    RESOURCE {
        name = SolidFuel
        amount = 140
        maxAmount = 140
        flowState = True
        flowMode = Both
    }
}
PART {
    part = goo_2
    persistentId = 2
    pos = 0.5, 2.4, 0
    rot = 0, 0, 0, 1
    istg = 1
    dstg = 1
    modMass = 0
    attm = 1
    srfN = srfAttach,srb_1
    RESOURCE {
        name = SolidFuel
        amount = 1
        maxAmount = 1
        flowState = False
    }
}";
        let craft = Craft::parse(text, catalogue).unwrap();
        (catalogue, densities, craft)
    }

    #[test]
    fn detach_and_restore_keep_import_identity_attachment_and_saved_state() {
        let (_catalogue, densities, craft) = imported_graph();
        let assembled = assembly::assemble(&craft, &densities).unwrap();
        let mut graph = VabCraftGraph::from_assembled(&assembled).unwrap();
        let pod = VabPartId(10);
        let srb = VabPartId(1);
        let goo = VabPartId(2);
        let srb_core_id = graph.node(srb).unwrap().core_id;
        let goo_core_id = graph.node(goo).unwrap().core_id;

        assert_eq!(graph.children(pod).unwrap(), [srb]);
        assert_eq!(graph.children(srb).unwrap(), [goo]);
        let source_srb = graph.source_part(srb).unwrap();
        assert_eq!(source_srb.inverse_stage, 0);
        assert_eq!(source_srb.decouple_stage, 0);
        assert_eq!(source_srb.engines[0].thrust_percentage, 75.0);
        assert!(source_srb.engines[0].ignited);
        assert_eq!(source_srb.resources[0].store.amount, 140.0);
        assert_eq!(
            source_srb.resources[0].flow_mode,
            ksp_assets::craft::SavedFlowMode::Both
        );

        assert_eq!(graph.detach_subtree(srb), Ok(pod));
        assert_eq!(graph.node(srb).unwrap().parent, None);
        assert_eq!(graph.node(srb).unwrap().core_id, srb_core_id);
        assert_eq!(graph.node(goo).unwrap().parent, Some(srb));
        assert_eq!(graph.node(goo).unwrap().core_id, goo_core_id);
        assert_eq!(
            graph.node(goo).unwrap().attachment,
            Some(VabAttachment::Surface)
        );
        assert_eq!(graph.children(pod).unwrap(), []);

        assert_eq!(graph.reattach_saved_edge(srb), Ok(pod));
        assert_eq!(graph.node(srb).unwrap().parent, Some(pod));
        assert_eq!(
            graph.node(srb).unwrap().attachment,
            Some(VabAttachment::Stack {
                parent_node: 0,
                parent_offset: [1.0, 1.0, 0.0],
                child_node: 0,
                child_offset: [1.0, -1.0, 0.0],
            })
        );
        assert_eq!(graph.children(srb).unwrap(), [goo]);
        assert_eq!(
            graph.source_part(srb).unwrap().resources[0].store.amount,
            140.0
        );
    }

    #[test]
    fn root_detach_and_missing_identity_fail_without_mutation() {
        let (_catalogue, densities, craft) = imported_graph();
        let assembled = assembly::assemble(&craft, &densities).unwrap();
        let mut graph = VabCraftGraph::from_assembled(&assembled).unwrap();
        let before = graph.nodes().to_vec();
        assert_eq!(
            graph.detach_subtree(VabPartId(10)),
            Err(VabGraphError::AlreadyRoot(VabPartId(10)))
        );
        assert_eq!(
            graph.detach_subtree(VabPartId(99)),
            Err(VabGraphError::MissingPart(VabPartId(99)))
        );
        assert_eq!(graph.nodes(), before);
    }
}
