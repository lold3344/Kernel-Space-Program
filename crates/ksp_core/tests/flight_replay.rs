use ksp_core::flight::{FlightIntegrator, VesselState};
use ksp_core::flight_control::{
    FlightCommand, FlightReplay, ReplayError, STAGE_EVENT_CAPACITY, StageEvent,
};
use ksp_core::session::{Session, SessionCommand, SessionError};

fn replay_at_fps(fps: u32) -> Vec<(u64, FlightCommand, Option<StageEvent>)> {
    let mut replay = FlightReplay::new(1.0 / 120.0, 8).unwrap();
    replay
        .queue_stage_event(StageEvent {
            sequence: 1,
            stage: 3,
        })
        .unwrap();
    let command = FlightCommand::ThrottleAttitude {
        throttle: 0.65,
        attitude: [0.1, -0.2, 0.3],
    };
    let mut ticks = Vec::new();
    for _ in 0..(2 * fps) {
        replay
            .advance(1.0 / f64::from(fps), command, |index, input, event| {
                ticks.push((index, input, event));
            })
            .unwrap();
    }
    ticks
}

#[test]
fn frame_partitions_produce_identical_tick_inputs_and_stage_order() {
    let at_30 = replay_at_fps(30);
    assert_eq!(at_30, replay_at_fps(60));
    assert_eq!(at_30, replay_at_fps(144));
    assert_eq!(at_30.len(), 240);
    assert_eq!(at_30[0].0, 0);
    assert_eq!(at_30[239].0, 239);
    assert_eq!(at_30.iter().filter(|tick| tick.2.is_some()).count(), 1);
    assert_eq!(
        at_30[0].2,
        Some(StageEvent {
            sequence: 1,
            stage: 3
        })
    );
}

#[test]
fn stage_events_are_fifo_once_across_advances_and_ring_wraparound() {
    let mut replay = FlightReplay::new(1.0, 2).unwrap();
    let command = FlightCommand::ThrustDirection {
        throttle: 0.5,
        direction: [1.0, 0.0, 0.0],
    };
    let mut received = Vec::new();

    for sequence in 0..6 {
        replay
            .queue_stage_event(StageEvent {
                sequence,
                stage: sequence as u32,
            })
            .unwrap();
        replay
            .advance(1.0, command, |index, _, event| {
                received.push((index, event));
            })
            .unwrap();
    }

    replay
        .queue_stage_event(StageEvent {
            sequence: 6,
            stage: 6,
        })
        .unwrap();
    replay
        .queue_stage_event(StageEvent {
            sequence: 7,
            stage: 7,
        })
        .unwrap();
    replay
        .advance(2.0, command, |index, _, event| {
            received.push((index, event));
        })
        .unwrap();

    assert_eq!(
        received,
        (0..8)
            .map(|sequence| (
                sequence,
                Some(StageEvent {
                    sequence,
                    stage: sequence as u32,
                })
            ))
            .collect::<Vec<_>>()
    );
    let mut extra = Vec::new();
    replay
        .advance(1.0, command, |index, _, event| extra.push((index, event)))
        .unwrap();
    assert_eq!(extra, vec![(8, None)]);
}

#[test]
fn invalid_sequence_and_full_queue_rejections_preserve_pending_events() {
    let mut replay = FlightReplay::new(1.0, 2).unwrap();
    for sequence in 10..(10 + STAGE_EVENT_CAPACITY as u64) {
        replay
            .queue_stage_event(StageEvent {
                sequence,
                stage: sequence as u32,
            })
            .unwrap();
    }
    assert_eq!(
        replay.queue_stage_event(StageEvent {
            sequence: 18,
            stage: 18,
        }),
        Err(ReplayError::EventQueueFull)
    );
    assert_eq!(
        replay.queue_stage_event(StageEvent {
            sequence: 17,
            stage: 17,
        }),
        Err(ReplayError::InvalidEventSequence)
    );
    assert_eq!(replay.next_tick(), 0);

    let command = FlightCommand::ThrottleAttitude {
        throttle: 0.25,
        attitude: [0.0; 3],
    };
    let mut received = Vec::new();
    replay
        .advance(2.0, command, |index, _, event| {
            received.push((index, event))
        })
        .unwrap();
    assert_eq!(received.len(), 2);
    assert_eq!(
        received[0].1,
        Some(StageEvent {
            sequence: 10,
            stage: 10
        })
    );
    assert_eq!(
        received[1].1,
        Some(StageEvent {
            sequence: 11,
            stage: 11
        })
    );
}

