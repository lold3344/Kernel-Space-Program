use ksp_core::orbit::elements_from_state_vectors;
use std::f64::consts::TAU;

fn rotate_z(vector: [f64; 3], angle: f64) -> [f64; 3] {
    let (sin, cos) = angle.sin_cos();
    [
        cos * vector[0] - sin * vector[1],
        sin * vector[0] + cos * vector[1],
        vector[2],
    ]
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} != {expected} (tolerance {tolerance})"
    );
}

fn angle_close(actual: f64, expected: f64, tolerance: f64) {
    let difference = (actual - expected).sin().atan2((actual - expected).cos());
    close(difference, 0.0, tolerance);
}

#[test]
fn rotating_state_about_reference_pole_preserves_orbit_shape_and_shifts_lan() {
    let position = [0.0, 1.0, 0.0];
    let velocity = [0.0, 0.0, 1.5_f64.sqrt()];
    let original = elements_from_state_vectors(position, velocity, 1.0).unwrap();

    for rotation in [-7.0, -0.25, 0.0, 0.8, TAU + 1.2] {
        let rotated = elements_from_state_vectors(
            rotate_z(position, rotation),
            rotate_z(velocity, rotation),
            1.0,
        )
        .unwrap();

        close(rotated.eccentricity, original.eccentricity, 1e-12);
        close(rotated.semi_major_axis, original.semi_major_axis, 1e-12);
        close(rotated.semi_latus_rectum, original.semi_latus_rectum, 1e-12);
        close(rotated.specific_energy, original.specific_energy, 1e-12);
        close(rotated.inclination, original.inclination, 1e-12);
        angle_close(
            rotated.longitude_of_ascending_node,
            original.longitude_of_ascending_node + rotation,
            1e-12,
        );
        angle_close(
            rotated.argument_of_periapsis,
            original.argument_of_periapsis,
            1e-12,
        );
        angle_close(rotated.true_anomaly, original.true_anomaly, 1e-12);
    }
}

#[test]
fn reported_elements_satisfy_two_body_energy_and_semilatus_rectum_identities() {
    let cases = [
        ([2.0, -1.0, 0.5], [0.2, 0.8, -0.1], 3.0),
        ([-0.5, 1.5, 2.0], [1.1, -0.3, 0.7], 2.5),
        ([1.0, 0.0, 0.0], [0.0, 2.0, 0.0], 1.0),
    ];

    for (position, velocity, mu) in cases {
        let elements = elements_from_state_vectors(position, velocity, mu).unwrap();
        let radius = position
            .iter()
            .map(|component| component * component)
            .sum::<f64>()
            .sqrt();
        let angular_momentum = [
            position[1] * velocity[2] - position[2] * velocity[1],
            position[2] * velocity[0] - position[0] * velocity[2],
            position[0] * velocity[1] - position[1] * velocity[0],
        ];
        let h_squared = angular_momentum
            .iter()
            .map(|component| component * component)
            .sum::<f64>();
        let speed_squared = velocity
            .iter()
            .map(|component| component * component)
            .sum::<f64>();
        let expected_energy = speed_squared / 2.0 - mu / radius;

        close(elements.specific_energy, expected_energy, 1e-12);
        close(elements.semi_latus_rectum, h_squared / mu, 1e-12);
        close(
            elements.eccentricity * elements.eccentricity,
            1.0 + 2.0 * expected_energy * h_squared / (mu * mu),
            1e-12,
        );
    }
}
