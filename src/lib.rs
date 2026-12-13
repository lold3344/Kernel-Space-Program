pub const FIXED_STEP_SECONDS: f64 = 1.0 / 50.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Body {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
}

impl Body {
    pub fn tick(&mut self, acceleration: [f64; 3]) {
        for (axis, acceleration) in acceleration.into_iter().enumerate() {
            self.velocity[axis] += acceleration * FIXED_STEP_SECONDS;
            self.position[axis] += self.velocity[axis] * FIXED_STEP_SECONDS;
        }
    }

    pub fn relative_position(&self, origin: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|axis| self.position[axis] - origin[axis])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_step_integrates_velocity_and_position() {
        let mut body = Body::default();
        body.tick([0.0, -10.0, 0.0]);
        assert!((body.velocity[1] + 0.2).abs() < 1e-12);
        assert!((body.position[1] + 0.004).abs() < 1e-12);
    }

    #[test]
    fn one_second_of_constant_velocity_takes_fifty_ticks() {
        let mut body = Body {
            position: [0.0; 3],
            velocity: [10.0, -2.0, 0.5],
        };
        for _ in 0..50 {
            body.tick([0.0; 3]);
        }
        for (actual, expected) in body.position.into_iter().zip([10.0, -2.0, 0.5]) {
            assert!((actual - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn relative_coordinates_preserve_small_offsets_at_large_distances() {
        let origin = [1_000_000_000_000.0, -1_000_000_000_000.0, 0.0];
        let body = Body {
            position: [origin[0] + 0.25, origin[1] - 0.5, 2.0],
            velocity: [0.0; 3],
        };
        assert_eq!(body.relative_position(origin), [0.25, -0.5, 2.0]);
        assert_eq!(body.relative_position(body.position), [0.0; 3]);
    }
}
