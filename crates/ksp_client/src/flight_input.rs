use ksp_core::flight_control::{FlightCommand, StageEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlightKey {
    PitchPositive,
    PitchNegative,
    YawPositive,
    YawNegative,
    RollPositive,
    RollNegative,
    Stage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HeldAxes {
    pitch_positive: bool,
    pitch_negative: bool,
    yaw_positive: bool,
    yaw_negative: bool,
    roll_positive: bool,
    roll_negative: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FlightInputState {
    held: HeldAxes,
    stage_down: bool,
    next_stage_sequence: u64,
}

impl FlightInputState {
    pub(crate) fn command(self) -> FlightCommand {
        FlightCommand::ThrottleAttitude {
            throttle: 0.0,
            attitude: [
                axis(self.held.pitch_positive, self.held.pitch_negative),
                axis(self.held.yaw_positive, self.held.yaw_negative),
                axis(self.held.roll_positive, self.held.roll_negative),
            ],
        }
    }

    pub(crate) fn update(
        &mut self,
        key: FlightKey,
        pressed: bool,
        repeat: bool,
    ) -> Option<StageEvent> {
        if key == FlightKey::Stage {
            if !pressed {
                self.stage_down = false;
                return None;
            }
            if repeat || self.stage_down {
                return None;
            }
            let sequence = self.next_stage_sequence;
            let next_sequence = sequence.checked_add(1)?;
            self.next_stage_sequence = next_sequence;
            self.stage_down = true;
            return Some(StageEvent { sequence, stage: 0 });
        }

        let held = match key {
            FlightKey::PitchPositive => &mut self.held.pitch_positive,
            FlightKey::PitchNegative => &mut self.held.pitch_negative,
            FlightKey::YawPositive => &mut self.held.yaw_positive,
            FlightKey::YawNegative => &mut self.held.yaw_negative,
            FlightKey::RollPositive => &mut self.held.roll_positive,
            FlightKey::RollNegative => &mut self.held.roll_negative,
            FlightKey::Stage => unreachable!(),
        };
        if !pressed || !repeat {
            *held = pressed;
        }
        None
    }

    pub(crate) fn neutralize(&mut self) {
        self.held = HeldAxes::default();
        self.stage_down = false;
    }
}

fn axis(positive: bool, negative: bool) -> f64 {
    (if positive { 1.0 } else { 0.0 }) - (if negative { 1.0 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_command_is_neutral() {
        assert_eq!(
            FlightInputState::default().command(),
            FlightCommand::ThrottleAttitude {
                throttle: 0.0,
                attitude: [0.0; 3],
            }
        );
    }

    #[test]
    fn opposing_axes_cancel_and_release_restores_the_other_direction() {
        let mut input = FlightInputState::default();
        input.update(FlightKey::PitchPositive, true, false);
        assert_eq!(input.command().attitude(), [1.0, 0.0, 0.0]);
        input.update(FlightKey::PitchNegative, true, false);
        assert_eq!(input.command().attitude(), [0.0, 0.0, 0.0]);
        input.update(FlightKey::PitchPositive, false, false);
        assert_eq!(input.command().attitude(), [-1.0, 0.0, 0.0]);
        input.update(FlightKey::PitchNegative, false, false);
        assert_eq!(input.command().attitude(), [0.0; 3]);
    }

    #[test]
    fn stage_is_one_shot_per_press_and_sequences_are_monotonic() {
        let mut input = FlightInputState::default();
        assert_eq!(
            input.update(FlightKey::Stage, true, false),
            Some(StageEvent {
                sequence: 0,
                stage: 0,
            })
        );
        assert_eq!(input.update(FlightKey::Stage, true, true), None);
        assert_eq!(input.update(FlightKey::Stage, true, false), None);
        input.update(FlightKey::Stage, false, false);
        assert_eq!(
            input.update(FlightKey::Stage, true, false),
            Some(StageEvent {
                sequence: 1,
                stage: 0,
            })
        );
    }

    #[test]
    fn stage_sequence_exhaustion_does_not_latch_the_key() {
        let mut input = FlightInputState {
            next_stage_sequence: u64::MAX,
            ..FlightInputState::default()
        };
        assert_eq!(input.update(FlightKey::Stage, true, false), None);
        assert_eq!(input.update(FlightKey::Stage, true, false), None);
        input.update(FlightKey::Stage, false, false);
        assert_eq!(input.update(FlightKey::Stage, true, false), None);
    }

    #[test]
    fn neutralize_clears_axes_and_stage_key_but_not_sequence() {
        let mut input = FlightInputState::default();
        input.update(FlightKey::RollPositive, true, false);
        input.update(FlightKey::Stage, true, false);
        input.neutralize();
        assert_eq!(input.command().attitude(), [0.0; 3]);
        assert_eq!(
            input
                .update(FlightKey::Stage, true, false)
                .unwrap()
                .sequence,
            1
        );
    }

    trait Attitude {
        fn attitude(self) -> [f64; 3];
    }

    impl Attitude for FlightCommand {
        fn attitude(self) -> [f64; 3] {
            match self {
                FlightCommand::ThrottleAttitude { attitude, .. } => attitude,
                FlightCommand::ThrustDirection { .. } => unreachable!(),
            }
        }
    }
}
