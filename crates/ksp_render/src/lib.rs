//! Vulkan capability discovery and renderer-independent sampling mathematics.

pub mod overlay;
pub mod scene;
pub mod timings;
pub mod window;

pub fn compile_wgsl(
    source: &str,
    stage: naga::ShaderStage,
    entry: &str,
) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| e.emit_to_string(source))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::PUSH_CONSTANT,
    )
    .validate(&module)
    .map_err(|e| e.to_string())?;
    if !module
        .entry_points
        .iter()
        .any(|e| e.stage == stage && e.name == entry)
    {
        return Err(format!("missing {stage:?} entry point {entry}"));
    }
    naga::back::spv::write_vec(
        &module,
        &info,
        &naga::back::spv::Options::default(),
        Some(&naga::back::spv::PipelineOptions {
            shader_stage: stage,
            entry_point: entry.to_owned(),
        }),
    )
    .map_err(|e| e.to_string())
}

use ash::{Entry, Instance, vk};
use std::{
    collections::BTreeSet,
    ffi::{CStr, CString},
    fmt,
};

/// Device extensions needed for a Vulkan 1.2 ray tracing pipeline.
/// Vulkan 1.2 provides the promoted dependencies (including buffer device address).
pub const RAY_TRACING_PIPELINE_EXTENSIONS: [&CStr; 3] = [
    ash::khr::acceleration_structure::NAME,
    ash::khr::ray_tracing_pipeline::NAME,
    ash::khr::deferred_host_operations::NAME,
];

#[derive(Debug)]
pub enum Error {
    Loader(ash::LoadingError),
    Vulkan(vk::Result),
    InvalidApplicationName(std::ffi::NulError),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loader(e) => write!(f, "Vulkan loader: {e}"),
            Self::Vulkan(e) => write!(f, "Vulkan: {e}"),
            Self::InvalidApplicationName(e) => write!(f, "application name: {e}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<vk::Result> for Error {
    fn from(value: vk::Result) -> Self {
        Self::Vulkan(value)
    }
}

/// Owns the Vulkan loader and instance. Dropping it destroys the instance.
pub struct Vulkan {
    instance: Instance,
    // The dynamic library must remain loaded until after the instance is destroyed.
    _entry: Entry,
}

#[derive(Debug, Clone)]
pub struct QueueFamily {
    pub index: u32,
    pub queue_count: u32,
    pub flags: vk::QueueFlags,
    pub timestamp_valid_bits: u32,
    pub min_image_transfer_granularity: vk::Extent3D,
}

#[derive(Debug, Clone)]
pub struct DeviceCapabilities {
    pub name: String,
    pub api_version: u32,
    pub device_type: vk::PhysicalDeviceType,
    pub vendor_id: u32,
    pub device_id: u32,
    pub queue_families: Vec<QueueFamily>,
    pub extensions: BTreeSet<String>,
    pub buffer_device_address: bool,
    pub acceleration_structure: bool,
    pub ray_tracing_pipeline: bool,
}

impl DeviceCapabilities {
    pub fn missing_ray_tracing_extensions(&self) -> Vec<&'static CStr> {
        RAY_TRACING_PIPELINE_EXTENSIONS
            .iter()
            .copied()
            .filter(|name| {
                !self
                    .extensions
                    .contains(name.to_str().expect("Vulkan extension names are ASCII"))
            })
            .collect()
    }

    /// Checks the Vulkan 1.2 pipeline prerequisites queried by this crate.
    /// A usable renderer also needs appropriate queues, limits, and enabled features.
    pub fn supports_ray_tracing_pipeline(&self) -> bool {
        self.api_version >= vk::API_VERSION_1_2
            && self.missing_ray_tracing_extensions().is_empty()
            && self.buffer_device_address
            && self.acceleration_structure
            && self.ray_tracing_pipeline
    }
}

impl Vulkan {
    /// Creates a Vulkan 1.2 instance without layers, extensions, or a presentation surface.
    pub fn new(application_name: &str) -> Result<Self, Error> {
        let name = CString::new(application_name).map_err(Error::InvalidApplicationName)?;
        let entry = unsafe { Entry::load() }.map_err(Error::Loader)?;
        let info = vk::ApplicationInfo::default()
            .application_name(&name)
            .application_version(0)
            .engine_name(c"ksp_render")
            .engine_version(0)
            .api_version(vk::API_VERSION_1_2);
        let create_info = vk::InstanceCreateInfo::default().application_info(&info);
        let instance = unsafe { entry.create_instance(&create_info, None) }?;
        Ok(Self {
            instance,
            _entry: entry,
        })
    }

