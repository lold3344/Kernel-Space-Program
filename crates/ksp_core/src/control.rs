#[derive(Clone, Debug)]
pub struct PidClamp {
    pub kp: f64,
    pub ki: f64,
    pub kd: f64,
    pub clamp: f64,
    pub tuning_scalar: f64,
    pub kp_scalar: f64,
    pub ki_scalar: f64,
    pub kd_scalar: f64,
    pub clamp_scalar: f64,
    pub integral: f64,
    pub integral_last: f64,
    pub derivative: f64,
    pub error_last: f64,
    pub output: f64,
    pub ignore_integral: bool,
    pub clamp_integral: bool,
    pub integral_max: f64,
}

impl PidClamp {
    pub fn new(kp: f64, ki: f64, kd: f64, clamp: f64) -> Self {
        Self {
            kp,
            ki,
            kd,
            clamp,
            tuning_scalar: 1.0,
            kp_scalar: 1.0,
            ki_scalar: 1.0,
            kd_scalar: 1.0,
            clamp_scalar: 1.0,
            integral: 0.0,
            integral_last: 0.0,
            derivative: 0.0,
            error_last: 0.0,
            output: 0.0,
            ignore_integral: false,
            clamp_integral: false,
            integral_max: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.error_last = 0.0;
    }

    pub fn reset_integral(&mut self) {
        self.integral = 0.0;
    }

    pub fn update(&mut self, error: f64, dt: f64) -> f64 {
        self.integral_last = self.integral;
        if self.ignore_integral {
            self.integral = 0.0;
        } else {
            self.integral += error * dt;
            if self.clamp_integral {
                // The exported C# adds error * dt a second time in this branch.
                self.integral =
                    (self.integral + error * dt).clamp(-self.integral_max, self.integral_max);
            }
        }
        self.derivative = if dt > 0.0 {
            (error - self.error_last) / dt
        } else {
            0.0
        };
        self.error_last = error;
        self.output = self.kp * self.tuning_scalar * self.kp_scalar * error
            + self.ki * self.tuning_scalar * self.ki_scalar * self.integral
            + self.kd * self.tuning_scalar * self.kd_scalar * self.derivative;
        let limit = self.clamp * self.clamp_scalar;
        if self.output < -limit {
            self.output = -limit;
            self.integral = self.integral_last;
        } else if self.output > limit {
            self.output = limit;
            self.integral = self.integral_last;
        }
        self.output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_pid_terms_and_reset() {
        let mut pid = PidClamp::new(2.0, 3.0, 4.0, 100.0);
        assert_eq!(pid.update(2.0, 0.5), 23.0);
        assert_eq!(pid.update(1.0, 0.5), -1.5);
        pid.reset();
        assert_eq!(pid.integral, 0.0);
        assert_eq!(pid.error_last, 0.0);
    }

    #[test]
    fn saturation_restores_previous_integral() {
        let mut pid = PidClamp::new(10.0, 1.0, 0.0, 1.0);
        pid.integral = 0.25;
        assert_eq!(pid.update(2.0, 0.5), 1.0);
        assert_eq!(pid.integral, 0.25);
        assert_eq!(pid.update(-2.0, 0.5), -1.0);
        assert_eq!(pid.integral, 0.25);
    }

    #[test]
    fn preserves_exported_clamped_integral_behavior() {
        let mut pid = PidClamp::new(0.0, 1.0, 0.0, 100.0);
        pid.clamp_integral = true;
        pid.integral_max = 2.0;
        assert_eq!(pid.update(1.0, 0.5), 1.0);
        assert_eq!(pid.update(10.0, 0.5), 2.0);
        pid.ignore_integral = true;
        assert_eq!(pid.update(0.0, 0.5), 0.0);
    }
}
