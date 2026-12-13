//! Allocation-free flight control state. Custom axes have a compile-time capacity.
//!
//! The original uses `float`; this port intentionally uses `f64`.

#[derive(Debug, Clone, PartialEq)]
pub struct FlightCtrlState<const N: usize> {
    pub main_throttle: f64,
    pub roll: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub roll_trim: f64,
    pub yaw_trim: f64,
    pub pitch_trim: f64,
    pub wheel_steer: f64,
    pub wheel_steer_trim: f64,
    pub wheel_throttle: f64,
    pub wheel_throttle_trim: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub kill_rot: bool,
    pub gear_up: bool,
    pub gear_down: bool,
    pub headlight: bool,
    pub custom_axes: [f64; N],
}

impl<const N: usize> Default for FlightCtrlState<N> {
    fn default() -> Self {
        Self {
            main_throttle: 0.0,
            roll: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            roll_trim: 0.0,
            yaw_trim: 0.0,
            pitch_trim: 0.0,
            wheel_steer: 0.0,
            wheel_steer_trim: 0.0,
            wheel_throttle: 0.0,
            wheel_throttle_trim: 0.0,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            kill_rot: false,
            gear_up: false,
            gear_down: false,
            headlight: false,
            custom_axes: [0.0; N],
        }
    }
}

impl<const N: usize> FlightCtrlState<N> {
    /// Matches KSP's exact zero checks; throttle, trims and wheel throttle are ignored.
    pub fn is_idle(&self) -> bool {
        self.roll == 0.0
            && self.pitch == 0.0
            && self.yaw == 0.0
            && self.x == 0.0
            && self.y == 0.0
            && self.z == 0.0
            && self.wheel_steer == 0.0
    }

    /// Checks the stock numeric controls, not flags or custom axes.
    pub fn is_neutral(&self) -> bool {
        self.is_idle()
            && self.main_throttle == 0.0
            && self.roll_trim == 0.0
            && self.pitch_trim == 0.0
            && self.yaw_trim == 0.0
            && self.wheel_steer_trim == 0.0
            && self.wheel_throttle == 0.0
            && self.wheel_throttle_trim == 0.0
    }

    /// Copies all controls and the overlapping custom axes; extra destination axes remain unchanged.
    pub fn copy_from<const M: usize>(&mut self, source: &FlightCtrlState<M>) {
        self.main_throttle = source.main_throttle;
        self.roll = source.roll;
        self.yaw = source.yaw;
        self.pitch = source.pitch;
        self.roll_trim = source.roll_trim;
        self.yaw_trim = source.yaw_trim;
        self.pitch_trim = source.pitch_trim;
        self.wheel_steer = source.wheel_steer;
        self.wheel_steer_trim = source.wheel_steer_trim;
        self.wheel_throttle = source.wheel_throttle;
        self.wheel_throttle_trim = source.wheel_throttle_trim;
        self.x = source.x;
        self.y = source.y;
        self.z = source.z;
        self.kill_rot = source.kill_rot;
        self.gear_up = source.gear_up;
        self.gear_down = source.gear_down;
        self.headlight = source.headlight;
        let count = N.min(M);
        self.custom_axes[..count].copy_from_slice(&source.custom_axes[..count]);
    }

    /// Copies selected stock axes using the bit values from `KSPAxisGroup`.
    /// The decompiled source gates both Y and Z on TranslateZ; executable parity is unverified.
    pub fn masked_copy_from<const M: usize>(&mut self, source: &FlightCtrlState<M>, mask: i32) {
        if mask & 0x40 != 0 {
            self.main_throttle = source.main_throttle;
        }
        if mask & 4 != 0 {
            self.roll = source.roll;
            self.roll_trim = source.roll_trim;
        }
        if mask & 2 != 0 {
            self.yaw = source.yaw;
            self.yaw_trim = source.yaw_trim;
        }
        if mask & 1 != 0 {
            self.pitch = source.pitch;
            self.pitch_trim = source.pitch_trim;
        }
        if mask & 0x80 != 0 {
            self.wheel_steer = source.wheel_steer;
            self.wheel_steer_trim = source.wheel_steer_trim;
        }
        if mask & 0x100 != 0 {
            self.wheel_throttle = source.wheel_throttle;
            self.wheel_throttle_trim = source.wheel_throttle_trim;
        }
        if mask & 8 != 0 {
            self.x = source.x;
        }
        if mask & 0x20 != 0 {
            self.y = source.y;
            self.z = source.z;
        }
    }

    /// Clears controls and flags but preserves trims and custom axes.
    pub fn neutralize(&mut self) {
        self.main_throttle = 0.0;
        self.neutralize_stick();
        self.wheel_throttle = 0.0;
        self.x = 0.0;
        self.y = 0.0;
        self.z = 0.0;
        self.kill_rot = false;
        self.gear_up = false;
        self.gear_down = false;
        self.headlight = false;
    }

