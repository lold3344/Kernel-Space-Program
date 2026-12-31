//! Fixed-capacity local and routed resource requests.
//!
//! The caller selects the real or simulation store before requesting, as KSP
//! uses separate resource collections for simulation. Requests mutate that store.

use crate::resource::{FlowMode, PartResource};

// Round toward the original amount if nearest rounding would exceed the budget.
fn transfer_amount(amount: &mut f64, capacity: f64, budget: f64, pulling: bool) -> f64 {
    let old = *amount;
    let mut new = if pulling {
        (old - budget).max(0.0)
    } else {
        (old + budget).min(capacity)
    };
    let mut actual = if pulling { old - new } else { new - old };
    if actual > budget {
        new = if pulling {
            f64::from_bits(new.to_bits() + 1)
        } else {
            f64::from_bits(new.to_bits() - 1)
        };
        actual = if pulling { old - new } else { new - old };
    }
    *amount = new;
    actual
}

/// Fixed-capacity structure-of-arrays storage for one part's resource tanks.
pub struct LocalResources {
    ids: Box<[i32]>,
    amounts: Box<[f64]>,
    capacities: Box<[f64]>,
    enabled: Box<[bool]>,
    modes: Box<[FlowMode]>,
    len: usize,
}

impl LocalResources {
    /// Allocate all storage up front; neither insertion nor requests allocate.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ids: vec![0; capacity].into_boxed_slice(),
            amounts: vec![0.0; capacity].into_boxed_slice(),
            capacities: vec![0.0; capacity].into_boxed_slice(),
            enabled: vec![false; capacity].into_boxed_slice(),
            modes: vec![FlowMode::None; capacity].into_boxed_slice(),
            len: 0,
        }
    }

    /// Add a valid tank, returning false for invalid values, duplicates, or full storage.
    pub fn insert(&mut self, id: i32, resource: PartResource) -> bool {
        if self.len == self.ids.len()
            || self.ids[..self.len].contains(&id)
            || !resource.amount.is_finite()
            || !resource.max_amount.is_finite()
            || resource.amount < 0.0
            || resource.max_amount < resource.amount
        {
            return false;
        }
        let i = self.len;
        self.ids[i] = id;
        self.amounts[i] = resource.amount;
        self.capacities[i] = resource.max_amount;
        self.enabled[i] = resource.flow_state;
        self.modes[i] = resource.flow_mode;
        self.len += 1;
        true
    }

    /// Return a snapshot of a tank, if present.
    pub fn get(&self, id: i32) -> Option<PartResource> {
        let i = self.ids[..self.len].iter().position(|&x| x == id)?;
        Some(PartResource {
            amount: self.amounts[i],
            max_amount: self.capacities[i],
            flow_state: self.enabled[i],
            flow_mode: self.modes[i],
        })
    }

    /// Request from this part only. Positive demand drains, negative fills;
    /// the returned fulfilled amount has the same sign as demand. Flow state
    /// and directional mode are honored. Zero or NaN demand transfers nothing.
    pub fn request_local(&mut self, id: i32, demand: f64) -> f64 {
        if demand == 0.0 || demand.is_nan() {
            return 0.0;
        }
        let Some(i) = self.ids[..self.len].iter().position(|&x| x == id) else {
            return 0.0;
        };
        let pulling = demand > 0.0;
        let resource = PartResource {
            amount: self.amounts[i],
            max_amount: self.capacities[i],
            flow_state: self.enabled[i],
            flow_mode: self.modes[i],
        };
        if !resource.can_provide(pulling) {
            return 0.0;
        }
        let actual = transfer_amount(
            &mut self.amounts[i],
            resource.max_amount,
            demand.abs(),
            pulling,
        );
        if pulling { actual } else { -actual }
    }
}

/// Routing scope. Stack follows crossfeed edges and directed fuel lines; vessel
/// ignores connectivity but never crosses ownership; local selects only the requester.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingMode {
    Local,
    Vessel,
    Stack,
}

use crate::part::PartId;
use crate::vessel::VesselStore;

/// Fixed-capacity routed tank storage. IDs must belong to the same VesselStore
/// for the lifetime of this collection; IDs from different stores are indistinguishable.
/// Higher priorities are drained/filled first. Equal-priority tanks share the
/// transfer in proportion to their available amount (or free space when filling).
#[derive(Debug)]
pub struct RoutedResources {
    parts: Vec<PartId>,
    ids: Vec<i32>,
    amounts: Vec<f64>,
    capacities: Vec<f64>,
    enabled: Vec<bool>,
    modes: Vec<FlowMode>,
    priorities: Vec<i32>,
    targets: Vec<PartId>,
    sources: Vec<PartId>,
    tank_capacity: usize,
    line_capacity: usize,
    visited: Box<[bool]>,
    stack: Vec<PartId>,
}

