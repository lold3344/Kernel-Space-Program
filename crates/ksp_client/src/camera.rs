use ksp_assets::scene_graph::Camera;

pub fn model_view_projection(
    camera: &Camera,
    world: [[f64; 4]; 4],
    aspect: f32,
) -> Option<[[f32; 4]; 4]> {
    let projection = if camera.orthographic {
        ksp_render::reversed_z_orthographic(
            camera.orthographic_size as f32,
            aspect,
            camera.near as f32,
            camera.far as f32,
        )?
    } else {
        ksp_render::reversed_z_perspective(
            (camera.field_of_view_degrees as f32).to_radians(),
            aspect,
            camera.near as f32,
            camera.far as f32,
        )?
    };
    let m = camera.world_matrix;
    let a = m[0][0];
    let b = m[0][1];
    let c = m[0][2];
    let d = m[1][0];
    let e = m[1][1];
    let f = m[1][2];
    let g = m[2][0];
    let h = m[2][1];
    let i = m[2][2];
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < f64::EPSILON {
        return None;
    }
    let inverse = [
        [
            (e * i - f * h) / det,
            (c * h - b * i) / det,
            (b * f - c * e) / det,
        ],
        [
            (f * g - d * i) / det,
            (a * i - c * g) / det,
            (c * d - a * f) / det,
        ],
        [
            (d * h - e * g) / det,
            (b * g - a * h) / det,
            (a * e - b * d) / det,
        ],
    ];
    let mut view_model = [[0.0_f64; 4]; 4];
    for row in 0..3 {
        for col in 0..4 {
            for k in 0..3 {
                let value = if col == 3 {
                    world[k][3] - m[k][3]
                } else {
                    world[k][col]
                };
                view_model[row][col] += inverse[row][k] * value;
            }
        }
    }
    // Unity cameras look along +Z; the projection expects view-space -Z.
    for value in &mut view_model[2] {
        *value = -*value;
    }
    view_model[3][3] = 1.0;
    let mut result = [[0.0_f32; 4]; 4];
    for (col, output) in result.iter_mut().enumerate() {
        for (row, value) in output.iter_mut().enumerate() {
            let sum: f64 = (0..4)
                .map(|k| f64::from(projection[k][row]) * view_model[k][col])
                .sum();
            *value = sum as f32;
        }
    }
    result
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: [[f64; 4]; 4] = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];

    fn camera(world_matrix: [[f64; 4]; 4], orthographic: bool) -> Camera {
        Camera {
            component_id: 1,
            transform_id: 2,
            enabled: true,
            active_in_hierarchy: true,
            orthographic,
            orthographic_size: 2.,
            field_of_view_degrees: 90.,
            near: 0.5,
            far: 100.,
            depth: 0.,
            culling_mask: u32::MAX,
            clear_flags: 1,
            background_color: [0., 0., 0., 1.],
            world_matrix,
        }
    }

    fn clip(m: [[f32; 4]; 4], point: [f32; 3]) -> [f32; 4] {
        let v = [point[0], point[1], point[2], 1.];
        std::array::from_fn(|row| (0..4).map(|col| m[col][row] * v[col]).sum())
    }

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
    }

    #[test]
    fn unity_right_up_and_forward_keep_their_screen_and_depth_directions() {
        for orthographic in [false, true] {
            let camera = camera(IDENTITY, orthographic);
            let m = model_view_projection(&camera, IDENTITY, 2.).unwrap();
            let right_up = clip(m, [0.5, 1., 2.]);
            assert!(right_up[3] > 0.);
            assert!(right_up[0] / right_up[3] > 0.);
            assert!(right_up[1] / right_up[3] > 0.);
            let below = clip(m, [0.5, -1., 2.]);
            assert!(below[1] / below[3] < 0.);
            close(right_up[0] / right_up[1], 0.25);
            let near = clip(m, [0., 0., camera.near as f32]);
            let far = clip(m, [0., 0., camera.far as f32]);
            close(near[2] / near[3], 1.);
            close(far[2] / far[3], 0.);
        }
    }

    #[test]
    fn tilted_unity_look_basis_projects_target_to_center_without_flipping_up() {
        // Columns are right, up = forward x right, forward, and position.
        let world = [
            [1., 0., 0., 7.],
            [0., 0.8, 0.6, -2.],
            [0., -0.6, 0.8, 11.],
            [0., 0., 0., 1.],
        ];
        for orthographic in [false, true] {
            let m = model_view_projection(&camera(world, orthographic), IDENTITY, 1.).unwrap();
            let center = clip(m, [7., 1., 15.]);
            close(center[0] / center[3], 0.);
            close(center[1] / center[3], 0.);
            assert!(center[3] > 0.);
            assert!(center[2] / center[3] > 0. && center[2] / center[3] < 1.);
            // Target + one camera-up vector.
            let above = clip(m, [7., 1.8, 14.4]);
            assert!(above[1] / above[3] > 0.);
            let right = clip(m, [8., 1., 15.]);
            assert!(right[0] / right[3] > 0.);
            close(right[1] / right[3], 0.);
        }
    }

    #[test]
    fn camera_inverse_cancels_parent_rotation_scale_and_shear_before_projection() {
        let camera_world = [
            [0., -3., 0.25, 20.],
            [2., 0., 0.5, -7.],
            [0., 0., 4., 11.],
            [0., 0., 0., 1.],
        ];
        let local =
            ksp_assets::scene_graph::matrix([0.25, -0.5, 8.], [0.5, 0.5, 0.5, 0.5], [2., 3., 4.]);
        let world = ksp_assets::scene_graph::multiply(camera_world, local);
        for orthographic in [false, true] {
            let expected =
                model_view_projection(&camera(IDENTITY, orthographic), local, 1.5).unwrap();
            let actual =
                model_view_projection(&camera(camera_world, orthographic), world, 1.5).unwrap();
            for (actual, expected) in actual.iter().flatten().zip(expected.iter().flatten()) {
                close(*actual, *expected);
            }
        }
    }

    #[test]
    fn preserves_camera_relative_precision_and_forward_depth() {
        let identity = [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ];
        let mut world = identity;
        world[0][3] = 1e12 + 0.25;
        world[2][3] = 1.0;
        let mut camera_world = identity;
        camera_world[0][3] = 1e12;
        let camera = Camera {
            component_id: 1,
            transform_id: 2,
            enabled: true,
            active_in_hierarchy: true,
            orthographic: false,
            orthographic_size: 1.,
            field_of_view_degrees: 90.,
            near: 0.1,
            far: 100.,
            depth: 0.,
            culling_mask: u32::MAX,
            clear_flags: 1,
            background_color: [0.0, 0.0, 0.0, 1.0],
            world_matrix: camera_world,
        };
        let m = model_view_projection(&camera, world, 1.).unwrap();
        assert!((m[3][0] - 0.25).abs() < 1e-6);
        assert!((m[3][3] - 1.0).abs() < 1e-6);
        assert!(m[3][2] > 0.0 && m[3][2] < m[3][3]);
    }
}
