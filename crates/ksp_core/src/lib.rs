//! Fixed-step, double-precision test-particle orbital simulation.
//!
//! Coordinates are relative to a fixed central body. Use consistent units (for
//! example metres and seconds); `mu` is the body's standard gravitational
//! parameter in length³/time². Particles do not gravitate towards one another.

pub mod assembly;
pub mod autopilot;
pub mod control;
pub mod engine;
pub mod flight;
pub mod flight_control;
pub mod modules;
pub mod orbit;
pub mod part;
pub mod propulsion;
pub mod resource;
pub mod resources;
pub mod session;
pub mod vessel;

/// Acceleration towards a point mass at the origin, `-mu * r / |r|³`.
///
/// Gravity is undefined at the origin; this function panics there. Inputs must
/// be finite, and `mu` must be non-negative.
pub fn gravitational_acceleration(position: [f64; 3], mu: f64) -> [f64; 3] {
    assert!(mu.is_finite() && mu >= 0.0 && position.iter().all(|v| v.is_finite()));
    let r2 = position.iter().map(|x| x * x).sum::<f64>();
    assert!(
        r2 > 0.0 && r2.is_finite(),
        "invalid distance from central body"
    );
    let factor = -mu / r2 / r2.sqrt();
    position.map(|x| x * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gravity_matches_inverse_square_reference() {
        let a = gravitational_acceleration([3.0, 4.0, 0.0], 100.0);
        assert!((a[0] + 2.4).abs() < 1e-14);
        assert!((a[1] + 3.2).abs() < 1e-14);
        assert_eq!(a[2], 0.0);
    }

    #[test]
    #[should_panic(expected = "invalid distance")]
    fn rejects_singular_position() {
        gravitational_acceleration([0.0; 3], 1.0);
    }
}
