//! Osculating two-body elements from body-relative fixed-frame state vectors.
//!
//! As in KSP's `UpdateFromFixedVectors`, the reference plane is XY and +Z is
//! its north pole; +X is the zero-longitude direction. These are KSP's fixed
//! vectors, not Unity world vectors (KSP converts those through `Zup`). All
//! angles below are radians, unlike KSP's degree-valued inclination, LAN and
//! argument of periapsis. This is not a full port of KSP's orbit object.

use std::f64::consts::TAU;

/// Classical elements at the instant represented by the input state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitElements {
    pub eccentricity: f64,
    /// Signed: positive for ellipses, negative for hyperbolas, infinity for parabolas.
    pub semi_major_axis: f64,
    pub semi_latus_rectum: f64,
    pub specific_energy: f64,
    pub inclination: f64,
    pub longitude_of_ascending_node: f64,
    pub argument_of_periapsis: f64,
    pub true_anomaly: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbitError {
    /// Inputs must be finite, with positive gravitational parameter and radius.
    InvalidInput,
    /// A radial trajectory has no uniquely defined orbital plane.
    RadialTrajectory,
    /// Intermediate results cannot be represented reliably as f64.
    NumericalOverflow,
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: [f64; 3]) -> f64 {
    a[0].hypot(a[1]).hypot(a[2])
}
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    a.map(|x| x * s)
}
fn angle(a: [f64; 3], b: [f64; 3], normal: [f64; 3]) -> f64 {
    dot(cross(a, b), normal).atan2(dot(a, b)).rem_euclid(TAU)
}

