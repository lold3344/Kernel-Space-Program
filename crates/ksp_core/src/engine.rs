//! A restricted, scalar portion of KSP's engine thrust calculation.
//!
//! Source: `ModuleEngines.RequiredPropellantMass` and `CalculateThrust` in
//! `Assets/Scripts/Assembly-CSharp/ModuleEngines.cs`. Curve evaluations and
//! `ModifyFlow()` are inputs; this module does not simulate an entire engine.

/// The mass flow and thrust calculated before requesting propellant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RequestedThrust {
    /// Requested propellant mass per second.
    pub mass_flow: f64,
    /// Thrust before propellant availability and vessel engine-power scaling.
    pub thrust: f64,
    /// Requested propellant mass over the fixed time step.
    pub propellant_mass: f64,
}

/// Port of the arithmetic in `ModuleEngines.RequiredPropellantMass`.
///
/// `real_isp` is the already evaluated specific impulse including any enabled
/// Isp curve multipliers; `flow_multiplier` is the result of `ModifyFlow()`.
/// Units must be consistent (KSP typically uses tonnes, seconds and kN).
/// Inputs are assumed finite, physically meaningful, and already adjusted for
/// throttle and flow limits. The original uses floats for intermediate values;
/// this implementation intentionally performs all arithmetic in `f64`.
pub fn requested_thrust(
    max_fuel_flow: f64,
    throttle: f64,
    flow_multiplier: f64,
    mult_flow: f64,
    isp: [f64; 3],
    fixed_delta_time: f64,
) -> RequestedThrust {
    let mass_flow = (max_fuel_flow * throttle) * (flow_multiplier * mult_flow);
    let exhaust_velocity = (isp[0] * isp[1]) * isp[2];
    RequestedThrust {
        mass_flow,
        thrust: mass_flow * exhaust_velocity,
        propellant_mass: mass_flow * fixed_delta_time,
    }
}

/// Port of the final multiplication in `ModuleEngines.CalculateThrust`.
///
/// `propellant_fraction` is the fraction returned by `RequestPropellant`, or
/// zero on flameout / one for infinite propellant. It is not clamped here,
/// matching the source. Vessel engine-power scaling is applied separately by
/// the source caller and is not included.
pub fn available_thrust(requested: RequestedThrust, propellant_fraction: f64) -> f64 {
    requested.thrust * propellant_fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_flow_with_isp_and_flow_modifiers() {
        // Independent source-formula fixture: 2 * .5 * (.8 * 1.25) = 1 t/s;
        // 300 * 10 * .9 = 2700 m/s; thrust = 2700 kN.
        let result = requested_thrust(2.0, 0.5, 0.8, 1.25, [300.0, 10.0, 0.9], 0.02);
        assert!((result.mass_flow - 1.0).abs() < 1e-12);
        assert!((result.thrust - 2700.0).abs() < 1e-12);
        assert!((result.propellant_mass - 0.02).abs() < 1e-12);
        assert_eq!(available_thrust(result, 1.0), 2700.0);
        assert_eq!(available_thrust(result, 0.25), 675.0);
        assert_eq!(available_thrust(result, 0.0), 0.0);
    }

    #[test]
    fn zero_throttle_requests_no_propellant_or_thrust() {
        let result = requested_thrust(2.0, 0.0, 1.0, 1.0, [300.0, 10.0, 1.0], 0.02);
        assert_eq!(result.mass_flow, 0.0);
        assert_eq!(result.propellant_mass, 0.0);
        assert_eq!(available_thrust(result, 1.0), 0.0);
    }

    #[test]
    fn time_step_changes_requested_mass_not_thrust() {
        let short = requested_thrust(2.0, 0.5, 0.5, 1.0, [200.0, 10.0, 1.0], 0.02);
        let long = requested_thrust(2.0, 0.5, 0.5, 1.0, [200.0, 10.0, 1.0], 0.04);
        assert_eq!(short.thrust, 1000.0);
        assert_eq!(long.thrust, 1000.0);
        assert_eq!(short.propellant_mass, 0.01);
        assert_eq!(long.propellant_mass, 0.02);
    }
}
