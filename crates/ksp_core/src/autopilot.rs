//! Allocation-free attitude hold and simple actuator allocation.
//!
//! Quaternions are `[w, x, y, z]`, rotate body vectors into world space,
//! and use the Hamilton convention. Angular velocity, torques, nozzle positions
//! (relative to centre of mass), and nozzle force directions are body-frame.
//! Units should be radians, seconds, metres, newtons and newton-metres.
//! This is an independent controller, not a reconstruction of KSP SAS.

use crate::control::PidClamp;

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalized<const N: usize>(v: [f64; N]) -> [f64; N] {
    assert!(finite(&v), "non-finite vector");
    let scale = v.iter().fold(0.0_f64, |a, b| a.max(b.abs()));
    assert!(scale > 0.0, "zero vector");
    let scaled = v.map(|x| x / scale);
    let n = scaled.iter().map(|x| x * x).sum::<f64>().sqrt();
    scaled.map(|x| x / n)
}

/// Returns the shortest body-frame rotation vector taking `current` to `target`.
/// Nonzero finite quaternions are normalized. At exactly 180 degrees a
/// deterministic lexicographic axis sign is chosen.
pub fn attitude_error(current: [f64; 4], target: [f64; 4]) -> [f64; 3] {
    let [w, x, y, z] = normalized(current);
    let [a, b, c, d] = normalized(target);
    // conjugate(current) * target
    let mut q = [
        w * a + x * b + y * c + z * d,
        w * b - x * a - y * d + z * c,
        w * c + x * d - y * a - z * b,
        w * d - x * c + y * b - z * a,
    ];
    if q[0] < 0.0 || (q[0] == 0.0 && q[1..].iter().find(|v| **v != 0.0).is_some_and(|v| *v < 0.0)) {
        q = q.map(|v| -v);
    }
    let s = (q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if s < 1e-15 {
        return [2.0 * q[1], 2.0 * q[2], 2.0 * q[3]];
    }
    let angle = 2.0 * s.atan2(q[0]);
    [q[1] * angle / s, q[2] * angle / s, q[3] * angle / s]
}

/// Three independent PI attitude loops plus measured angular-rate damping.
/// Gains and torque limits must be finite and nonnegative. Integration uses
/// `PidClamp` saturation rollback; it does not account for downstream actuator
/// saturation or for saturation caused by rate damping.
#[derive(Clone, Debug)]
pub struct AttitudeHold {
    pid: [PidClamp; 3],
    rate_gain: [f64; 3],
    limit: [f64; 3],
}

impl AttitudeHold {
    pub fn new(kp: [f64; 3], ki: [f64; 3], rate_gain: [f64; 3], limit: [f64; 3]) -> Self {
        assert!(
            kp.iter()
                .chain(&ki)
                .chain(&rate_gain)
                .chain(&limit)
                .all(|x| x.is_finite() && *x >= 0.0)
        );
        Self {
            pid: std::array::from_fn(|i| PidClamp::new(kp[i], ki[i], 0.0, limit[i])),
            rate_gain,
            limit,
        }
    }
    /// Clear controller history when engaging or changing control modes.
    pub fn reset(&mut self) {
        for pid in &mut self.pid {
            pid.reset();
        }
    }
    /// Compute requested body torque. `dt` must be positive and finite.
    pub fn update(
        &mut self,
        current: [f64; 4],
        target: [f64; 4],
        angular_velocity: [f64; 3],
        dt: f64,
    ) -> [f64; 3] {
        assert!(dt.is_finite() && dt > 0.0 && finite(&angular_velocity));
        let error = attitude_error(current, target);
        std::array::from_fn(|i| {
            (self.pid[i].update(error[i], dt) - self.rate_gain[i] * angular_velocity[i])
                .clamp(-self.limit[i], self.limit[i])
        })
    }
}

/// Clamp requested body torque to independent symmetric wheel limits.
/// Returns `(wheel torque, unfulfilled torque)`; no momentum or power model.
pub fn reaction_wheels(request: [f64; 3], limits: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    assert!(finite(&request) && limits.iter().all(|x| x.is_finite() && *x >= 0.0));
    let torque = std::array::from_fn(|i| request[i].clamp(-limits[i], limits[i]));
    (torque, std::array::from_fn(|i| request[i] - torque[i]))
}

/// A fixed-direction thruster. Direction is normalized; thrust is nonnegative.
#[derive(Clone, Copy, Debug)]
pub struct Nozzle {
    pub position: [f64; 3],
    pub direction: [f64; 3],
    pub max_force: f64,
}

/// Resultant force and torque about the supplied nozzle position origin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wrench {
    pub force: [f64; 3],
    pub torque: [f64; 3],
}

