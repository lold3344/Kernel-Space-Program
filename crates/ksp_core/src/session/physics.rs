use super::{Session, SessionError, SessionVessel};
use crate::flight::{FlightIntegrator, TickInput, Vessels};
use crate::flight_control::{FlightCommand, StageEvent};

impl Session {
    /// Advances registered vessel snapshots with the fixed-step rigid-body
    /// integrator. The callback fills one input per vessel in registration
    /// order from the held command snapshot and optional one-shot stage event.
    ///
    /// The callback runs once per due tick, including catch-up ticks. Session
    /// time, replay state, and all vessel snapshots are committed together only
    /// after every requested physics tick succeeds. The callback's own external
    /// side effects are outside this transaction.
    pub fn advance_physics(
        &mut self,
        elapsed_seconds: f64,
        integrator: &FlightIntegrator,
        mut build_inputs: impl FnMut(
            u64,
            f64,
            &[(super::SessionVesselId, FlightCommand)],
            Option<StageEvent>,
            &[SessionVessel],
            &mut [TickInput],
        ),
    ) -> Result<u32, SessionError> {
        if integrator.timestep().to_bits() != self.tick_seconds().to_bits() {
            return Err(SessionError::PhysicsTimestepMismatch);
        }

        let mut candidate = self.clone();
        let mut bodies = Vessels::with_capacity(candidate.vessels.len());
        for vessel in &candidate.vessels {
            bodies
                .add(vessel.body)
                .map_err(|_| SessionError::InvalidVesselState)?;
        }
        let mut inputs = vec![
            TickInput {
                force: [0.0; 3],
                torque: [0.0; 3],
                mass: 1.0,
            };
            candidate.vessels.len()
        ];
        let tick_seconds = candidate.tick_seconds();
        let mut physics_error = None;
        let mut time_overflow = false;

        let Session {
            replay,
            vessels,
            active_commands,
            simulation_time,
            ..
        } = &mut candidate;
        let count = replay.advance(
            elapsed_seconds,
            FlightCommand::ThrottleAttitude {
                throttle: 0.0,
                attitude: [0.0; 3],
            },
            |tick, _, event| {
                if physics_error.is_some() || time_overflow {
                    return;
                }
                let next_time = *simulation_time + tick_seconds;
                if !next_time.is_finite() {
                    time_overflow = true;
                    return;
                }

                inputs.fill(TickInput {
                    force: [0.0; 3],
                    torque: [0.0; 3],
                    mass: 1.0,
                });
                build_inputs(
                    tick,
                    next_time,
                    active_commands,
                    event,
                    vessels,
                    &mut inputs,
                );
                if let Err(error) = integrator.tick(&mut bodies, &inputs) {
                    physics_error = Some(error);
                    return;
                }
                for (index, vessel) in vessels.iter_mut().enumerate() {
                    let body = bodies.state(index);
                    if !super::valid_body(body) {
                        physics_error =
                            Some(crate::flight::FlightError::InvalidVesselState { index });
                        return;
                    }
                    vessel.body = body;
                }
                *simulation_time = next_time;
            },
        )?;

        if time_overflow {
            return Err(SessionError::SimulationTimeOverflow);
        }
        if let Some(error) = physics_error {
            return Err(SessionError::Physics(error));
        }
        *self = candidate;
        Ok(count)
    }
}