impl RoutedResources {
    /// `part_capacity` must cover every part in the store at request time.
    pub fn with_capacity(part_capacity: usize, tank_capacity: usize, line_capacity: usize) -> Self {
        Self {
            parts: Vec::with_capacity(tank_capacity),
            ids: Vec::with_capacity(tank_capacity),
            amounts: Vec::with_capacity(tank_capacity),
            capacities: Vec::with_capacity(tank_capacity),
            enabled: Vec::with_capacity(tank_capacity),
            modes: Vec::with_capacity(tank_capacity),
            priorities: Vec::with_capacity(tank_capacity),
            targets: Vec::with_capacity(line_capacity),
            sources: Vec::with_capacity(line_capacity),
            tank_capacity,
            line_capacity,
            visited: vec![false; part_capacity].into_boxed_slice(),
            stack: Vec::with_capacity(part_capacity),
        }
    }

    /// Add one unique (part, resource) tank. Invalid values leave storage unchanged.
    pub fn insert(
        &mut self,
        vessels: &VesselStore,
        part: PartId,
        id: i32,
        resource: PartResource,
        priority: i32,
    ) -> bool {
        if !vessels.forest().contains(part)
            || part.0 >= self.visited.len()
            || self.parts.len() == self.tank_capacity
            || !resource.amount.is_finite()
            || !resource.max_amount.is_finite()
            || resource.amount < 0.0
            || resource.max_amount < resource.amount
            || self
                .parts
                .iter()
                .zip(&self.ids)
                .any(|(&p, &r)| p == part && r == id)
        {
            return false;
        }
        self.parts.push(part);
        self.ids.push(id);
        self.amounts.push(resource.amount);
        self.capacities.push(resource.max_amount);
        self.enabled.push(resource.flow_state);
        self.modes.push(resource.flow_mode);
        self.priorities.push(priority);
        true
    }

    /// A line is traversed from consumer `target` to supplying `source`, bypassing
    /// crossfeed flags. Ownership is checked both here and on every request.
    pub fn add_fuel_line(&mut self, vessels: &VesselStore, target: PartId, source: PartId) -> bool {
        if target == source
            || target.0 >= self.visited.len()
            || source.0 >= self.visited.len()
            || self.targets.len() == self.line_capacity
            || !matches!((vessels.owner(target), vessels.owner(source)), (Ok(a), Ok(b)) if a == b)
            || self
                .targets
                .iter()
                .zip(&self.sources)
                .any(|(&t, &s)| t == target && s == source)
        {
            return false;
        }
        self.targets.push(target);
        self.sources.push(source);
        true
    }

    pub fn get(&self, part: PartId, id: i32) -> Option<PartResource> {
        let i = self
            .parts
            .iter()
            .zip(&self.ids)
            .position(|(&p, &r)| p == part && r == id)?;
        Some(PartResource {
            amount: self.amounts[i],
            max_amount: self.capacities[i],
            flow_state: self.enabled[i],
            flow_mode: self.modes[i],
        })
    }

    // Shared traversal for requests and availability quotes. Only scratch is changed.
    fn route(&mut self, vessels: &VesselStore, requester: PartId, mode: RoutingMode) -> bool {
        let Ok(owner) = vessels.owner(requester) else {
            return false;
        };
        if vessels.forest().len() > self.visited.len() {
            return false;
        }
        self.visited.fill(false);
        match mode {
            RoutingMode::Local => self.visited[requester.0] = true,
            RoutingMode::Vessel => {
                for (i, &v) in vessels.owners().iter().enumerate() {
                    self.visited[i] = v == owner;
                }
            }
            RoutingMode::Stack => {
                self.stack.clear();
                self.stack.push(requester);
                self.visited[requester.0] = true;
                let forest = vessels.forest();
                while let Some(p) = self.stack.pop() {
                    // Scan all edges in stable insertion order, in both directions.
                    for (child, parent) in forest.parents().iter().enumerate() {
                        let Some(parent) = *parent else {
                            continue;
                        };
                        let next = if child == p.0 {
                            parent.0
                        } else if parent == p {
                            child
                        } else {
                            continue;
                        };
                        if !self.visited[next]
                            && vessels.owners()[next] == owner
                            && forest.crossfeed()[child]
                            && forest.crossfeed()[parent.0]
                            && forest.attachments()[child].is_some_and(|a| a.crossfeed)
                        {
                            self.visited[next] = true;
                            self.stack.push(PartId(next));
                        }
                    }
                    for (&target, &source) in self.targets.iter().zip(&self.sources) {
                        if target == p
                            && !self.visited[source.0]
                            && vessels.owners().get(source.0) == Some(&owner)
                        {
                            self.visited[source.0] = true;
                            self.stack.push(source);
                        }
                    }
                }
            }
        }
        true
    }