    /// Enumerates devices and their queue families, advertised device extensions and RT features.
    /// Queue flags do not indicate presentation support; that requires a surface query.
    pub fn enumerate_devices(&self) -> Result<Vec<DeviceCapabilities>, Error> {
        let devices = unsafe { self.instance.enumerate_physical_devices() }?;
        devices
            .into_iter()
            .map(|device| {
                let properties = unsafe { self.instance.get_physical_device_properties(device) };
                let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                let queue_families = unsafe {
                    self.instance
                        .get_physical_device_queue_family_properties(device)
                }
                .into_iter()
                .enumerate()
                .map(|(index, q)| QueueFamily {
                    index: index as u32,
                    queue_count: q.queue_count,
                    flags: q.queue_flags,
                    timestamp_valid_bits: q.timestamp_valid_bits,
                    min_image_transfer_granularity: q.min_image_transfer_granularity,
                })
                .collect();
                let extensions: BTreeSet<String> =
                    unsafe { self.instance.enumerate_device_extension_properties(device) }?
                        .iter()
                        .map(|p| {
                            unsafe { CStr::from_ptr(p.extension_name.as_ptr()) }
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect();
                let has_accel =
                    extensions.contains(ash::khr::acceleration_structure::NAME.to_str().unwrap());
                let has_pipeline =
                    extensions.contains(ash::khr::ray_tracing_pipeline::NAME.to_str().unwrap());
                let mut address = vk::PhysicalDeviceBufferDeviceAddressFeatures::default();
                let mut accel = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
                let mut pipeline = vk::PhysicalDeviceRayTracingPipelineFeaturesKHR::default();
                // Only include extension feature structures when the device advertises them.
                let mut features = vk::PhysicalDeviceFeatures2::default();
                if properties.api_version >= vk::API_VERSION_1_2 {
                    features = features.push_next(&mut address);
                }
                if has_accel {
                    features = features.push_next(&mut accel);
                }
                if has_pipeline {
                    features = features.push_next(&mut pipeline);
                }
                unsafe {
                    self.instance
                        .get_physical_device_features2(device, &mut features)
                };
                Ok(DeviceCapabilities {
                    name,
                    api_version: properties.api_version,
                    device_type: properties.device_type,
                    vendor_id: properties.vendor_id,
                    device_id: properties.device_id,
                    queue_families,
                    extensions,
                    buffer_device_address: address.buffer_device_address == vk::TRUE,
                    acceleration_structure: accel.acceleration_structure == vk::TRUE,
                    ray_tracing_pipeline: pipeline.ray_tracing_pipeline == vk::TRUE,
                })
            })
            .collect()
    }
}
impl Drop for Vulkan {
    fn drop(&mut self) {
        unsafe { self.instance.destroy_instance(None) }
    }
}

/// Right-handed perspective matrix, column-major, Vulkan depth range [0, 1].
/// View space looks down -Z; near maps to 1 and far maps to 0.
/// Returns None for non-finite or invalid parameters.
pub fn reversed_z_perspective(
    fov_y_radians: f32,
    aspect: f32,
    near: f32,
    far: f32,
) -> Option<[[f32; 4]; 4]> {
    if ![fov_y_radians, aspect, near, far]
        .iter()
        .all(|v| v.is_finite())
        || fov_y_radians <= 0.0
        || fov_y_radians >= std::f32::consts::PI
        || aspect <= 0.0
        || near <= 0.0
        || far <= near
    {
        return None;
    }
    let y = 1.0 / (fov_y_radians * 0.5).tan();
    let a = near / (far - near);
    let b = near * (far / (far - near));
    // WindowDevice's negative-height viewport maps positive NDC Y toward the
    // top of the framebuffer, so projection Y remains positive.
    let matrix = [
        [y / aspect, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, a, -1.0],
        [0.0, 0.0, b, 0.0],
    ];
    if matrix.iter().flatten().all(|x| x.is_finite()) {
        Some(matrix)
    } else {
        None
    }
}

/// Right-handed orthographic projection with near depth 1 and far depth 0.
pub fn reversed_z_orthographic(
    half_height: f32,
    aspect: f32,
    near: f32,
    far: f32,
) -> Option<[[f32; 4]; 4]> {
    if ![half_height, aspect, near, far]
        .iter()
        .all(|v| v.is_finite())
        || half_height <= 0.0
        || aspect <= 0.0
        || far <= near
    {
        return None;
    }
    let matrix = [
        [1.0 / (half_height * aspect), 0.0, 0.0, 0.0],
        [0.0, 1.0 / half_height, 0.0, 0.0],
        [0.0, 0.0, 1.0 / (far - near), 0.0],
        [0.0, 0.0, far / (far - near), 1.0],
    ];
    matrix
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then_some(matrix)
}

/// Radical inverse in the given base. Base must be at least two.
pub fn halton(mut index: u64, base: u32) -> Option<f64> {
    if base < 2 {
        return None;
    }
    let mut result = 0.0;
    let mut factor = 1.0 / f64::from(base);
    while index != 0 {
        result += (index % u64::from(base)) as f64 * factor;
        index /= u64::from(base);
        factor /= f64::from(base);
    }
    Some(result)
}

/// Centered subpixel jitter in pixel units, using Halton bases 2 and 3.
/// Index zero is the first nonzero Halton sample.
pub fn halton_jitter(index: u64) -> Option<[f64; 2]> {
    let sample = index.checked_add(1)?;
    Some([halton(sample, 2)? - 0.5, halton(sample, 3)? - 0.5])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wgsl_compilation_and_entry_validation() {
        let source = "@vertex fn vertex_main() -> @builtin(position) vec4f { return vec4f(0.0, 0.0, 0.0, 1.0); }";
        let spirv = compile_wgsl(source, naga::ShaderStage::Vertex, "vertex_main").unwrap();
        assert_eq!(spirv[0], 0x0723_0203);
        assert!(compile_wgsl(source, naga::ShaderStage::Fragment, "vertex_main").is_err());
        assert!(compile_wgsl("invalid", naga::ShaderStage::Vertex, "main").is_err());
    }
    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "{a} != {b}");
    }
    #[test]
    fn reversed_z_depth_and_scale() {
        let m = reversed_z_perspective(std::f32::consts::FRAC_PI_2, 2.0, 0.1, 100.0).unwrap();
        let depth = |z: f32| (m[2][2] * z + m[3][2]) / (m[2][3] * z);
        close(depth(-0.1), 1.0);
        close(depth(-100.0), 0.0);
        assert!(depth(-1.0) > depth(-10.0));
        close(m[0][0], 0.5);
        // The negative-height viewport performs the Y flip.
        close(m[1][1], 1.0);
        let ndc_y = m[1][1] * 0.5;
        close(100.0 * (1.0 - ndc_y) * 0.5, 25.0);
    }
    #[test]
    fn orthographic_signed_clip_planes() {
        for (near, far) in [(-300.0_f32, 1100.0_f32), (0.0, 1.0), (-2.0, -1.0)] {
            let m = reversed_z_orthographic(240.0, 1.0, near, far).unwrap();
            close(-near * m[2][2] + m[3][2], 1.0);
            close(-far * m[2][2] + m[3][2], 0.0);
            close((-(near + far) * 0.5) * m[2][2] + m[3][2], 0.5);
        }
        for (near, far) in [
            (1.0, 1.0),
            (2.0, 1.0),
            (f32::NAN, 1.0),
            (0.0, f32::INFINITY),
        ] {
            assert!(reversed_z_orthographic(1.0, 1.0, near, far).is_none());
        }
        assert!(reversed_z_perspective(1.0, 1.0, -1.0, 1.0).is_none());
        assert!(reversed_z_perspective(1.0, 1.0, 0.0, 1.0).is_none());
    }
    #[test]
    fn orthographic_reversed_z_depth_and_scale() {
        let m = reversed_z_orthographic(1.0, 2.0, 0.3, 1000.0).unwrap();
        let depth = |z: f32| m[2][2] * z + m[3][2];
        close(depth(-0.3), 1.0);
        close(depth(-1000.0), 0.0);
        close(m[0][0], 0.5);
        // Both projections use the same negative-height viewport convention.
        close(m[1][1], 1.0);
        let ndc_y = m[1][1] * 0.5;
        close(100.0 * (1.0 - ndc_y) * 0.5, 25.0);
        assert!(reversed_z_orthographic(0.0, 1.0, 0.3, 1000.0).is_none());
        assert!(reversed_z_orthographic(1.0, f32::NAN, 0.3, 1000.0).is_none());
    }
    #[test]
    fn projection_rejects_invalid_values() {
        for (f, a, n, z) in [
            (0.0, 1.0, 1.0, 2.0),
            (1.0, 0.0, 1.0, 2.0),
            (1.0, 1.0, 0.0, 2.0),
            (1.0, 1.0, 2.0, 2.0),
            (f32::NAN, 1.0, 1.0, 2.0),
        ] {
            assert!(reversed_z_perspective(f, a, n, z).is_none());
        }
    }
    #[test]
    fn halton_values_and_jitter() {
        assert_eq!(halton(0, 2), Some(0.0));
        assert_eq!(halton(3, 2), Some(0.75));
        assert!((halton(2, 3).unwrap() - 2.0 / 3.0).abs() < 1e-12);
        let first = halton_jitter(0).unwrap();
        assert_eq!(first[0], 0.0);
        assert!((first[1] + 1.0 / 6.0).abs() < 1e-12);
        assert!(halton(1, 1).is_none());
        assert!(halton_jitter(u64::MAX).is_none());
    }
}
