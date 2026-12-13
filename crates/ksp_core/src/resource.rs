//! Amount and flow predicates from KSP's `PartResource`.
//!
//! This deliberately does not implement resource transfer or game events.

/// The directional flags used by `PartResource.FlowMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FlowMode {
    #[default]
    None = 0,
    Out = 1,
    In = 2,
    Both = 3,
}

/// The fields needed by the original amount and flow predicates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PartResource {
    pub amount: f64,
    pub max_amount: f64,
    pub flow_state: bool,
    pub flow_mode: FlowMode,
}

impl PartResource {
    /// Positive demand checks for available amount; negative demand checks for
    /// spare capacity. This overload intentionally ignores flow state and mode.
    pub fn can_provide_demand(&self, demand: f64) -> bool {
        if demand > 0.0 {
            self.amount > 0.0
        } else if demand < 0.0 {
            self.amount < self.max_amount
        } else {
            false
        }
    }

    /// Checks availability and whether flow is enabled in the given direction.
    /// Pulling removes resource; pushing adds it.
    pub fn can_provide(&self, pulling: bool) -> bool {
        let available = if pulling {
            self.amount > 0.0
        } else {
            self.amount < self.max_amount
        };
        available && self.flowing(pulling)
    }

    /// Checks directional flow permission independently of amount or capacity.
    pub fn flowing(&self, pulling: bool) -> bool {
        let direction = if pulling { FlowMode::Out } else { FlowMode::In };
        self.flow_state && (self.flow_mode as u8 & direction as u8) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_flow_and_availability() {
        for (mode, out, input) in [
            (FlowMode::None, false, false),
            (FlowMode::Out, true, false),
            (FlowMode::In, false, true),
            (FlowMode::Both, true, true),
        ] {
            for enabled in [false, true] {
                let mut resource = PartResource {
                    amount: 1.0,
                    max_amount: 2.0,
                    flow_state: enabled,
                    flow_mode: mode,
                };
                assert_eq!(resource.flowing(true), enabled && out);
                assert_eq!(resource.flowing(false), enabled && input);
                assert_eq!(resource.can_provide(true), enabled && out);
                assert_eq!(resource.can_provide(false), enabled && input);
                resource.amount = 0.0;
                assert!(!resource.can_provide(true));
                assert_eq!(resource.flowing(true), enabled && out);
                resource.amount = 2.0;
                assert!(!resource.can_provide(false));
                assert_eq!(resource.flowing(false), enabled && input);
            }
        }
    }

    #[test]
    fn demand_overload_checks_sign_not_magnitude_or_flow() {
        let mut resource = PartResource {
            amount: 1.0,
            max_amount: 2.0,
            ..Default::default()
        };
        assert!(resource.can_provide_demand(100.0));
        assert!(resource.can_provide_demand(-100.0));
        for demand in [0.0, -0.0, f64::NAN] {
            assert!(!resource.can_provide_demand(demand));
        }
        resource.amount = 0.0;
        assert!(!resource.can_provide_demand(1.0));
        assert!(resource.can_provide_demand(-1.0));
        resource.amount = 2.0;
        assert!(resource.can_provide_demand(1.0));
        assert!(!resource.can_provide_demand(-1.0));
        resource.amount = 3.0;
        assert!(!resource.can_provide_demand(-1.0));
        resource.amount = -1.0;
        assert!(!resource.can_provide_demand(1.0));
        resource.amount = f64::NAN;
        assert!(!resource.can_provide_demand(1.0));
        assert!(!resource.can_provide_demand(-1.0));
    }
}
