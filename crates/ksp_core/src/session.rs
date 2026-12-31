//! Headless owner for bounded simulation time and session-level vessel state.
//!
//! A session deliberately has no client, renderer, or view handles. Its state
//! remains authoritative while callers attach, detach, or replace presentation.

use crate::flight::{FlightError, VesselState};
use crate::flight_control::{FlightCommand, FlightReplay, ReplayError, StageEvent};

/// Stable identity assigned to a vessel registered with a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionVesselId(u64);

impl SessionVesselId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// A vessel's session-owned identity and rigid-body state.
#[derive(Clone, Copy, Debug)]
pub struct SessionVessel {
    pub id: SessionVesselId,
    pub body: VesselState,
}

/// Typed input submitted to the session. Flight command updates are accepted in
/// submission order and the latest value is held per vessel; stage events enter
/// the replay's bounded FIFO and are delivered once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionCommand {
    SetFlight {
        vessel: SessionVesselId,
        command: FlightCommand,
    },
    Stage(StageEvent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    Replay(ReplayError),
    Physics(FlightError),
    VesselCapacityExceeded,
    UnknownVessel(SessionVesselId),
    InvalidVesselState,
    VesselIdExhausted,
    ActiveVesselUnavailable,
    PhysicsTimestepMismatch,
    SimulationTimeOverflow,
}

impl From<ReplayError> for SessionError {
    fn from(error: ReplayError) -> Self {
        Self::Replay(error)
    }
}

/// Persistent headless session state for bounded time, vessel snapshots, and
/// queued commands. `advance_physics` can step snapshots with a caller-supplied
/// rigid-body integrator and per-tick inputs.
#[derive(Clone, Debug)]
pub struct Session {
    replay: FlightReplay,
    vessels: Vec<SessionVessel>,
    vessel_capacity: usize,
    next_vessel_id: u64,
    active_vessel: Option<SessionVesselId>,
    active_commands: Vec<(SessionVesselId, FlightCommand)>,
    simulation_time: f64,
}

mod physics;

impl Session {
    pub fn new(
        tick_seconds: f64,
        max_catch_up: u32,
        vessel_capacity: usize,
    ) -> Result<Self, SessionError> {
        Ok(Self {
            replay: FlightReplay::new(tick_seconds, max_catch_up)?,
            vessels: Vec::with_capacity(vessel_capacity),
            vessel_capacity,
            next_vessel_id: 0,
            active_vessel: None,
            active_commands: Vec::with_capacity(vessel_capacity),
            simulation_time: 0.0,
        })
    }

    pub fn simulation_time(&self) -> f64 {
        self.simulation_time
    }

    pub fn next_tick(&self) -> u64 {
        self.replay.next_tick()
    }

    pub fn tick_seconds(&self) -> f64 {
        self.replay.tick_seconds()
    }

    pub fn vessels(&self) -> &[SessionVessel] {
        &self.vessels
    }

    pub fn active_vessel(&self) -> Option<SessionVesselId> {
        self.active_vessel
    }

    pub fn select_vessel(&mut self, id: SessionVesselId) -> Result<(), SessionError> {
        if self.vessel(id).is_none() {
            return Err(SessionError::UnknownVessel(id));
        }
        self.active_vessel = Some(id);
        Ok(())
    }

    pub fn vessel(&self, id: SessionVesselId) -> Option<&SessionVessel> {
        self.vessels.iter().find(|vessel| vessel.id == id)
    }

    /// Publishes a validated body state produced by an external integrator.
    /// This updates only the authoritative session snapshot; it does not run
    /// physics or infer a craft, engine, resource, or staging result.
    pub fn update_vessel_body(
        &mut self,
        id: SessionVesselId,
        body: VesselState,
    ) -> Result<(), SessionError> {
        if self.vessel(id).is_none() {
            return Err(SessionError::UnknownVessel(id));
        }
        if !valid_body(body) {
            return Err(SessionError::InvalidVesselState);
        }
        let vessel = self
            .vessels
            .iter_mut()
            .find(|vessel| vessel.id == id)
            .expect("vessel was checked above");
        vessel.body = body;
        Ok(())
    }

