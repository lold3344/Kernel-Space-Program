use ksp_render::{reversed_z_orthographic, reversed_z_perspective};

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1.0e-5, "{actual} != {expected}");
}

// Vulkan's negative-height viewport is the Y conversion used by WindowDevice:
// viewport.y = framebuffer height and viewport.height = -framebuffer height.
fn negative_viewport_y(ndc_y: f32, framebuffer_height: f32) -> f32 {
    framebuffer_height - (ndc_y + 1.0) * framebuffer_height * 0.5
}

fn project_y(matrix: [[f32; 4]; 4], point: [f32; 4]) -> f32 {
    // Matrices are stored column-major: matrix[column][row].
    let clip_y = (0..4)
        .map(|column| matrix[column][1] * point[column])
        .sum::<f32>();
    let clip_w = (0..4)
        .map(|column| matrix[column][3] * point[column])
        .sum::<f32>();
    clip_y / clip_w
}
#[test]
fn negative_viewport_maps_positive_ndc_y_to_top() {
    close(negative_viewport_y(1.0, 1080.0), 0.0);
    close(negative_viewport_y(-1.0, 1080.0), 1080.0);
    close(negative_viewport_y(0.0, 1080.0), 540.0);
}

#[test]
fn perspective_projection_keeps_unflipped_positive_y() {
    let projection = reversed_z_perspective(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 100.0)
        .expect("valid perspective parameters");
    // A point above the view-space origin must have positive NDC Y. The
    // negative viewport then places it above the framebuffer midpoint.
    let ndc_y = project_y(projection, [0.0, 1.0, -1.0, 1.0]);
    assert!(ndc_y > 0.0, "projection unexpectedly flips Y: {ndc_y}");
    assert!(negative_viewport_y(ndc_y, 100.0) < 50.0);
}

#[test]
fn orthographic_projection_uses_same_y_convention() {
    let projection =
        reversed_z_orthographic(2.0, 1.5, 0.1, 100.0).expect("valid orthographic parameters");
    let top = project_y(projection, [0.0, 1.0, -1.0, 1.0]);
    let bottom = project_y(projection, [0.0, -1.0, -1.0, 1.0]);
    assert!(top > 0.0 && bottom < 0.0);
    assert!(negative_viewport_y(top, 200.0) < negative_viewport_y(bottom, 200.0));
}

#[test]
fn both_projections_keep_reversed_z_depth_range() {
    let perspective = reversed_z_perspective(1.0, 1.0, 0.1, 100.0).unwrap();
    let orthographic = reversed_z_orthographic(1.0, 1.0, 0.1, 100.0).unwrap();
    let perspective_depth =
        |z: f32| (perspective[2][2] * z + perspective[3][2]) / (perspective[2][3] * z);
    let orthographic_depth = |z: f32| orthographic[2][2] * z + orthographic[3][2];
    close(perspective_depth(-0.1), 1.0);
    close(perspective_depth(-100.0), 0.0);
    close(orthographic_depth(-0.1), 1.0);
    close(orthographic_depth(-100.0), 0.0);
}