#[test]
fn capped_catch_up_discards_whole_backlog_and_keeps_fractional_remainder() {
    let mut replay = FlightReplay::new(1.0, 2).unwrap();
    let command = FlightCommand::ThrottleAttitude {
        throttle: 0.0,
        attitude: [0.0; 3],
    };
    let mut first = Vec::new();
    assert_eq!(
        replay.advance(5.5, command, |index, _, _| first.push(index)),
        Ok(2)
    );
    assert_eq!(first, vec![0, 1]);

    let mut second = Vec::new();
    assert_eq!(
        replay.advance(0.49, command, |index, _, _| second.push(index)),
        Ok(0)
    );
    assert!(second.is_empty());

    let mut third = Vec::new();
    assert_eq!(
        replay.advance(0.01, command, |index, _, _| third.push(index)),
        Ok(1)
    );
    assert_eq!(third, vec![2]);
}

#[test]
fn capped_catch_up_preserves_undelivered_stage_events_in_fifo_order() {
    let mut replay = FlightReplay::new(1.0, 2).unwrap();
    let command = FlightCommand::ThrottleAttitude {
        throttle: 0.0,
        attitude: [0.0; 3],
    };
    for sequence in 0..STAGE_EVENT_CAPACITY as u64 {
        replay
            .queue_stage_event(StageEvent {
                sequence,
                stage: sequence as u32,
            })
            .unwrap();
    }

    let mut delivered = Vec::new();
    assert_eq!(
        replay.advance(8.0, command, |tick, _, event| {
            delivered.push((tick, event));
        }),
        Ok(2)
    );
    assert_eq!(
        delivered,
        vec![
            (
                0,
                Some(StageEvent {
                    sequence: 0,
                    stage: 0,
                }),
            ),
            (
                1,
                Some(StageEvent {
                    sequence: 1,
                    stage: 1,
                }),
            ),
        ]
    );

    let mut later = Vec::new();
    assert_eq!(
        replay.advance(2.0, command, |tick, _, event| later.push((tick, event))),
        Ok(2)
    );
    assert_eq!(
        later,
        vec![
            (
                2,
                Some(StageEvent {
                    sequence: 2,
                    stage: 2,
                }),
            ),
            (
                3,
                Some(StageEvent {
                    sequence: 3,
                    stage: 3,
                }),
            ),
        ]
    );
}

#[test]
fn boundary_policy_and_overflow_rejection_are_deterministic_and_transactional() {
    let mut replay = FlightReplay::new(1.0, 4).unwrap();
    let command = FlightCommand::ThrottleAttitude {
        throttle: 0.0,
        attitude: [0.0; 3],
    };
    let mut just_below = Vec::new();
    replay
        .advance(1.0 - 2e-12, command, |index, _, _| just_below.push(index))
        .unwrap();
    assert!(just_below.is_empty());
    let mut within_tolerance = Vec::new();
    replay
        .advance(1e-12, command, |index, _, _| within_tolerance.push(index))
        .unwrap();
    assert_eq!(within_tolerance, vec![0]);

    let tick_seconds = f64::MAX * 0.75;
    let mut overflow = FlightReplay::new(tick_seconds, 1).unwrap();
    let fractional_elapsed = tick_seconds * 0.5;
    assert_eq!(
        overflow.advance(fractional_elapsed, command, |_, _, _| {}),
        Ok(0)
    );
    let before_tick = overflow.next_tick();
    assert_eq!(
        overflow.advance(f64::MAX, command, |_, _, _| {}),
        Err(ReplayError::InvalidElapsed)
    );
    assert_eq!(overflow.next_tick(), before_tick);
    let mut after_rejection = Vec::new();
    overflow
        .advance(fractional_elapsed, command, |index, _, _| {
            after_rejection.push(index)
        })
        .unwrap();
    assert_eq!(after_rejection, vec![0]);
}

#[test]
fn invalid_configuration_and_commands_are_reported() {
    assert_eq!(
        FlightReplay::new(0.0, 1).unwrap_err(),
        ReplayError::InvalidConfiguration
    );
    let mut replay = FlightReplay::new(0.01, 4).unwrap();
    let bad_command = FlightCommand::ThrottleAttitude {
        throttle: f64::NAN,
        attitude: [0.0; 3],
    };
    assert_eq!(
        replay.advance(0.01, bad_command, |_, _, _| {}),
        Err(ReplayError::InvalidCommand)
    );
    assert_eq!(
        replay.advance(
            f64::INFINITY,
            FlightCommand::ThrustDirection {
                throttle: 0.0,
                direction: [0.0, 0.0, 1.0],
            },
            |_, _, _| {}
        ),
        Err(ReplayError::InvalidElapsed)
    );
    assert_eq!(replay.next_tick(), 0);
}