    pub fn register_vessel(&mut self, body: VesselState) -> Result<SessionVesselId, SessionError> {
        if self.vessels.len() == self.vessel_capacity {
            return Err(SessionError::VesselCapacityExceeded);
        }
        if !valid_body(body) {
            return Err(SessionError::InvalidVesselState);
        }
        let id = SessionVesselId(self.next_vessel_id);
        self.next_vessel_id = self
            .next_vessel_id
            .checked_add(1)
            .ok_or(SessionError::VesselIdExhausted)?;
        self.vessels.push(SessionVessel { id, body });
        if self.active_vessel.is_none() {
            self.active_vessel = Some(id);
        }
        Ok(id)
    }

    /// Submit one typed command. Flight commands become the current command for
    /// their vessel; a stage event is queued for exactly one subsequent tick.
    pub fn submit_active(&mut self, command: FlightCommand) -> Result<(), SessionError> {
        let vessel = self
            .active_vessel
            .ok_or(SessionError::ActiveVesselUnavailable)?;
        self.submit(SessionCommand::SetFlight { vessel, command })
    }

    /// Atomically applies one input boundary. A stage event and the held flight
    /// command are committed together or neither change is retained.
    pub fn submit_flight_input(
        &mut self,
        command: FlightCommand,
        stage: Option<StageEvent>,
    ) -> Result<(), SessionError> {
        let mut candidate = self.clone();
        if let Some(stage) = stage {
            candidate.submit(SessionCommand::Stage(stage))?;
        }
        candidate.submit_active(command)?;
        *self = candidate;
        Ok(())
    }

    pub fn release_active(&mut self) -> Result<(), SessionError> {
        self.submit_active(FlightCommand::ThrottleAttitude {
            throttle: 0.0,
            attitude: [0.0; 3],
        })
    }

    pub fn neutralize_controls(&mut self) {
        self.replay.clear_pending_stage_events();
        for (_, command) in &mut self.active_commands {
            *command = FlightCommand::ThrottleAttitude {
                throttle: 0.0,
                attitude: [0.0; 3],
            };
        }
    }

    pub fn submit(&mut self, command: SessionCommand) -> Result<(), SessionError> {
        match command {
            SessionCommand::SetFlight { vessel, command } => {
                if self.vessel(vessel).is_none() {
                    return Err(SessionError::UnknownVessel(vessel));
                }
                if !valid_command(command) {
                    return Err(SessionError::Replay(ReplayError::InvalidCommand));
                }
                if let Some((_, active)) = self
                    .active_commands
                    .iter_mut()
                    .find(|(active_vessel, _)| *active_vessel == vessel)
                {
                    *active = command;
                } else {
                    let insert_at = self
                        .active_commands
                        .iter()
                        .position(|(active_vessel, _)| active_vessel.get() > vessel.get())
                        .unwrap_or(self.active_commands.len());
                    self.active_commands.insert(insert_at, (vessel, command));
                }
                Ok(())
            }
            SessionCommand::Stage(event) => {
                self.replay.queue_stage_event(event).map_err(Into::into)
            }
        }
    }

    /// Advances bounded fixed-step time. Each emitted tick carries the active
    /// command snapshot in stable vessel registration order and one optional
    /// FIFO stage event. No physics is performed in this milestone.
    pub fn advance(
        &mut self,
        elapsed_seconds: f64,
        mut tick: impl FnMut(u64, f64, &[(SessionVesselId, FlightCommand)], Option<StageEvent>),
    ) -> Result<u32, SessionError> {
        let tick_seconds = self.replay.tick_seconds();
        let mut emitted = 0;
        let count = self.replay.advance(
            elapsed_seconds,
            FlightCommand::ThrottleAttitude {
                throttle: 0.0,
                attitude: [0.0; 3],
            },
            |index, _, event| {
                self.simulation_time += tick_seconds;
                tick(index, self.simulation_time, &self.active_commands, event);
                emitted += 1;
            },
        )?;
        debug_assert_eq!(count, emitted);
        Ok(count)
    }
}