    pub fn neutralize_stick(&mut self) {
        self.roll = 0.0;
        self.yaw = 0.0;
        self.pitch = 0.0;
        self.wheel_steer = 0.0;
    }

    pub fn reset_trim(&mut self) {
        self.roll_trim = 0.0;
        self.yaw_trim = 0.0;
        self.pitch_trim = 0.0;
        self.wheel_steer_trim = 0.0;
        self.wheel_throttle_trim = 0.0;
    }

    /// Clears stock controls, flags, and trims, but not custom axes.
    pub fn neutralize_all(&mut self) {
        self.neutralize();
        self.reset_trim();
    }

    /// Stock order is pitch, roll, yaw (not pitch, yaw, roll).
    pub fn get_pyr(&self) -> [f64; 3] {
        [self.pitch, self.roll, self.yaw]
    }
    pub fn get_xyz(&self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
    pub fn get_wheels(&self) -> [f64; 2] {
        [self.wheel_steer, self.wheel_throttle]
    }
}

#[cfg(test)]
mod tests {
    use super::FlightCtrlState;

    #[test]
    fn idle_and_neutral_follow_stock_field_selection() {
        let mut s = FlightCtrlState::<1> {
            main_throttle: 0.5,
            wheel_throttle: 0.2,
            roll_trim: 0.1,
            kill_rot: true,
            custom_axes: [1.0],
            ..Default::default()
        };
        assert!(s.is_idle());
        assert!(!s.is_neutral());
        s.neutralize_all();
        assert!(s.is_neutral());
        assert_eq!(s.custom_axes, [1.0]);
        s.x = f64::NAN;
        assert!(!s.is_idle());
        assert!(!s.is_neutral());
    }

    #[test]
    fn neutralization_preserves_expected_fields() {
        let mut s = FlightCtrlState::<1> {
            roll: 1.0,
            wheel_steer: 1.0,
            wheel_throttle: 1.0,
            main_throttle: 1.0,
            roll_trim: 0.5,
            gear_up: true,
            custom_axes: [0.7],
            ..Default::default()
        };
        s.neutralize_stick();
        assert_eq!((s.roll, s.wheel_steer, s.wheel_throttle), (0.0, 0.0, 1.0));
        s.neutralize();
        assert_eq!(
            (s.main_throttle, s.wheel_throttle, s.roll_trim),
            (0.0, 0.0, 0.5)
        );
        assert!(!s.gear_up);
        assert!(!s.is_neutral());
        s.reset_trim();
        assert!(s.is_neutral());
        assert_eq!(s.custom_axes, [0.7]);
    }

    #[test]
    fn copy_overlapping_axes_and_controls() {
        let source = FlightCtrlState::<2> {
            pitch: 0.3,
            headlight: true,
            custom_axes: [1.0, 2.0],
            ..Default::default()
        };
        let mut dest = FlightCtrlState::<3> {
            custom_axes: [4.0, 5.0, 6.0],
            ..Default::default()
        };
        dest.copy_from(&source);
        assert_eq!(dest.custom_axes, [1.0, 2.0, 6.0]);
        assert_eq!(dest.pitch, 0.3);
        assert!(dest.headlight);
        let mut shorter = FlightCtrlState::<1>::default();
        shorter.copy_from(&source);
        assert_eq!(shorter.custom_axes, [1.0]);
    }

    #[test]
    fn masked_copy_preserves_unselected_fields_and_source_axis_quirk() {
        let source = FlightCtrlState::<1> {
            pitch: 1.0,
            pitch_trim: 2.0,
            x: 3.0,
            y: 4.0,
            z: 5.0,
            headlight: true,
            custom_axes: [9.0],
            ..Default::default()
        };
        let mut dest = FlightCtrlState::<1>::default();
        dest.masked_copy_from(&source, 0x10);
        assert_eq!(dest.get_xyz(), [0.0; 3]);
        dest.masked_copy_from(&source, 1 | 8 | 0x20);
        assert_eq!((dest.pitch, dest.pitch_trim), (1.0, 2.0));
        assert_eq!(dest.get_xyz(), [3.0, 4.0, 5.0]);
        assert!(!dest.headlight);
        assert_eq!(dest.custom_axes, [0.0]);
    }

    #[test]
    fn vector_component_order_matches_stock() {
        let s = FlightCtrlState::<0> {
            pitch: 1.0,
            roll: 2.0,
            yaw: 3.0,
            x: 4.0,
            y: 5.0,
            z: 6.0,
            wheel_steer: 7.0,
            wheel_throttle: 8.0,
            ..Default::default()
        };
        assert_eq!(s.get_pyr(), [1.0, 2.0, 3.0]);
        assert_eq!(s.get_xyz(), [4.0, 5.0, 6.0]);
        assert_eq!(s.get_wheels(), [7.0, 8.0]);
    }
}