/// Computes osculating elements for `position`, `velocity`, and positive `mu`.
///
/// Circular orbits use argument of periapsis zero and measure true anomaly
/// from the ascending node. Equatorial orbits use LAN zero and +X as the
/// node, including retrograde orbits. Angles are measured in the direction of
/// motion. Nearly circular/equatorial states within 1e-12 use these conventions.
/// Radial states are rejected instead of inventing an orbital plane as KSP does.
/// Parabolic states have infinite semi-major axis; no anomaly/time propagation
/// or KSP frame conversion is attempted. Units must be consistent.
pub fn elements_from_state_vectors(
    position: [f64; 3],
    velocity: [f64; 3],
    mu: f64,
) -> Result<OrbitElements, OrbitError> {
    if !mu.is_finite()
        || mu <= 0.0
        || !position
            .iter()
            .chain(velocity.iter())
            .all(|x| x.is_finite())
    {
        return Err(OrbitError::InvalidInput);
    }
    let r = norm(position);
    if r == 0.0 {
        return Err(OrbitError::InvalidInput);
    }
    let speed = norm(velocity);
    if !r.is_finite() || !speed.is_finite() {
        return Err(OrbitError::NumericalOverflow);
    }
    if speed == 0.0 {
        return Err(OrbitError::RadialTrajectory);
    }
    let rhat = scale(position, 1.0 / r);
    let vhat = scale(velocity, 1.0 / speed);
    let plane = cross(rhat, vhat);
    let sin_angle = norm(plane);
    if sin_angle <= 1e-14 {
        return Err(OrbitError::RadialTrajectory);
    }
    let hhat = scale(plane, 1.0 / sin_angle);
    let h = r * speed * sin_angle;
    let p = h * (h / mu);
    let speed2 = dot(velocity, velocity);
    let energy = speed2 / 2.0 - mu / r;
    // e = (v × h)/mu - r̂, evaluated using the unit angular momentum.
    let vxh = scale(cross(velocity, hhat), h / mu);
    let evec = [vxh[0] - rhat[0], vxh[1] - rhat[1], vxh[2] - rhat[2]];
    let e = norm(evec);
    if !h.is_finite() || !p.is_finite() || p <= 0.0 || !energy.is_finite() || !e.is_finite() {
        return Err(OrbitError::NumericalOverflow);
    }
    // A finite, nonzero specific energy defines a finite semi-major axis even
    // for near-parabolic trajectories. Only zero energy is parabolic.
    let a = if energy == 0.0 {
        f64::INFINITY
    } else {
        -mu / (2.0 * energy)
    };
    if energy != 0.0 && !a.is_finite() {
        return Err(OrbitError::NumericalOverflow);
    }
    let node = [-hhat[1], hhat[0], 0.0];
    let node_len = norm(node);
    let nhat = if node_len <= 1e-12 {
        [1.0, 0.0, 0.0]
    } else {
        scale(node, 1.0 / node_len)
    };
    let peri = if e <= 1e-12 {
        nhat
    } else {
        scale(evec, 1.0 / e)
    };
    Ok(OrbitElements {
        eccentricity: e,
        semi_major_axis: a,
        semi_latus_rectum: p,
        specific_energy: energy,
        inclination: node_len.atan2(hhat[2]),
        longitude_of_ascending_node: if node_len <= 1e-12 {
            0.0
        } else {
            nhat[1].atan2(nhat[0]).rem_euclid(TAU)
        },
        argument_of_periapsis: if e <= 1e-12 {
            0.0
        } else {
            angle(nhat, peri, hhat)
        },
        true_anomaly: angle(peri, rhat, hhat),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-12, "{a} != {b}");
    }
    #[test]
    fn circular_and_retrograde() {
        let o = elements_from_state_vectors([0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], 1.0).unwrap();
        close(o.eccentricity, 0.0);
        close(o.semi_major_axis, 1.0);
        close(o.true_anomaly, PI / 2.0);
        let o = elements_from_state_vectors([0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], 1.0).unwrap();
        close(o.inclination, PI);
        close(o.true_anomaly, PI / 2.0);
        close(o.longitude_of_ascending_node, 0.0);
    }
    #[test]
    fn inclined_eccentric_periapsis() {
        // Periapsis on +Y, ascending node +Y, inclination 90 degrees.
        let o =
            elements_from_state_vectors([0.0, 1.0, 0.0], [0.0, 0.0, 1.5_f64.sqrt()], 1.0).unwrap();
        close(o.eccentricity, 0.5);
        close(o.semi_major_axis, 2.0);
        close(o.semi_latus_rectum, 1.5);
        close(o.inclination, PI / 2.0);
        close(o.longitude_of_ascending_node, PI / 2.0);
        close(o.argument_of_periapsis, 0.0);
        close(o.true_anomaly, 0.0);
    }
    #[test]
    fn hyperbola_and_parabola() {
        let o = elements_from_state_vectors([1.0, 0.0, 0.0], [0.0, 2.0, 0.0], 1.0).unwrap();
        close(o.eccentricity, 3.0);
        close(o.semi_major_axis, -0.5);
        let o = elements_from_state_vectors([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], 1.0).unwrap();
        close(o.eccentricity, 1.0);
        assert!(o.semi_major_axis.is_infinite());
    }
    #[test]
    fn near_parabolic_nonzero_energy_keeps_finite_semimajor_axis() {
        let epsilon = 1e-10_f64;
        let bound =
            elements_from_state_vectors([1.0, 0.0, 0.0], [0.0, (2.0 - epsilon).sqrt(), 0.0], 1.0)
                .unwrap();
        assert!(bound.eccentricity < 1.0);
        assert!(bound.semi_major_axis.is_finite());
        assert!(bound.semi_major_axis > 1e9);

        let unbound =
            elements_from_state_vectors([1.0, 0.0, 0.0], [0.0, (2.0 + epsilon).sqrt(), 0.0], 1.0)
                .unwrap();
        assert!(unbound.eccentricity > 1.0);
        assert!(unbound.semi_major_axis.is_finite());
        assert!(unbound.semi_major_axis < -1e9);
    }

    #[test]
    fn rejects_invalid_and_radial() {
        assert_eq!(
            elements_from_state_vectors([0.0; 3], [1.0; 3], 1.0),
            Err(OrbitError::InvalidInput)
        );
        assert_eq!(
            elements_from_state_vectors([1.0, 0.0, 0.0], [2.0, 0.0, 0.0], 1.0),
            Err(OrbitError::RadialTrajectory)
        );
        assert_eq!(
            elements_from_state_vectors([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], f64::NAN),
            Err(OrbitError::InvalidInput)
        );
    }
}