    /// Sum drainable resource units reachable by the same routing and flow rules
    /// as a positive request. Uses preallocated scratch but never changes tanks.
    /// A sum exceeding f64's range is returned as infinity.
    pub fn available(
        &mut self,
        vessels: &VesselStore,
        requester: PartId,
        id: i32,
        mode: RoutingMode,
    ) -> f64 {
        if !self.route(vessels, requester, mode) {
            return 0.0;
        }
        let mut total = 0.0;
        for i in 0..self.parts.len() {
            if self.ids[i] == id
                && self.visited[self.parts[i].0]
                && (PartResource {
                    amount: self.amounts[i],
                    max_amount: self.capacities[i],
                    flow_state: self.enabled[i],
                    flow_mode: self.modes[i],
                })
                .can_provide(true)
            {
                total += self.amounts[i];
            }
        }
        total
    }

    /// Returns signed fulfillment. Non-finite demand, invalid requester, or an
    /// undersized scratch buffer returns zero without changing tanks.
    pub fn request(
        &mut self,
        vessels: &VesselStore,
        requester: PartId,
        id: i32,
        demand: f64,
        mode: RoutingMode,
    ) -> f64 {
        if !demand.is_finite() || demand == 0.0 || !self.route(vessels, requester, mode) {
            return 0.0;
        }
        let pulling = demand > 0.0;
        let mut remaining = demand.abs();
        let mut fulfilled = 0.0;
        let mut last_priority: Option<i32> = None;
        loop {
            let mut priority: Option<i32> = None;
            for i in 0..self.parts.len() {
                if self.ids[i] != id
                    || !self.visited[self.parts[i].0]
                    || !self.enabled[i]
                    || !(PartResource {
                        amount: self.amounts[i],
                        max_amount: self.capacities[i],
                        flow_state: self.enabled[i],
                        flow_mode: self.modes[i],
                    })
                    .can_provide(pulling)
                    || last_priority.is_some_and(|p| self.priorities[i] >= p)
                {
                    continue;
                }
                let available = if pulling {
                    self.amounts[i]
                } else {
                    self.capacities[i] - self.amounts[i]
                };
                if available > 0.0 && priority.is_none_or(|p| self.priorities[i] > p) {
                    priority = Some(self.priorities[i]);
                }
            }
            let Some(p) = priority else {
                break;
            };
            // Incremental proportional allocation avoids overflowing a sum of capacities.
            let mut max = 0.0_f64;
            for i in 0..self.parts.len() {
                if self.ids[i] == id
                    && self.visited[self.parts[i].0]
                    && self.priorities[i] == p
                    && self.enabled[i]
                    && (PartResource {
                        amount: self.amounts[i],
                        max_amount: self.capacities[i],
                        flow_state: self.enabled[i],
                        flow_mode: self.modes[i],
                    })
                    .can_provide(pulling)
                {
                    max = max.max(if pulling {
                        self.amounts[i]
                    } else {
                        self.capacities[i] - self.amounts[i]
                    });
                }
            }
            let mut weight = 0.0;
            for i in 0..self.parts.len() {
                if self.ids[i] == id
                    && self.visited[self.parts[i].0]
                    && self.priorities[i] == p
                    && self.enabled[i]
                    && (PartResource {
                        amount: self.amounts[i],
                        max_amount: self.capacities[i],
                        flow_state: self.enabled[i],
                        flow_mode: self.modes[i],
                    })
                    .can_provide(pulling)
                {
                    weight += (if pulling {
                        self.amounts[i]
                    } else {
                        self.capacities[i] - self.amounts[i]
                    }) / max;
                }
            }
            let mut group_remaining = remaining.min(max * weight);
            for i in 0..self.parts.len() {
                if self.ids[i] != id
                    || !self.visited[self.parts[i].0]
                    || self.priorities[i] != p
                    || !self.enabled[i]
                    || !(PartResource {
                        amount: self.amounts[i],
                        max_amount: self.capacities[i],
                        flow_state: self.enabled[i],
                        flow_mode: self.modes[i],
                    })
                    .can_provide(pulling)
                {
                    continue;
                }
                let available = if pulling {
                    self.amounts[i]
                } else {
                    self.capacities[i] - self.amounts[i]
                };
                let w = available / max;
                if w == 0.0 || weight <= 0.0 {
                    continue;
                }
                let budget = available.min(group_remaining * (w / weight)).min(remaining);
                let actual =
                    transfer_amount(&mut self.amounts[i], self.capacities[i], budget, pulling);
                fulfilled += actual;
                group_remaining = (group_remaining - actual).max(0.0);
                remaining = (remaining - actual).max(0.0);
                weight = (weight - w).max(0.0);
            }
            // Recover representable residuals, including weights that underflowed to zero.
            for i in 0..self.parts.len() {
                if remaining <= 0.0 {
                    break;
                }
                if self.ids[i] != id
                    || !self.visited[self.parts[i].0]
                    || self.priorities[i] != p
                    || !self.enabled[i]
                    || !(PartResource {
                        amount: self.amounts[i],
                        max_amount: self.capacities[i],
                        flow_state: self.enabled[i],
                        flow_mode: self.modes[i],
                    })
                    .can_provide(pulling)
                {
                    continue;
                }
                let actual =
                    transfer_amount(&mut self.amounts[i], self.capacities[i], remaining, pulling);
                fulfilled += actual;
                group_remaining = (group_remaining - actual).max(0.0);
                remaining = (remaining - actual).max(0.0);
            }
            if remaining <= 0.0 {
                break;
            }
            last_priority = Some(p);
        }
        if pulling { fulfilled } else { -fulfilled }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_direction_separation_and_priorities() {
        use crate::part::{Attachment, AttachmentKind};
        let mut v = VesselStore::with_capacity(4, 2);
        let (_, root) = v.insert_root(true).unwrap();
        let edge = Attachment {
            kind: AttachmentKind::Surface,
            crossfeed: false,
        };
        let source = v.insert_child(root, edge, true).unwrap();
        let mut r = RoutedResources::with_capacity(4, 3, 1);
        assert!(r.insert(&v, source, 1, tank(FlowMode::Both, true), 1));
        assert_eq!(r.available(&v, root, 1, RoutingMode::Stack), 0.0);
        assert_eq!(r.available(&v, root, 1, RoutingMode::Vessel), 4.0);
        assert!(r.add_fuel_line(&v, root, source));
        assert_eq!(r.available(&v, root, 1, RoutingMode::Stack), 4.0);
        assert_eq!(r.available(&v, root, 1, RoutingMode::Stack), 4.0);
        assert_eq!(r.get(source, 1).unwrap().amount, 4.0);
        assert_eq!(r.available(&v, source, 1, RoutingMode::Local), 4.0);
        assert_eq!(r.request(&v, root, 1, 1.0, RoutingMode::Stack), 1.0);
        assert!(r.insert(&v, root, 2, tank(FlowMode::Both, true), 1));
        assert_eq!(r.request(&v, source, 2, 1.0, RoutingMode::Stack), 0.0);
        v.detach_subtree(source).unwrap();
        assert_eq!(r.request(&v, root, 1, 1.0, RoutingMode::Stack), 0.0);
        assert_eq!(r.request(&v, root, 1, 1.0, RoutingMode::Vessel), 0.0);
        assert_eq!(r.request(&v, source, 1, -2.0, RoutingMode::Local), -2.0);
    }

    #[test]
    fn routed_proportions_and_validation() {
        use crate::part::{Attachment, AttachmentKind};
        let mut v = VesselStore::with_capacity(3, 1);
        let (_, root) = v.insert_root(true).unwrap();
        let edge = Attachment {
            kind: AttachmentKind::Surface,
            crossfeed: true,
        };
        let a = v.insert_child(root, edge, true).unwrap();
        let b = v.insert_child(root, edge, true).unwrap();
        let mut r = RoutedResources::with_capacity(3, 3, 0);
        assert!(r.insert(&v, a, 1, tank(FlowMode::Both, true), 2));
        let mut t = tank(FlowMode::Both, true);
        t.amount = 8.0;
        assert!(r.insert(&v, b, 1, t, 2));
        assert!(r.insert(&v, root, 1, tank(FlowMode::Both, true), 1));
        assert!(!r.insert(&v, root, 1, t, 1));
        assert_eq!(r.request(&v, root, 1, 6.0, RoutingMode::Stack), 6.0);
        assert_eq!(r.get(a, 1).unwrap().amount, 2.0);
        assert_eq!(r.get(b, 1).unwrap().amount, 4.0);
        assert_eq!(r.get(root, 1).unwrap().amount, 4.0);
        assert_eq!(
            r.request(&v, root, 1, f64::INFINITY, RoutingMode::Vessel),
            0.0
        );
    }

    #[test]
    fn representable_transfers_and_validation() {
        let mut v = VesselStore::with_capacity(2, 1);
        let (_, root) = v.insert_root(true).unwrap();
        let child = v
            .insert_child(
                root,
                crate::part::Attachment {
                    kind: crate::part::AttachmentKind::Surface,
                    crossfeed: true,
                },
                true,
            )
            .unwrap();
        let mut r = RoutedResources::with_capacity(2, 2, 0);
        assert!(r.insert(&v, root, 1, tank(FlowMode::Both, true), 1));
        assert_eq!(r.request(&v, root, 1, 1e20, RoutingMode::Vessel), 4.0);
        assert_eq!(r.request(&v, root, 1, -1e20, RoutingMode::Vessel), -10.0);
        assert_eq!(r.request(&v, root, 1, 1e-20, RoutingMode::Vessel), 0.0);
        assert_eq!(r.get(root, 1).unwrap().amount, 10.0);
        let mut tiny = tank(FlowMode::Both, true);
        tiny.amount = f64::from_bits(1);
        tiny.max_amount = tiny.amount;
        assert!(r.insert(&v, child, 1, tiny, 1));
        assert_eq!(r.request(&v, root, 1, 1e20, RoutingMode::Vessel), 10.0);
        assert_eq!(r.get(child, 1).unwrap().amount, 0.0);

        let mut local = LocalResources::with_capacity(1);
        for (amount, max_amount) in [
            (f64::NAN, 1.0),
            (0.0, f64::INFINITY),
            (-1.0, 1.0),
            (2.0, 1.0),
        ] {
            let mut invalid = tank(FlowMode::Both, true);
            invalid.amount = amount;
            invalid.max_amount = max_amount;
            assert!(!local.insert(1, invalid));
        }
        assert!(local.insert(1, tank(FlowMode::Both, true)));
        assert_eq!(local.request_local(1, 1e-20), 0.0);
        assert_eq!(local.get(1).unwrap().amount, 4.0);
    }

    fn tank(mode: FlowMode, enabled: bool) -> PartResource {
        PartResource {
            amount: 4.0,
            max_amount: 10.0,
            flow_state: enabled,
            flow_mode: mode,
        }
    }

    #[test]
    fn directional_flow_and_signed_transfer() {
        for (mode, out, input) in [
            (FlowMode::None, false, false),
            (FlowMode::Out, true, false),
            (FlowMode::In, false, true),
            (FlowMode::Both, true, true),
        ] {
            for enabled in [false, true] {
                let mut tanks = LocalResources::with_capacity(1);
                assert!(tanks.insert(7, tank(mode, enabled)));
                assert_eq!(
                    tanks.request_local(7, 2.0),
                    if enabled && out { 2.0 } else { 0.0 }
                );
                assert_eq!(
                    tanks.request_local(7, -1.0),
                    if enabled && input { -1.0 } else { 0.0 }
                );
                assert_eq!(
                    tanks.get(7).unwrap().amount,
                    4.0 - if enabled && out { 2.0 } else { 0.0 }
                        + if enabled && input { 1.0 } else { 0.0 }
                );
            }
        }
    }

    #[test]
    fn saturation_missing_and_capacity() {
        let mut tanks = LocalResources::with_capacity(1);
        assert!(tanks.insert(1, tank(FlowMode::Both, true)));
        assert!(!tanks.insert(1, tank(FlowMode::Both, true)));
        assert!(!tanks.insert(2, tank(FlowMode::Both, true)));
        assert_eq!(tanks.request_local(2, 1.0), 0.0);
        assert_eq!(tanks.request_local(1, 100.0), 4.0);
        assert_eq!(tanks.request_local(1, 1.0), 0.0);
        assert_eq!(tanks.request_local(1, -100.0), -10.0);
        assert_eq!(tanks.request_local(1, -1.0), 0.0);
        assert_eq!(tanks.get(1).unwrap().amount, 10.0);
        for demand in [0.0, -0.0, f64::NAN] {
            assert_eq!(tanks.request_local(1, demand), 0.0);
        }
    }

    #[test]
    fn simulation_uses_a_separate_mutable_store() {
        let mut live = LocalResources::with_capacity(1);
        let mut simulation = LocalResources::with_capacity(1);
        assert!(live.insert(1, tank(FlowMode::Both, true)));
        assert!(simulation.insert(1, live.get(1).unwrap()));
        assert_eq!(simulation.request_local(1, 3.0), 3.0);
        assert_eq!(simulation.get(1).unwrap().amount, 1.0);
        assert_eq!(live.get(1).unwrap().amount, 4.0);
    }
}