/// Deterministically greedily allocate torque in nozzle slice order, writing a
/// continuous throttle in `[0, 1]` for each nozzle into caller-owned storage.
/// Each nozzle minimizes the remaining torque error along its torque vector;
/// this single pass is order-dependent and is not a force-balanced optimizer.
/// Returns the actual net wrench, including unwanted translational force.
pub fn allocate_rcs(request: [f64; 3], nozzles: &[Nozzle], commands: &mut [f64]) -> Wrench {
    assert!(finite(&request) && commands.len() == nozzles.len());
    // Validate all inputs before changing commands.
    for n in nozzles {
        assert!(
            finite(&n.position)
                && finite(&n.direction)
                && n.direction.iter().any(|x| *x != 0.0)
                && n.max_force.is_finite()
                && n.max_force >= 0.0
        );
    }
    let mut remaining = request;
    let mut result = Wrench::default();
    for (n, command) in nozzles.iter().zip(commands.iter_mut()) {
        let direction = normalized(n.direction);
        let force = direction.map(|x| x * n.max_force);
        let torque = cross(n.position, force);
        let scale = torque.iter().fold(0.0_f64, |a, b| a.max(b.abs()));
        let throttle = if scale == 0.0 {
            0.0
        } else {
            let unit = torque.map(|x| x / scale);
            let projection = (0..3)
                .map(|i| (remaining[i] / scale) * unit[i])
                .sum::<f64>();
            (projection / unit.iter().map(|x| x * x).sum::<f64>()).clamp(0.0, 1.0)
        };
        *command = throttle;
        for i in 0..3 {
            result.force[i] += force[i] * throttle;
            result.torque[i] += torque[i] * throttle;
            remaining[i] -= torque[i] * throttle;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;
    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-10, "{a} != {b}");
    }
    #[test]
    fn quaternion_shortest_path_and_body_frame() {
        let q = [0.5_f64.sqrt(), 0.0, 0.0, 0.5_f64.sqrt()];
        let e = attitude_error([1.0, 0.0, 0.0, 0.0], q);
        near(e[2], PI / 2.0);
        assert_eq!(e, attitude_error([1.0, 0.0, 0.0, 0.0], q.map(|x| -x)));
        let e = attitude_error(q, [1.0, 0.0, 0.0, 0.0]);
        near(e[2], -PI / 2.0);
        assert_eq!(
            attitude_error([1.0, 0.0, 0.0, 0.0], [0.0, -1.0, 0.0, 0.0]),
            [PI, 0.0, 0.0]
        );
    }
    #[test]
    fn hold_damps_rate_and_limits_torque() {
        let mut sas = AttitudeHold::new([2.0; 3], [0.0; 3], [1.0; 3], [1.0; 3]);
        let id = [1.0, 0.0, 0.0, 0.0];
        assert_eq!(sas.update(id, id, [0.5, 0.0, 0.0], 0.1), [-0.5, 0.0, 0.0]);
        assert_eq!(sas.update(id, [0.0, 1.0, 0.0, 0.0], [0.0; 3], 0.1)[0], 1.0);
        sas.reset();
    }
    #[test]
    fn wheel_and_rcs_wrench() {
        let (wheel, rest) = reaction_wheels([3.0, -2.0, 0.5], [1.0, 1.0, 1.0]);
        assert_eq!(wheel, [1.0, -1.0, 0.5]);
        assert_eq!(rest, [2.0, -1.0, 0.0]);
        let nozzles = [
            Nozzle {
                position: [1.0, 0.0, 0.0],
                direction: [0.0, 2.0, 0.0],
                max_force: 4.0,
            },
            Nozzle {
                position: [-1.0, 0.0, 0.0],
                direction: [0.0, -1.0, 0.0],
                max_force: 4.0,
            },
        ];
        let mut commands = [0.0; 2];
        let wrench = allocate_rcs([0.0, 0.0, 6.0], &nozzles, &mut commands);
        assert_eq!(commands, [1.0, 0.5]);
        assert_eq!(wrench.force, [0.0, 2.0, 0.0]);
        assert_eq!(wrench.torque, [0.0, 0.0, 6.0]);
        allocate_rcs([0.0, 0.0, -1.0], &nozzles, &mut commands);
        assert_eq!(commands, [0.0; 2]);
    }
    #[test]
    #[should_panic]
    fn rejects_zero_dt() {
        AttitudeHold::new([1.0; 3], [0.0; 3], [0.0; 3], [1.0; 3]).update(
            [1.0, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0; 3],
            0.0,
        );
    }
}