#[test]
fn session_physics_replay_commits_command_and_stage_driven_body_state() {
    fn run(partitions: &[f64]) -> (VesselState, Vec<(u64, Option<StageEvent>)>) {
        let dt = 1.0;
        let integrator = FlightIntegrator::new(dt, 0.0).unwrap();
        let mut session = Session::new(dt, 4, 1).unwrap();
        let vessel = session
            .register_vessel(VesselState {
                position: [1.0, 0.0, 0.0],
                velocity: [0.0; 3],
                orientation: [1.0, 0.0, 0.0, 0.0],
                angular_velocity: [0.0; 3],
                inertia: [1.0; 3],
            })
            .unwrap();
        session
            .submit_active(FlightCommand::ThrustDirection {
                throttle: 0.5,
                direction: [1.0, 0.0, 0.0],
            })
            .unwrap();
        session
            .submit(SessionCommand::Stage(StageEvent {
                sequence: 1,
                stage: 3,
            }))
            .unwrap();

        let mut events = Vec::new();
        for elapsed in partitions {
            session
                .advance_physics(
                    *elapsed,
                    &integrator,
                    |tick, _, commands, event, vessels, inputs| {
                        events.push((tick, event));
                        assert_eq!(vessels.len(), inputs.len());
                        for (index, vessel_state) in vessels.iter().enumerate() {
                            let throttle = commands
                                .iter()
                                .find(|(id, _)| *id == vessel_state.id)
                                .map(|(_, command)| match command {
                                    FlightCommand::ThrustDirection {
                                        throttle,
                                        direction,
                                    } => {
                                        inputs[index].force =
                                            direction.map(|axis| axis * *throttle * 2.0);
                                        *throttle
                                    }
                                    FlightCommand::ThrottleAttitude { .. } => 0.0,
                                })
                                .unwrap_or(0.0);
                            if event.is_some() {
                                inputs[index].force[2] = 2.0;
                            }
                            inputs[index].mass = 2.0;
                            assert_eq!(throttle, 0.5);
                        }
                    },
                )
                .unwrap();
        }
        assert_eq!(session.next_tick(), 2);
        assert_eq!(session.simulation_time(), 2.0);
        (session.vessel(vessel).unwrap().body, events)
    }

    let whole = run(&[2.0]);
    let partitioned = run(&[0.25, 0.75, 0.5, 0.5]);
    assert_eq!(whole.0.position, partitioned.0.position);
    assert_eq!(whole.0.velocity, partitioned.0.velocity);
    assert_eq!(whole.0.orientation, partitioned.0.orientation);
    assert_eq!(whole.0.angular_velocity, partitioned.0.angular_velocity);
    assert_eq!(whole.0.inertia, partitioned.0.inertia);
    assert_eq!(whole.1, partitioned.1);
    assert_eq!(
        whole.1,
        vec![
            (
                0,
                Some(StageEvent {
                    sequence: 1,
                    stage: 3
                })
            ),
            (1, None)
        ]
    );
    assert_eq!(whole.0.position, [2.0, 0.0, 1.5]);
    assert_eq!(whole.0.velocity, [1.0, 0.0, 1.0]);
}

#[test]
fn session_physics_failure_preserves_time_replay_and_registered_state() {
    let dt = 0.5;
    let integrator = FlightIntegrator::new(dt, 0.0).unwrap();
    let mut session = Session::new(dt, 2, 1).unwrap();
    let vessel = session
        .register_vessel(VesselState {
            position: [1.0, 0.0, 0.0],
            velocity: [0.0; 3],
            orientation: [1.0, 0.0, 0.0, 0.0],
            angular_velocity: [0.0; 3],
            inertia: [1.0; 3],
        })
        .unwrap();
    session
        .submit(SessionCommand::Stage(StageEvent {
            sequence: 4,
            stage: 2,
        }))
        .unwrap();
    let original = session.vessel(vessel).unwrap().body;
    assert_eq!(
        session.advance_physics(0.5, &integrator, |_, _, _, _, _, inputs| {
            inputs[0].mass = 0.0;
        }),
        Err(SessionError::Physics(
            ksp_core::flight::FlightError::InvalidTickInput { index: 0 }
        ))
    );
    assert_eq!(session.next_tick(), 0);
    assert_eq!(session.simulation_time(), 0.0);
    let after = session.vessel(vessel).unwrap().body;
    assert_eq!(after.position, original.position);
    assert_eq!(after.velocity, original.velocity);

    let mut retried_event = None;
    session
        .advance_physics(0.5, &integrator, |_, _, _, event, _, _| {
            retried_event = event;
        })
        .unwrap();
    assert_eq!(
        retried_event,
        Some(StageEvent {
            sequence: 4,
            stage: 2,
        })
    );
    assert_eq!(session.next_tick(), 1);
}
