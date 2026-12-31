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

/// Snapshot of explicit control values consumed by each deterministic,
/// atmosphere-free simulation tick.
///
/// `throttle` must be finite and within `[0, 1]`; vector components must be
/// finite. Attitude values are caller-defined control axes. Thrust direction is
/// expressed in caller-defined coordinates and is not normalized by this layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FlightCommand {
    ThrottleAttitude { throttle: f64, attitude: [f64; 3] },
    ThrustDirection { throttle: f64, direction: [f64; 3] },
}

/// A discrete stage request, identified by a caller-assigned sequence number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageEvent {
    pub sequence: u64,
    pub stage: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    InvalidCommand,
    InvalidElapsed,
    InvalidConfiguration,
    InvalidEventSequence,
    EventQueueFull,
}

/// Maximum pending stage requests retained by the replay layer.
pub const STAGE_EVENT_CAPACITY: usize = 8;

/// Bounded fixed-step clock. It does not own a vessel, renderer, or environment.
/// Excess accumulated time beyond `max_catch_up` ticks is discarded per advance.
/// Any whole-tick backlog remaining at the cap is dropped; fractional remainder
/// is retained. Tick boundaries snap to due when within `1e-12` of one tick
/// duration, which absorbs ordinary floating-point partitioning error.
#[derive(Clone, Debug)]
pub struct FlightReplay {
    tick_seconds: f64,
    remainder: f64,
    max_catch_up: u32,
    next_tick: u64,
    events: [Option<StageEvent>; STAGE_EVENT_CAPACITY],
    event_head: usize,
    event_len: usize,
    last_event_sequence: Option<u64>,
}

impl FlightReplay {
    /// Creates a replay clock with a positive finite tick duration and nonzero
    /// per-advance tick limit.
    pub fn new(tick_seconds: f64, max_catch_up: u32) -> Result<Self, ReplayError> {
        if !tick_seconds.is_finite() || tick_seconds <= 0.0 || max_catch_up == 0 {
            return Err(ReplayError::InvalidConfiguration);
        }
        Ok(Self {
            tick_seconds,
            remainder: 0.0,
            max_catch_up,
            next_tick: 0,
            events: [None; STAGE_EVENT_CAPACITY],
            event_head: 0,
            event_len: 0,
            last_event_sequence: None,
        })
    }

    /// Drops queued stage events without resetting the lifetime sequence guard.
    pub fn clear_pending_stage_events(&mut self) {
        self.events.fill(None);
        self.event_head = 0;
        self.event_len = 0;
    }

    /// Enqueues an event if its sequence is strictly larger than every sequence
    /// accepted previously. Sequence ordering is lifetime-wide and does not
    /// reset when the queue is drained, preventing a replayed event ID from being
    /// accepted again. Failed pushes leave the queue unchanged.
    pub fn queue_stage_event(&mut self, event: StageEvent) -> Result<(), ReplayError> {
        if self
            .last_event_sequence
            .is_some_and(|last| event.sequence <= last)
        {
            return Err(ReplayError::InvalidEventSequence);
        }
        if self.event_len == STAGE_EVENT_CAPACITY {
            return Err(ReplayError::EventQueueFull);
        }
        let index = (self.event_head + self.event_len) % STAGE_EVENT_CAPACITY;
        self.events[index] = Some(event);
        self.event_len += 1;
        self.last_event_sequence = Some(event.sequence);
        Ok(())
    }

    /// Adds one frame duration and emits zero or more fixed-step inputs in order.
    /// Elapsed time must be finite, nonnegative, and its sum with the retained
    /// remainder must remain finite. Inputs are validated before replay state is
    /// changed. A tick is due when the remainder is at least
    /// `tick_seconds * (1 - 1e-12)`, allowing at most a 1e-12 relative early
    /// boundary to absorb ordinary partitioning error.
    /// The command snapshot is held for every tick produced by this advance.
    /// Pending stage events are each attached to exactly one tick, in FIFO order.
    pub fn advance(
        &mut self,
        elapsed_seconds: f64,
        command: FlightCommand,
        mut tick: impl FnMut(u64, FlightCommand, Option<StageEvent>),
    ) -> Result<u32, ReplayError> {
        if !elapsed_seconds.is_finite() || elapsed_seconds < 0.0 {
            return Err(ReplayError::InvalidElapsed);
        }
        if !command.is_valid() {
            return Err(ReplayError::InvalidCommand);
        }
        let accumulated = self.remainder + elapsed_seconds;
        if !accumulated.is_finite() {
            return Err(ReplayError::InvalidElapsed);
        }
        self.remainder = accumulated;
        let mut count = 0;
        let due_threshold = self.tick_seconds * (1.0 - 1e-12);
        while count < self.max_catch_up && self.remainder >= due_threshold {
            self.remainder = (self.remainder - self.tick_seconds).max(0.0);
            let event = if self.event_len == 0 {
                None
            } else {
                let event = self.events[self.event_head].take();
                self.event_head = (self.event_head + 1) % STAGE_EVENT_CAPACITY;
                self.event_len -= 1;
                event
            };
            tick(self.next_tick, command, event);
            self.next_tick += 1;
            count += 1;
        }
        if self.remainder >= self.tick_seconds {
            self.remainder %= self.tick_seconds;
        }
        Ok(count)
    }

    pub fn next_tick(&self) -> u64 {
        self.next_tick
    }

    pub fn tick_seconds(&self) -> f64 {
        self.tick_seconds
    }
}

impl FlightCommand {
    fn is_valid(self) -> bool {
        let (throttle, vector) = match self {
            Self::ThrottleAttitude { throttle, attitude } => (throttle, attitude),
            Self::ThrustDirection {
                throttle,
                direction,
            } => (throttle, direction),
        };
        throttle.is_finite()
            && (0.0..=1.0).contains(&throttle)
            && vector.iter().all(|value| value.is_finite())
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
