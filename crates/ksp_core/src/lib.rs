//! Fixed-step, double-precision test-particle orbital simulation.
//!
//! Coordinates are relative to a fixed central body. Use consistent units (for
//! example metres and seconds); `mu` is the body's standard gravitational
//! parameter in length³/time². Particles do not gravitate towards one another.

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
pub mod scene;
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

/// Dense structure-of-arrays particle storage. Indices remain stable on insert.
#[derive(Default, Debug)]
pub struct Particles {
    positions: [Vec<f64>; 3],
    velocities: [Vec<f64>; 3],
}

impl Particles {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            positions: std::array::from_fn(|_| Vec::with_capacity(capacity)),
            velocities: std::array::from_fn(|_| Vec::with_capacity(capacity)),
        }
    }

    pub fn len(&self) -> usize {
        self.positions[0].len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds a particle and returns its index. Insertion may allocate.
    pub fn add(&mut self, position: [f64; 3], velocity: [f64; 3]) -> usize {
        assert!(
            position
                .iter()
                .chain(velocity.iter())
                .all(|v| v.is_finite())
        );
        let index = self.len();
        for axis in 0..3 {
            self.positions[axis].push(position[axis]);
            self.velocities[axis].push(velocity[axis]);
        }
        index
    }

    pub fn position(&self, index: usize) -> [f64; 3] {
        std::array::from_fn(|axis| self.positions[axis][index])
    }

    pub fn velocity(&self, index: usize) -> [f64; 3] {
        std::array::from_fn(|axis| self.velocities[axis][index])
    }
}

/// Velocity-Verlet integrator with a fixed, positive timestep.
#[derive(Debug, Clone, Copy)]
pub struct Simulation {
    dt: f64,
    mu: f64,
}

impl Simulation {
    pub fn new(dt: f64, mu: f64) -> Self {
        assert!(dt.is_finite() && dt > 0.0);
        assert!(mu.is_finite() && mu >= 0.0);
        Self { dt, mu }
    }

    pub fn timestep(&self) -> f64 {
        self.dt
    }

    /// Advances exactly one fixed timestep without allocating.
    pub fn tick(&self, particles: &mut Particles) {
        let dt = self.dt;
        for i in 0..particles.len() {
            let old_acceleration = gravitational_acceleration(particles.position(i), self.mu);
            for (axis, acceleration) in old_acceleration.iter().enumerate() {
                particles.positions[axis][i] +=
                    particles.velocities[axis][i] * dt + 0.5 * acceleration * dt * dt;
            }
            let new_acceleration = gravitational_acceleration(particles.position(i), self.mu);
            for axis in 0..3 {
                particles.velocities[axis][i] +=
                    0.5 * (old_acceleration[axis] + new_acceleration[axis]) * dt;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn norm(v: [f64; 3]) -> f64 {
        v.iter().map(|x| x * x).sum::<f64>().sqrt()
    }

    #[test]
    fn gravity_matches_inverse_square_reference() {
        let a = gravitational_acceleration([3.0, 4.0, 0.0], 100.0);
        assert!((a[0] + 2.4).abs() < 1e-14);
        assert!((a[1] + 3.2).abs() < 1e-14);
        assert_eq!(a[2], 0.0);
    }

    #[test]
    fn circular_orbit_returns_and_conserves_energy() {
        // Normalized analytic orbit: radius=mu=speed=1, period=2π.
        let steps = 4096;
        let sim = Simulation::new(TAU / steps as f64, 1.0);
        let mut particles = Particles::with_capacity(2);
        particles.add([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        particles.add([0.0, 2.0, 0.0], [-1.0 / 2.0_f64.sqrt(), 0.0, 0.0]);
        for _ in 0..steps {
            sim.tick(&mut particles);
        }
        let p = particles.position(0);
        let v = particles.velocity(0);
        assert!(norm([p[0] - 1.0, p[1], p[2]]) < 1e-5);
        assert!(norm([v[0], v[1] - 1.0, v[2]]) < 1e-5);
        let energy = 0.5 * norm(v).powi(2) - 1.0 / norm(p);
        assert!((energy + 0.5).abs() < 1e-10);
        assert!((norm(particles.position(1)) - 2.0).abs() < 1e-5);
    }

    #[test]
    #[should_panic(expected = "invalid distance")]
    fn rejects_singular_position() {
        gravitational_acceleration([0.0; 3], 1.0);
    }
}