fn valid_body(body: VesselState) -> bool {
    if !body.position.iter().all(|value| value.is_finite())
        || !body.velocity.iter().all(|value| value.is_finite())
        || !body.orientation.iter().all(|value| value.is_finite())
        || !body.angular_velocity.iter().all(|value| value.is_finite())
        || !body
            .inertia
            .iter()
            .all(|value| value.is_finite() && *value > 0.0)
    {
        return false;
    }
    let norm_squared = body
        .orientation
        .iter()
        .map(|value| value * value)
        .sum::<f64>();
    let norm = norm_squared.sqrt();
    norm.is_finite() && norm > 0.0 && (norm - 1.0).abs() <= 1e-9
}

fn valid_command(command: FlightCommand) -> bool {
    match command {
        FlightCommand::ThrottleAttitude { throttle, attitude } => {
            throttle.is_finite()
                && (0.0..=1.0).contains(&throttle)
                && attitude.iter().all(|value| value.is_finite())
        }
        FlightCommand::ThrustDirection {
            throttle,
            direction,
        } => {
            throttle.is_finite()
                && (0.0..=1.0).contains(&throttle)
                && direction.iter().all(|value| value.is_finite())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight_control::{STAGE_EVENT_CAPACITY, StageEvent};

    #[test]
    fn flight_input_submission_is_atomic_when_stage_queue_is_full() {
        let mut session = Session::new(1.0 / 60.0, 2, 1).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let vessel = session.register_vessel(body).unwrap();
        let held = FlightCommand::ThrottleAttitude {
            throttle: 0.75,
            attitude: [0.1, 0.0, 0.0],
        };
        session.submit_active(held).unwrap();
        for sequence in 0..STAGE_EVENT_CAPACITY {
            session
                .submit(SessionCommand::Stage(StageEvent {
                    sequence: sequence as u64,
                    stage: sequence as u32,
                }))
                .unwrap();
        }

        let replacement = FlightCommand::ThrottleAttitude {
            throttle: 0.25,
            attitude: [0.0, 0.2, 0.0],
        };
        assert_eq!(
            session.submit_flight_input(
                replacement,
                Some(StageEvent {
                    sequence: STAGE_EVENT_CAPACITY as u64,
                    stage: 9,
                }),
            ),
            Err(SessionError::Replay(ReplayError::EventQueueFull))
        );

        let mut snapshot = Vec::new();
        let mut events = Vec::new();
        session
            .advance(1.0 / 60.0, |_tick, _time, commands, event| {
                snapshot = commands.to_vec();
                events.push(event);
            })
            .unwrap();
        assert_eq!(snapshot, [(vessel, held)]);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0],
            Some(StageEvent {
                sequence: 0,
                stage: 0
            })
        );

        let mut fresh = Session::new(1.0 / 60.0, 2, 1).unwrap();
        let fresh_vessel = fresh.register_vessel(body).unwrap();
        assert_eq!(
            fresh.submit_flight_input(
                FlightCommand::ThrottleAttitude {
                    throttle: f64::NAN,
                    attitude: [0.0; 3],
                },
                Some(StageEvent {
                    sequence: 0,
                    stage: 1,
                }),
            ),
            Err(SessionError::Replay(ReplayError::InvalidCommand))
        );
        let mut fresh_snapshot = Vec::new();
        let mut fresh_event = None;
        fresh
            .advance(1.0 / 60.0, |_tick, _time, commands, event| {
                fresh_snapshot = commands.to_vec();
                fresh_event = event;
            })
            .unwrap();
        assert!(fresh_snapshot.is_empty());
        assert_eq!(fresh_event, None);
        assert_eq!(fresh.vessel(fresh_vessel).unwrap().id, fresh_vessel);
    }

    #[test]
    fn update_vessel_body_is_validated_and_atomic() {
        let mut session = Session::new(0.01, 2, 2).unwrap();
        let original = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let other = VesselState {
            position: [2.0, 0.0, 0.0],
            ..original
        };
        let vessel = session.register_vessel(original).unwrap();
        let second = session.register_vessel(other).unwrap();
        let replacement = VesselState {
            position: [3.0, 4.0, 5.0],
            velocity: [0.5, 0.0, -0.5],
            ..original
        };
        session.update_vessel_body(vessel, replacement).unwrap();
        assert_eq!(
            session.vessel(vessel).unwrap().body.position,
            [3.0, 4.0, 5.0]
        );
        assert_eq!(
            session.vessel(second).unwrap().body.position,
            [2.0, 0.0, 0.0]
        );
        assert_eq!(session.active_vessel(), Some(vessel));

        let invalid_states = [
            VesselState {
                position: [f64::NAN, 0.0, 0.0],
                ..replacement
            },
            VesselState {
                orientation: [2.0, 0.0, 0.0, 0.0],
                ..replacement
            },
            VesselState {
                orientation: [f64::MAX, 0.0, 0.0, 0.0],
                ..replacement
            },
            VesselState {
                inertia: [0.0, 1.0, 1.0],
                ..replacement
            },
        ];
        for invalid in invalid_states {
            assert_eq!(
                session.update_vessel_body(vessel, invalid),
                Err(SessionError::InvalidVesselState)
            );
            assert_eq!(
                session.vessel(vessel).unwrap().body.position,
                [3.0, 4.0, 5.0]
            );
        }

        let unknown = SessionVesselId(99);
        assert_eq!(
            session.update_vessel_body(unknown, replacement),
            Err(SessionError::UnknownVessel(unknown))
        );
        assert_eq!(session.vessels().len(), 2);
    }

    #[test]
    fn tick_progression() {
        let mut session = Session::new(1.0 / 60.0, 4, 8).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let vessel = session.register_vessel(body).unwrap();
        assert_eq!(session.vessel(vessel).unwrap().id, vessel);
        assert_eq!(session.active_vessel(), Some(vessel));
        session.release_active().unwrap();
        session
            .submit_active(FlightCommand::ThrottleAttitude {
                throttle: 0.25,
                attitude: [0.0; 3],
            })
            .unwrap();
        assert_eq!(session.simulation_time(), 0.0);

        let mut ticks = Vec::new();
        let count = session
            .advance(1.0 / 60.0, |index, time, commands, event| {
                ticks.push((index, time, commands.len(), event.is_some()));
            })
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(ticks.len(), 1);
        let (index, time, ncmds, has_event) = ticks[0];
        assert_eq!(index, 0);
        assert_eq!(time, 1.0 / 60.0);
        assert_eq!(ncmds, 1);
        assert!(!has_event);
    }

    #[test]
    fn command_updates_keep_registration_order_and_invalid_submits_preserve_state() {
        let mut session = Session::new(0.01, 4, 2).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let a = session.register_vessel(body).unwrap();
        let b = session.register_vessel(body).unwrap();
        let command_a = FlightCommand::ThrottleAttitude {
            throttle: 0.2,
            attitude: [0.0; 3],
        };
        let command_b = FlightCommand::ThrottleAttitude {
            throttle: 0.8,
            attitude: [0.0; 3],
        };
        session
            .submit(SessionCommand::SetFlight {
                vessel: b,
                command: command_b,
            })
            .unwrap();
        session
            .submit(SessionCommand::SetFlight {
                vessel: a,
                command: command_a,
            })
            .unwrap();
        let unknown = SessionVesselId(99);
        assert_eq!(
            session.submit(SessionCommand::SetFlight {
                vessel: unknown,
                command: command_b,
            }),
            Err(SessionError::UnknownVessel(unknown))
        );

        let mut snapshot = Vec::new();
        session
            .advance(0.01, |_tick, _time, commands, _event| {
                snapshot = commands.to_vec();
            })
            .unwrap();
        assert_eq!(snapshot, [(a, command_a), (b, command_b)]);
    }

    #[test]
    fn command_event_ordering() {
        let mut session = Session::new(1.0 / 60.0, 4, 8).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let vessel = session.register_vessel(body).unwrap();

        session
            .submit(SessionCommand::SetFlight {
                vessel,
                command: FlightCommand::ThrottleAttitude {
                    throttle: 0.65,
                    attitude: [0.1, -0.2, 0.3],
                },
            })
            .unwrap();

        session
            .submit(SessionCommand::Stage(StageEvent {
                sequence: 1,
                stage: 3,
            }))
            .unwrap();

        session
            .submit(SessionCommand::SetFlight {
                vessel,
                command: FlightCommand::ThrottleAttitude {
                    throttle: 0.3,
                    attitude: [0.0; 3],
                },
            })
            .unwrap();

        session.select_vessel(vessel).unwrap();
        session.release_active().unwrap();
        session
            .submit_active(FlightCommand::ThrottleAttitude {
                throttle: 0.6,
                attitude: [0.0, 0.0, -0.1],
            })
            .unwrap();
        let mut ticks = Vec::new();
        session
            .advance(2.0 / 60.0, |index, time, commands, event| {
                ticks.push((index, time, commands.to_vec(), event));
            })
            .unwrap();

        assert_eq!(ticks.len(), 2);
        // The active vessel's latest submitted command is held for both ticks;
        // the stage event is delivered only on the first tick.
        assert_eq!(ticks[0].1, 1.0 / 60.0);
        assert_eq!(ticks[0].2.len(), 1);
        assert_eq!(ticks[0].2[0].0, vessel);
        assert_eq!(
            ticks[0].2[0].1,
            FlightCommand::ThrottleAttitude {
                throttle: 0.6,
                attitude: [0.0, 0.0, -0.1],
            }
        );
        assert!(ticks[0].3.is_some());
        let stage = ticks[0].3.unwrap();
        assert_eq!(stage.sequence, 1);
        assert_eq!(stage.stage, 3);

        // Second tick gets the second command, no more events
        assert_eq!(ticks[1].1, 2.0 / 60.0);
        assert_eq!(ticks[1].2.len(), 1);
        assert_eq!(ticks[1].2[0].0, vessel);
        assert!(ticks[1].3.is_none());
    }

    #[test]
    fn neutralize_controls_replaces_every_held_command() {
        let mut session = Session::new(0.01, 2, 2).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let a = session.register_vessel(body).unwrap();
        let b = session.register_vessel(body).unwrap();
        session
            .submit(SessionCommand::SetFlight {
                vessel: a,
                command: FlightCommand::ThrottleAttitude {
                    throttle: 0.9,
                    attitude: [1.0, -1.0, 0.5],
                },
            })
            .unwrap();
        session
            .submit(SessionCommand::SetFlight {
                vessel: b,
                command: FlightCommand::ThrustDirection {
                    throttle: 0.4,
                    direction: [0.0, 1.0, 0.0],
                },
            })
            .unwrap();

        session
            .submit(SessionCommand::Stage(StageEvent {
                sequence: 1,
                stage: 4,
            }))
            .unwrap();
        session.neutralize_controls();
        let mut snapshot = Vec::new();
        let mut events = Vec::new();
        session
            .advance(0.01, |_tick, _time, commands, event| {
                snapshot = commands.to_vec();
                events.push(event);
            })
            .unwrap();
        assert_eq!(events, [None]);
        assert_eq!(
            snapshot,
            [
                (
                    a,
                    FlightCommand::ThrottleAttitude {
                        throttle: 0.0,
                        attitude: [0.0; 3],
                    }
                ),
                (
                    b,
                    FlightCommand::ThrottleAttitude {
                        throttle: 0.0,
                        attitude: [0.0; 3],
                    }
                ),
            ]
        );
    }

    #[test]
    fn frame_partitioning_preserves_session_command_and_stage_trace() {
        type Trace = Vec<(
            u64,
            f64,
            Vec<(SessionVesselId, FlightCommand)>,
            Option<StageEvent>,
        )>;

        fn run(partitions: &[f64]) -> Trace {
            let mut session = Session::new(0.02, 8, 2).unwrap();
            let body = VesselState {
                position: [10.0, 0.0, 0.0],
                velocity: [0.0; 3],
                orientation: [1.0, 0.0, 0.0, 0.0],
                angular_velocity: [0.0; 3],
                inertia: [2.0; 3],
            };
            let vessel = session.register_vessel(body).unwrap();
            session.select_vessel(vessel).unwrap();
            session
                .submit_active(FlightCommand::ThrottleAttitude {
                    throttle: 0.7,
                    attitude: [0.1, -0.2, 0.3],
                })
                .unwrap();
            session
                .submit(SessionCommand::Stage(StageEvent {
                    sequence: 1,
                    stage: 2,
                }))
                .unwrap();

            let mut trace = Vec::new();
            for elapsed in partitions {
                session
                    .advance(*elapsed, |tick, time, commands, event| {
                        trace.push((tick, time, commands.to_vec(), event));
                    })
                    .unwrap();
            }
            trace
        }

        let whole_frames = run(&[0.04, 0.02]);
        let split_frames = run(&[0.01, 0.01, 0.015, 0.005, 0.02]);
        assert_eq!(whole_frames, split_frames);
        assert_eq!(whole_frames.len(), 3);
        assert_eq!(whole_frames[0].3.unwrap().sequence, 1);
        assert!(whole_frames[1].3.is_none());
    }

    #[test]
    fn detach_replacement_has_no_api_effect() {
        let mut session = Session::new(1.0 / 60.0, 4, 2).unwrap();
        let body = VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let vessel_a = session.register_vessel(body).unwrap();

        // Register another vessel – slot is filled, remaining capacity is 1
        let body2 = VesselState {
            position: [0.0, 1.0, 0.0],
            velocity: [0.0; 3],
            orientation: [0.0, 1.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        };
        let vessel_b = session.register_vessel(body2).unwrap();
        assert_eq!(session.active_vessel(), Some(vessel_a));
        session.select_vessel(vessel_b).unwrap();
        assert_eq!(session.active_vessel(), Some(vessel_b));
        assert_eq!(
            session.select_vessel(SessionVesselId(99)),
            Err(SessionError::UnknownVessel(SessionVesselId(99)))
        );
        assert_eq!(session.active_vessel(), Some(vessel_b));
        session.select_vessel(vessel_a).unwrap();
        session
            .submit_active(FlightCommand::ThrottleAttitude {
                throttle: 0.4,
                attitude: [0.0; 3],
            })
            .unwrap();
        session.select_vessel(vessel_b).unwrap();
        session
            .submit_active(FlightCommand::ThrottleAttitude {
                throttle: 0.8,
                attitude: [0.2, 0.0, 0.0],
            })
            .unwrap();
        session.select_vessel(vessel_a).unwrap();

        // Submit a command for vessel_a
        session
            .submit(SessionCommand::SetFlight {
                vessel: vessel_a,
                command: FlightCommand::ThrottleAttitude {
                    throttle: 0.5,
                    attitude: [0.1; 3],
                },
            })
            .unwrap();

        struct TestView {
            _selected: SessionVesselId,
        }

        let mut view = Some(TestView {
            _selected: vessel_a,
        });
        assert_eq!(view.as_ref().unwrap()._selected, vessel_a);
        view = None;
        assert!(view.is_none());
        view = Some(TestView {
            _selected: vessel_b,
        });
        assert_eq!(view.as_ref().unwrap()._selected, vessel_b);

        let before_time = session.simulation_time();
        let before_tick = session.next_tick();
        let mut callbacks = 0;
        let mut active_ids = Vec::new();
        session
            .advance(1.0 / 60.0, |_index, _time, commands, _event| {
                callbacks += 1;
                active_ids.extend(commands.iter().map(|(id, _)| *id));
            })
            .unwrap();

        assert_eq!(callbacks, 1);
        assert_eq!(active_ids, [vessel_a, vessel_b]);
        assert_eq!(
            session.simulation_time(),
            before_time + session.tick_seconds()
        );
        assert_eq!(session.next_tick(), before_tick + 1);
        assert_eq!(session.vessels().len(), 2);
        assert!(session.vessel(vessel_a).is_some());
        assert!(session.vessel(vessel_b).is_some());
    }
}
