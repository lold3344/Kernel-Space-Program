//! Vulkan window presentation and indexed textured scene drawing.

use crate::overlay::{Overlay, OverlayRect};
use crate::scene::{Scene, Vertex};
use crate::timings::{Metric, RenderTimings};
use ash::{Entry, vk};
use gpu_allocator::MemoryLocation;
use gpu_allocator::vulkan::{
    Allocation, AllocationCreateDesc, AllocationScheme, Allocator, AllocatorCreateDesc,
};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::{
    collections::HashMap,
    error::Error,
    fmt,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use winit::window::Window;

#[derive(Debug)]
pub enum WindowError {
    Loader(ash::LoadingError),
    Handle(raw_window_handle::HandleError),
    Vulkan(vk::Result),
    Allocation(gpu_allocator::AllocationError),
    NoPresentDevice,
    UnsupportedSurface,
    Unusable,
    Scene(String),
    InvalidScene,
    InvalidCameraClearFlags(i64),
    SurfaceUnavailable,
}
impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loader(e) => write!(f, "Vulkan loader: {e}"),
            Self::Handle(e) => write!(f, "window handle: {e}"),
            Self::Vulkan(e) => write!(f, "Vulkan: {e}"),
            Self::Allocation(e) => write!(f, "GPU allocator: {e}"),
            Self::NoPresentDevice => write!(
                f,
                "no Vulkan graphics queue supports presentation and swapchains"
            ),
            Self::UnsupportedSurface => write!(f, "surface does not support a suitable swapchain"),
            Self::Unusable => write!(f, "presentation failed and the device must be recreated"),
            Self::Scene(e) => write!(f, "scene: {e}"),
            Self::InvalidScene => write!(f, "invalid or released scene handle"),
            Self::InvalidCameraClearFlags(flags) => {
                write!(f, "invalid camera clear flags: {flags}")
            }
            Self::SurfaceUnavailable => write!(f, "render surface is unavailable"),
        }
    }
}
impl Error for WindowError {}
impl From<vk::Result> for WindowError {
    fn from(e: vk::Result) -> Self {
        Self::Vulkan(e)
    }
}
impl From<raw_window_handle::HandleError> for WindowError {
    fn from(e: raw_window_handle::HandleError) -> Self {
        Self::Handle(e)
    }
}

struct InstanceState {
    _entry: Entry,
    instance: ash::Instance,
    surface_loader: ash::khr::surface::Instance,
    surface: vk::SurfaceKHR,
}
impl Drop for InstanceState {
    fn drop(&mut self) {
        unsafe {
            if self.surface != vk::SurfaceKHR::null() {
                self.surface_loader.destroy_surface(self.surface, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

/// Result of attempting to present a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    Presented,
    Skipped,
}

/// A loaded mesh/texture pair, valid until unloaded or its window device is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SceneHandle(u64);

impl SceneHandle {
    fn new() -> Self {
        // Never reuse an ID, even across windows or after an unload.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("scene handle space exhausted"),
        )
    }
}

/// One indexed draw with a column-major model-view-projection matrix.
pub struct Draw {
    pub scene: SceneHandle,
    pub mvp: [[f32; 4]; 4],
}

/// Unity clear flags: 1 = skybox (background-color fallback), 2 = solid color,
/// 3 = depth only, 4 = nothing. Transparent draws must be sorted back-to-front.
pub struct CameraDraws<'a> {
    pub clear_flags: i64,
    pub background_color: [f32; 4],
    pub opaque: &'a [Draw],
    pub transparent: &'a [Draw],
}

fn camera_clear_attachments(flags: i64, color: [f32; 4]) -> ([vk::ClearAttachment; 2], usize) {
    let color_attachment = vk::ClearAttachment::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .color_attachment(0)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue { float32: color },
        });
    let depth_attachment = vk::ClearAttachment::default()
        .aspect_mask(vk::ImageAspectFlags::DEPTH)
        .clear_value(vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 0.0,
                stencil: 0,
            },
        });
    match flags {
        // Skybox (fallback: solid color) and Solid Color clear both color+depth.
        1 | 2 => ([color_attachment, depth_attachment], 2),
        // Depth only: the color buffer keeps the previous camera's image
        // (loading scene cameras 71/72 rely on this semantics).
        3 => ([depth_attachment, color_attachment], 1),
        // Don't clear.
        _ => ([color_attachment, depth_attachment], 0),
    }
}

#[cfg(test)]
mod camera_clear_tests {
    use super::*;

    #[test]
    fn unity_flags_select_attachments_and_reversed_depth() {
        let color = [0.2, 0.4, 0.6, 0.8];
        for flags in 1..=4 {
            let (attachments, count) = camera_clear_attachments(flags, color);
            assert_eq!(
                count,
                match flags {
                    1 | 2 => 2,
                    3 => 1,
                    _ => 0,
                }
            );
            if flags <= 2 {
                assert_eq!(attachments[0].aspect_mask, vk::ImageAspectFlags::COLOR);
                assert_eq!(unsafe { attachments[0].clear_value.color.float32 }, color);
            }
            if flags <= 3 {
                let depth = &attachments[count - 1];
                assert_eq!(depth.aspect_mask, vk::ImageAspectFlags::DEPTH);
                assert_eq!(unsafe { depth.clear_value.depth_stencil.depth }, 0.0);
            }
        }
    }
}

fn swapchain_extent(
    caps: &vk::SurfaceCapabilitiesKHR,
    size: winit::dpi::PhysicalSize<u32>,
) -> Option<vk::Extent2D> {
    let mut extent = caps.current_extent;
    if extent.width == u32::MAX {
        let min = caps.min_image_extent;
        let max = caps.max_image_extent;
        if max.width == 0 || max.height == 0 {
            return None;
        }
        extent.width = size.width.clamp(min.width, max.width);
        extent.height = size.height.clamp(min.height, max.height);
    }
    (extent.width != 0 && extent.height != 0).then_some(extent)
}

#[cfg(test)]
mod swapchain_tests {
    use super::*;
    use winit::dpi::PhysicalSize;

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a Windows desktop and a Vulkan presentation queue"]
    #[allow(deprecated)]
    fn recreate_after_present_reuses_render_pass_and_shuts_down() {
        use winit::{event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows};

        let events = EventLoop::builder().with_any_thread(true).build().unwrap();
        let window = events
            .create_window(
                Window::default_attributes()
                    .with_visible(false)
                    .with_inner_size(PhysicalSize::new(320, 240)),
            )
            .unwrap();
        let mut renderer = WindowDevice::new(Arc::new(window)).unwrap();
        let pass = renderer.render_pass;
        assert_ne!(pass, vk::RenderPass::null());
        for _ in 0..2 {
            for _ in 0..FRAMES_IN_FLIGHT {
                assert_eq!(
                    renderer.present_clear([0.0; 4]).unwrap(),
                    FrameStatus::Presented
                );
            }
            renderer.resize();
            renderer.recreate().unwrap();
            assert!(!renderer.needs_resize);
            assert_eq!(renderer.render_pass, pass);
        }
        renderer.present_clear([0.0; 4]).unwrap();
        drop(renderer);
    }

    #[test]
    fn fixed_extent_defers_until_surface_recovers() {
        let size = PhysicalSize::new(800, 600);
        let mut caps = vk::SurfaceCapabilitiesKHR::default();
        caps.current_extent.width = 640;
        assert_eq!(swapchain_extent(&caps, size), None);
        caps.current_extent.height = 480;
        assert_eq!(swapchain_extent(&caps, size), Some(caps.current_extent));
    }

    #[test]
    fn variable_extent_defers_before_clamping_to_surface_limits() {
        let size = PhysicalSize::new(800, 100);
        let mut caps = vk::SurfaceCapabilitiesKHR {
            current_extent: vk::Extent2D {
                width: u32::MAX,
                height: u32::MAX,
            },
            min_image_extent: vk::Extent2D {
                width: 320,
                height: 240,
            },
            max_image_extent: vk::Extent2D {
                width: 0,
                height: 480,
            },
            ..Default::default()
        };
        assert_eq!(swapchain_extent(&caps, size), None);
        caps.max_image_extent.width = 640;
        assert_eq!(
            swapchain_extent(&caps, size),
            Some(vk::Extent2D {
                width: 640,
                height: 240
            })
        );
    }
}

fn release_batch<T>(
    scenes: &mut HashMap<SceneHandle, T>,
    handles: &[SceneHandle],
    wait: impl FnOnce() -> Result<(), WindowError>,
) -> Result<usize, WindowError> {
    if !handles.iter().any(|handle| scenes.contains_key(handle)) {
        return Ok(0);
    }
    wait()?;
    let before = scenes.len();
    for handle in handles {
        scenes.remove(handle);
    }
    Ok(before - scenes.len())
}

#[cfg(test)]
mod unload_tests {
    use super::*;

    #[test]
    fn batch_waits_once_and_spares_newer_uploads() {
        let [mesh, texture, newer, foreign] = std::array::from_fn(|_| SceneHandle::new());
        let mut scenes = HashMap::from([(mesh, "mesh"), (texture, "ui"), (newer, "next")]);
        let mut waits = 0;
        let released = release_batch(&mut scenes, &[mesh, mesh, foreign, texture], || {
            waits += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(released, 2);
        assert_eq!(waits, 1);
        assert_eq!(scenes, HashMap::from([(newer, "next")]));
    }

    #[test]
    fn empty_or_repeated_batch_does_not_wait_or_release_a_replacement() {
        let old = SceneHandle::new();
        let mut scenes = HashMap::from([(old, ())]);
        release_batch(&mut scenes, &[old], || Ok(())).unwrap();
        let replacement = SceneHandle::new();
        scenes.insert(replacement, ());
        for batch in [&[][..], &[old][..]] {
            let count = release_batch(&mut scenes, batch, || panic!("unexpected wait")).unwrap();
            assert_eq!(count, 0);
        }
        assert!(scenes.contains_key(&replacement));
    }

    #[test]
    fn failed_wait_keeps_every_handle() {
        let handles = [SceneHandle::new(), SceneHandle::new()];
        let mut scenes = HashMap::from(handles.map(|handle| (handle, ())));
        let result = release_batch(&mut scenes, &handles, || Err(vk::Result::TIMEOUT.into()));
        assert!(matches!(
            result,
            Err(WindowError::Vulkan(vk::Result::TIMEOUT))
        ));
        assert!(handles.iter().all(|handle| scenes.contains_key(handle)));
    }
}

/// Owns the window and all Vulkan objects that depend on its native handles.
/// Call `resize` on window resize events and `present_clear` on redraw.
pub struct WindowDevice {
    allocator: Option<Arc<Mutex<Allocator>>>,
    scenes: HashMap<SceneHandle, Scene>,
    overlay: Option<Overlay>,
    device: ash::Device,
    state: InstanceState,
    window: Arc<Window>,
    pub physical_device: vk::PhysicalDevice,
    pub queue: vk::Queue,
    pub queue_family_index: u32,
    swapchain_loader: ash::khr::swapchain::Device,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
    render_pass: vk::RenderPass,
    /// The surface format the render pass was built for. A resize with the
    /// same format reuses the pass and skips pipeline/scene rebuild (3.3).
    render_pass_format: vk::Format,
    framebuffers: Vec<vk::Framebuffer>,
    depth_image: vk::Image,
    depth_view: vk::ImageView,
    depth_allocation: Option<Allocation>,
    render_finished: Vec<vk::Semaphore>,
    extent: vk::Extent2D,
    format: vk::Format,
    pool: vk::CommandPool,
    /// One command buffer per frame-in-flight slot. With a single shared
    /// buffer the CPU had to wait for the *previous* frame before recording;
    /// per-slot buffers let recording start as soon as the slot's own fence
    /// signals, so CPU recording overlaps GPU execution of the other slot.
    commands: [vk::CommandBuffer; FRAMES_IN_FLIGHT],
    /// Per-frame-in-flight sync. The slot rotates each presented frame, so the
    /// fence for slot N is not re-used until the GPU finished the previous
    /// frame that used the same slot. Fixes the race where a frame re-signals
    /// a semaphore still being waited on by an in-flight present.
    frame_sync: [FrameSync; FRAMES_IN_FLIGHT],
    /// Index of the frame slot used for the next acquire/submit.
    frame_slot: usize,
    timings: RenderTimings,
    needs_resize: bool,
    unusable: bool,
}

/// Number of frames that may be in flight on the GPU at once.
const FRAMES_IN_FLIGHT: usize = 2;

/// One frame's worth of synchronisation primitives.
struct FrameSync {
    image_available: vk::Semaphore,
    fence: vk::Fence,
}
impl WindowDevice {
    pub fn new(window: Arc<Window>) -> Result<Self, WindowError> {
        let display = window.display_handle()?.as_raw();
        let handle = window.window_handle()?.as_raw();
        let entry = unsafe { Entry::load() }.map_err(WindowError::Loader)?;
        let extensions = ash_window::enumerate_required_extensions(display)?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"ksp_render")
            .api_version(vk::API_VERSION_1_0);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_extension_names(extensions);
        let instance = unsafe { entry.create_instance(&info, None) }?;
        let surface_loader = ash::khr::surface::Instance::new(&entry, &instance);
        let mut state = InstanceState {
            _entry: entry,
            instance,
            surface_loader,
            surface: vk::SurfaceKHR::null(),
        };
        state.surface = unsafe {
            ash_window::create_surface(&state._entry, &state.instance, display, handle, None)
        }?;
        let mut selected = None;
        for physical in unsafe { state.instance.enumerate_physical_devices() }? {
            let extensions = unsafe {
                state
                    .instance
                    .enumerate_device_extension_properties(physical)
            }?;
            if !extensions.iter().any(|e| unsafe { std::ffi::CStr::from_ptr(e.extension_name.as_ptr()) } == ash::khr::swapchain::NAME) { continue; }
            for (index, family) in unsafe {
                state
                    .instance
                    .get_physical_device_queue_family_properties(physical)
            }
            .iter()
            .enumerate()
            {
                if family.queue_count > 0
                    && family.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && unsafe {
                        state.surface_loader.get_physical_device_surface_support(
                            physical,
                            index as u32,
                            state.surface,
                        )
                    }?
                {
                    selected = Some((physical, index as u32));
                    break;
                }
            }
            if selected.is_some() {
                break;
            }
        }
        let (physical_device, queue_family_index) = selected.ok_or(WindowError::NoPresentDevice)?;
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family_index)
            .queue_priorities(&priorities)];
        let device_extensions = [ash::khr::swapchain::NAME.as_ptr()];
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&device_extensions);
        let device = unsafe { state.instance.create_device(physical_device, &info, None) }?;
        let allocator = match Allocator::new(&AllocatorCreateDesc {
            instance: state.instance.clone(),
            device: device.clone(),
            physical_device,
            debug_settings: Default::default(),
            buffer_device_address: false,
            allocation_sizes: Default::default(),
        }) {
            Ok(a) => a,
            Err(e) => {
                unsafe { device.destroy_device(None) };
                return Err(WindowError::Allocation(e));
            }
        };
        let queue = unsafe { device.get_device_queue(queue_family_index, 0) };
        let swapchain_loader = ash::khr::swapchain::Device::new(&state.instance, &device);
        let mut this = Self {
            allocator: Some(Arc::new(Mutex::new(allocator))),
            scenes: HashMap::new(),
            overlay: None,
            device,
            state,
            window,
            physical_device,
            queue,
            queue_family_index,
            swapchain_loader,
            swapchain: vk::SwapchainKHR::null(),
            images: Vec::new(),
            views: Vec::new(),
            render_pass: vk::RenderPass::null(),
            render_pass_format: vk::Format::UNDEFINED,
            framebuffers: Vec::new(),
            depth_image: vk::Image::null(),
            depth_view: vk::ImageView::null(),
            depth_allocation: None,
            render_finished: Vec::new(),
            extent: vk::Extent2D::default(),
            format: vk::Format::UNDEFINED,
            pool: vk::CommandPool::null(),
            commands: [vk::CommandBuffer::null(); FRAMES_IN_FLIGHT],
            frame_sync: std::array::from_fn(|_| FrameSync {
                image_available: vk::Semaphore::null(),
                fence: vk::Fence::null(),
            }),
            frame_slot: 0,
            timings: RenderTimings::from_env(),
            needs_resize: true,
            unusable: false,
        };
        unsafe {
            this.pool = this.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(queue_family_index)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let allocated = this.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(this.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(FRAMES_IN_FLIGHT as u32),
            )?;
            this.commands.copy_from_slice(&allocated);
            for slot in &mut this.frame_sync {
                slot.image_available = this
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
                slot.fence = this.device.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )?;
            }
        }
        this.recreate()?;
        Ok(this)
    }
    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }
    pub fn instance(&self) -> &ash::Instance {
        &self.state.instance
    }
    pub fn device(&self) -> &ash::Device {
        &self.device
    }
    pub fn surface(&self) -> vk::SurfaceKHR {
        self.state.surface
    }
    pub fn surface_loader(&self) -> &ash::khr::surface::Instance {
        &self.state.surface_loader
    }
    pub fn allocator(&self) -> MutexGuard<'_, Allocator> {
        self.allocator
            .as_ref()
            .expect("allocator lives until drop")
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Upload a mesh and its tightly packed RGBA8 texture. Upload is synchronous.
    pub fn load_scene(
        &mut self,
        vertices: &[Vertex],
        indices: &[u32],
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<SceneHandle, WindowError> {
        if self.unusable {
            return Err(WindowError::Unusable);
        }
        if self.needs_resize
            && let Err(e) = self.recreate()
        {
            self.unusable = true;
            return Err(e);
        }
        if self.render_pass == vk::RenderPass::null() {
            return Err(WindowError::SurfaceUnavailable);
        }
        let gpu = unsafe {
            Scene::new_timed(
                &self.device,
                Arc::clone(self.allocator.as_ref().unwrap()),
                self.queue,
                self.queue_family_index,
                self.render_pass,
                vertices,
                indices,
                width,
                height,
                rgba,
                Some(&mut self.timings),
            )
        }
        .map_err(WindowError::Scene)?;
        let handle = SceneHandle::new();
        self.scenes.insert(handle, gpu);
        Ok(handle)
    }

    /// Release draw and texture handles no longer needed after a scene transition.
    /// Returns the number released, ignoring duplicates, stale and foreign handles.
    /// A failed wait leaves all handles intact.
    pub fn unload_scenes(&mut self, handles: &[SceneHandle]) -> Result<usize, WindowError> {
        if self.unusable {
            return Err(WindowError::Unusable);
        }
        release_batch(&mut self.scenes, handles, || {
            // Uploads are synchronous. Only submitted frames can still use these scenes.
            let fences = self.frame_sync.each_ref().map(|slot| slot.fence);
            let started = self.timings.enabled().then(Instant::now);
            let wait_result = unsafe { self.device.wait_for_fences(&fences, true, u64::MAX) };
            if let Some(started) = started {
                self.timings
                    .record(Metric::RetirementWait, started.elapsed());
            }
            wait_result?;
            Ok(())
        })
    }

    /// Re-upload RGBA pixels into an existing scene texture (same dimensions).
    /// Used by the font atlas, which rasterises glyphs after the initial upload.
    pub fn update_texture(
        &mut self,
        handle: SceneHandle,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), WindowError> {
        if self.unusable {
            return Err(WindowError::Unusable);
        }
        let scene = self
            .scenes
            .get_mut(&handle)
            .ok_or(WindowError::InvalidScene)?;
        unsafe {
            scene.update_texture_timed(
                self.queue,
                self.queue_family_index,
                width,
                height,
                rgba,
                Some(&mut self.timings),
            )
        }
        .map_err(WindowError::Scene)
    }
    /// Returns a snapshot report of opt-in CPU wall-clock renderer timings.
    pub fn timing_report(&self) -> Option<String> {
        self.timings.enabled().then(|| self.timings.report())
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }
    pub fn format(&self) -> vk::Format {
        self.format
    }
    /// Mark the swapchain for recreation on the next redraw.
    pub fn resize(&mut self) {
        self.needs_resize = true;
    }

    /// Destroy swapchain-dependent (extent-dependent) resources. The render
    /// pass is kept: it depends only on the surface format, so a resize with
    /// the same format reuses it and skips rebuilding pipelines/scenes.
    fn destroy_swapchain(&mut self) {
        drop(self.overlay.take());
        // Scene buffers and textures are independent of the swapchain. Keep them
        // alive across a resize so existing SceneHandle values remain valid. If
        // the surface format changes, recreate() rebuilds their pipelines below.
        unsafe {
            for framebuffer in self.framebuffers.drain(..) {
                self.device.destroy_framebuffer(framebuffer, None);
            }
            if self.depth_view != vk::ImageView::null() {
                self.device.destroy_image_view(self.depth_view, None);
                self.depth_view = vk::ImageView::null();
            }
            if self.depth_image != vk::Image::null() {
                self.device.destroy_image(self.depth_image, None);
                self.depth_image = vk::Image::null();
            }
            if let Some(allocation) = self.depth_allocation.take() {
                let _ = self
                    .allocator
                    .as_ref()
                    .expect("allocator lives until drop")
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .free(allocation);
            }
            for semaphore in self.render_finished.drain(..) {
                self.device.destroy_semaphore(semaphore, None);
            }
            for view in self.views.drain(..) {
                self.device.destroy_image_view(view, None);
            }
            if self.swapchain != vk::SwapchainKHR::null() {
                self.swapchain_loader
                    .destroy_swapchain(self.swapchain, None);
                self.swapchain = vk::SwapchainKHR::null();
            }
        }
        self.images.clear();
        self.extent = vk::Extent2D::default();
        self.format = vk::Format::UNDEFINED;
    }
    fn destroy_render_pass(&mut self) {
        if self.render_pass != vk::RenderPass::null() {
            unsafe { self.device.destroy_render_pass(self.render_pass, None) };
            self.render_pass = vk::RenderPass::null();
            self.render_pass_format = vk::Format::UNDEFINED;
        }
    }

    fn recreate(&mut self) -> Result<(), WindowError> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            // On minimisation, retain the existing resources; recreate them
            // once the window has a valid size. Keep needs_resize set.
            return Ok(());
        }
        let caps = unsafe {
            self.state
                .surface_loader
                .get_physical_device_surface_capabilities(self.physical_device, self.state.surface)
        }?;
        // The surface can still be minimized after winit reports a nonzero size.
        let Some(extent) = swapchain_extent(&caps, size) else {
            return Ok(());
        };
        let formats = unsafe {
            self.state
                .surface_loader
                .get_physical_device_surface_formats(self.physical_device, self.state.surface)
        }?;
        if formats.is_empty()
            || !caps
                .supported_usage_flags
                .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        {
            return Err(WindowError::UnsupportedSurface);
        }
        let mut chosen = formats
            .iter()
            .copied()
            .find(|f| {
                f.format == vk::Format::B8G8R8A8_SRGB
                    && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            })
            .unwrap_or(formats[0]);
        if chosen.format == vk::Format::UNDEFINED {
            chosen.format = vk::Format::B8G8R8A8_UNORM;
        }
        let count = if caps.max_image_count == 0 {
            caps.min_image_count.saturating_add(1)
        } else {
            caps.min_image_count
                .saturating_add(1)
                .min(caps.max_image_count)
        };
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ]
        .into_iter()
        .find(|a| caps.supported_composite_alpha.contains(*a))
        .ok_or(WindowError::UnsupportedSurface)?;
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.state.surface)
            .min_image_count(count)
            .image_format(chosen.format)
            .image_color_space(chosen.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true);
        if self.swapchain != vk::SwapchainKHR::null() {
            // Frame fences cover drawing, not presentation's waits on render_finished.
            // Both operations use this queue. Drain it before retiring the old swapchain.
            let started = self.timings.enabled().then(Instant::now);
            let wait_result = unsafe { self.device.queue_wait_idle(self.queue) };
            if let Some(started) = started {
                self.timings.record(Metric::ResizeWait, started.elapsed());
            }
            wait_result?;
            self.destroy_swapchain();
            self.frame_slot = 0;
        }
        self.swapchain = unsafe { self.swapchain_loader.create_swapchain(&info, None) }?;
        self.images = unsafe { self.swapchain_loader.get_swapchain_images(self.swapchain) }?;
        for &image in &self.images {
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(chosen.format)
                .subresource_range(range);
            self.views
                .push(unsafe { self.device.create_image_view(&info, None) }?);
            self.render_finished.push(unsafe {
                self.device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }?);
        }
        let depth_format = vk::Format::D32_SFLOAT;
        let properties = unsafe {
            self.state
                .instance
                .get_physical_device_format_properties(self.physical_device, depth_format)
        };
        if !properties
            .optimal_tiling_features
            .contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT)
        {
            return Err(WindowError::UnsupportedSurface);
        }
        let depth_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(depth_format)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        self.depth_image = unsafe { self.device.create_image(&depth_info, None) }?;
        let requirements = unsafe { self.device.get_image_memory_requirements(self.depth_image) };
        self.depth_allocation = Some(
            self.allocator
                .as_ref()
                .expect("allocator lives until drop")
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .allocate(&AllocationCreateDesc {
                    name: "window depth",
                    requirements,
                    location: MemoryLocation::GpuOnly,
                    linear: false,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(WindowError::Allocation)?,
        );
        let allocation = self
            .depth_allocation
            .as_ref()
            .expect("depth allocation exists");
        unsafe {
            self.device.bind_image_memory(
                self.depth_image,
                allocation.memory(),
                allocation.offset(),
            )
        }?;
        let depth_range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::DEPTH)
            .level_count(1)
            .layer_count(1);
        self.depth_view = unsafe {
            self.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(self.depth_image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(depth_format)
                    .subresource_range(depth_range),
                None,
            )
        }?;
        let attachments = [
            vk::AttachmentDescription::default()
                .format(chosen.format)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::PRESENT_SRC_KHR),
            vk::AttachmentDescription::default()
                .format(depth_format)
                .samples(vk::SampleCountFlags::TYPE_1)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::DONT_CARE)
                .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(vk::ImageLayout::UNDEFINED)
                .final_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
        ];
        let color_refs = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let depth_ref = vk::AttachmentReference {
            attachment: 1,
            layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        };
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_refs)
            .depth_stencil_attachment(&depth_ref)];
        let stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS;
        let attachment_stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        let attachment_access = vk::AccessFlags::COLOR_ATTACHMENT_READ
            | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
            | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(stages)
                .dst_stage_mask(stages)
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(0)
                .src_stage_mask(attachment_stages)
                .dst_stage_mask(attachment_stages)
                .src_access_mask(attachment_access)
                .dst_access_mask(attachment_access)
                .dependency_flags(vk::DependencyFlags::BY_REGION),
        ];
        // 3.3: Rebuilding the render pass, pipelines and per-scene GPU buffers
        // is only needed when the surface FORMAT changed. A plain resize keeps
        // the same format, so on that path we reuse the render pass and only
        // recreate the extent-dependent depth target and framebuffers. This stops window
        // resizing from stalling on full scene re-upload.
        let format_changed =
            self.render_pass_format != chosen.format || self.render_pass == vk::RenderPass::null();
        if format_changed {
            self.destroy_render_pass();
            self.render_pass = unsafe {
                self.device.create_render_pass(
                    &vk::RenderPassCreateInfo::default()
                        .attachments(&attachments)
                        .subpasses(&subpasses)
                        .dependencies(&dependencies),
                    None,
                )
            }?;
            self.render_pass_format = chosen.format;
            // Rebind existing GPU buffers to the new render pass by rebuilding
            // only their pipelines — no vertex/texture re-upload.
            for gpu in self.scenes.values_mut() {
                unsafe { gpu.recreate_pipeline(self.render_pass) }.map_err(WindowError::Scene)?;
            }
        }
        // `destroy_swapchain` drops the overlay, but the format path above
        // recreates it only when the surface format changed. On a plain resize
        // (same format) the overlay would stay None forever; recreate it here.
        if self.overlay.is_none() {
            self.overlay = Some(
                unsafe { Overlay::new(&self.device, self.render_pass) }
                    .map_err(WindowError::Scene)?,
            );
        }
        for &view in &self.views {
            let attachments = [view, self.depth_view];
            let info = vk::FramebufferCreateInfo::default()
                .render_pass(self.render_pass)
                .attachments(&attachments)
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            self.framebuffers
                .push(unsafe { self.device.create_framebuffer(&info, None) }?);
        }
        self.extent = extent;
        self.format = chosen.format;
        self.needs_resize = false;
        Ok(())
    }
    /// Clear and present one frame. A minimized window returns `Skipped`.
    /// On an unrecoverable frame error, discard this device rather than retrying.
    pub fn present_clear(&mut self, color: [f32; 4]) -> Result<FrameStatus, WindowError> {
        self.present(color, &[])
    }

    /// Present all draws in order. Scene handles must belong to this window.
    pub fn present(&mut self, color: [f32; 4], draws: &[Draw]) -> Result<FrameStatus, WindowError> {
        self.present_cameras(
            color,
            &[CameraDraws {
                clear_flags: 4,
                background_color: color,
                opaque: draws,
                transparent: &[],
            }],
        )
    }

    /// Present camera layers in order. The frame starts with the supplied color and
    /// zero depth; each camera then applies its Unity clear flags. Skybox uses its
    /// background color as a fallback and must be diagnosed by the caller.
    pub fn present_cameras(
        &mut self,
        color: [f32; 4],
        cameras: &[CameraDraws<'_>],
    ) -> Result<FrameStatus, WindowError> {
        self.present_cameras_with_overlay(color, cameras, &[])
    }

    /// Present cameras followed by solid screen-space rectangles in slice order.
    pub fn present_cameras_with_overlay(
        &mut self,
        color: [f32; 4],
        cameras: &[CameraDraws<'_>],
        overlay: &[OverlayRect],
    ) -> Result<FrameStatus, WindowError> {
        self.present_cameras_with_ui(color, cameras, overlay, &[])
    }

    pub fn present_cameras_with_ui(
        &mut self,
        color: [f32; 4],
        cameras: &[CameraDraws<'_>],
        overlay: &[OverlayRect],
        images: &[crate::overlay::OverlayImage],
    ) -> Result<FrameStatus, WindowError> {
        let started = self.timings.enabled().then(Instant::now);
        let result = self.present_cameras_with_ui_inner(color, cameras, overlay, images);
        if let Some(started) = started {
            self.timings
                .record(Metric::RenderAttempt, started.elapsed());
            self.timings.frame(&result);
        }
        result
    }

    fn present_cameras_with_ui_inner(
        &mut self,
        color: [f32; 4],
        cameras: &[CameraDraws<'_>],
        overlay: &[OverlayRect],
        images: &[crate::overlay::OverlayImage],
    ) -> Result<FrameStatus, WindowError> {
        if self.unusable {
            return Err(WindowError::Unusable);
        }
        if images
            .iter()
            .any(|image| !self.scenes.contains_key(&image.texture))
        {
            return Err(WindowError::InvalidScene);
        }
        if let Some(camera) = cameras
            .iter()
            .find(|camera| !(1..=4).contains(&camera.clear_flags))
        {
            return Err(WindowError::InvalidCameraClearFlags(camera.clear_flags));
        }
        if cameras
            .iter()
            .flat_map(|camera| camera.opaque.iter().chain(camera.transparent.iter()))
            .any(|draw| !self.scenes.contains_key(&draw.scene))
        {
            return Err(WindowError::InvalidScene);
        }
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            self.needs_resize = true;
            return Ok(FrameStatus::Skipped);
        }
        if self.needs_resize
            && let Err(e) = self.recreate()
        {
            self.unusable = true;
            return Err(e);
        }
        // If the window still cannot provide a valid swapchain (minimised or
        // immediately resized), skip this frame safely instead of failing on
        // swapchain/overlay.
        if self.needs_resize || self.overlay.is_none() {
            return Ok(FrameStatus::Skipped);
        }
        let result = self.present_inner(color, cameras, overlay, images);
        if result.is_err() {
            self.unusable = true;
        }
        result
    }
    fn present_inner(
        &mut self,
        color: [f32; 4],
        cameras: &[CameraDraws<'_>],
        overlay: &[OverlayRect],
        images: &[crate::overlay::OverlayImage],
    ) -> Result<FrameStatus, WindowError> {
        unsafe {
            // Wait for the previous frame that used this slot to finish, so
            // its fence and image_available semaphore are idle again.
            let sync = &self.frame_sync[self.frame_slot];
            let started = self.timings.enabled().then(Instant::now);
            let wait_result = self.device.wait_for_fences(&[sync.fence], true, u64::MAX);
            if let Some(started) = started {
                self.timings.record(Metric::FrameFence, started.elapsed());
            }
            wait_result?;
            let started = self.timings.enabled().then(Instant::now);
            let acquire_result = self.swapchain_loader.acquire_next_image(
                self.swapchain,
                u64::MAX,
                sync.image_available,
                vk::Fence::null(),
            );
            if let Some(started) = started {
                self.timings.record(Metric::ImageAcquire, started.elapsed());
            }
            let (index, suboptimal) = match acquire_result {
                Ok(v) => v,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.needs_resize = true;
                    return Ok(FrameStatus::Skipped);
                }
                Err(e) => return Err(e.into()),
            };
            // Per-slot command buffer: the slot fence we just waited on also
            // guarantees this buffer is no longer being executed by the GPU.
            let command = self.commands[self.frame_slot];
            self.device
                .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())?;
            self.device.begin_command_buffer(
                command,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            // Reversed-Z clears the far plane to zero. A future depth pipeline must
            // use GREATER or GREATER_OR_EQUAL and a reversed projection.
            let clears = [
                vk::ClearValue {
                    color: vk::ClearColorValue { float32: color },
                },
                vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue {
                        depth: 0.0,
                        stencil: 0,
                    },
                },
            ];
            let begin = vk::RenderPassBeginInfo::default()
                .render_pass(self.render_pass)
                .framebuffer(self.framebuffers[index as usize])
                .render_area(vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: self.extent,
                })
                .clear_values(&clears);
            self.device
                .cmd_begin_render_pass(command, &begin, vk::SubpassContents::INLINE);
            // Vulkan NDC has Y down; Unity's input meshes are Y-up. A negative
            // viewport height flips the clip Y so Unity content renders upright
            // (VK_KHR_maintenance1 / Vulkan 1.1+, available everywhere).
            let height = self.extent.height as f32;
            self.device.cmd_set_viewport(
                command,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: height,
                    width: self.extent.width as f32,
                    height: -height,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            self.device.cmd_set_scissor(
                command,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D { x: 0, y: 0 },
                    extent: self.extent,
                }],
            );
            for camera in cameras {
                let (attachments, count) =
                    camera_clear_attachments(camera.clear_flags, camera.background_color);
                {
                    let rect = vk::ClearRect::default()
                        .rect(vk::Rect2D {
                            offset: vk::Offset2D { x: 0, y: 0 },
                            extent: self.extent,
                        })
                        .base_array_layer(0)
                        .layer_count(1);
                    let stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                        | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
                    let access = vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
                    let barrier = vk::MemoryBarrier::default()
                        .src_access_mask(access)
                        .dst_access_mask(access);
                    self.device.cmd_pipeline_barrier(
                        command,
                        stages,
                        stages,
                        vk::DependencyFlags::BY_REGION,
                        &[barrier],
                        &[],
                        &[],
                    );
                    if count != 0 {
                        self.device
                            .cmd_clear_attachments(command, &attachments[..count], &[rect]);
                    }
                    self.device.cmd_pipeline_barrier(
                        command,
                        stages,
                        stages,
                        vk::DependencyFlags::BY_REGION,
                        &[barrier],
                        &[],
                        &[],
                    );
                }
                for (draws, transparent) in [(camera.opaque, false), (camera.transparent, true)] {
                    for draw in draws {
                        self.scenes[&draw.scene].draw_with_transparency(
                            command,
                            &draw.mvp,
                            transparent,
                        );
                    }
                }
            }
            if !images.is_empty() {
                self.overlay
                    .as_ref()
                    .expect("overlay is recreated with swapchain")
                    .draw_images(command, self.extent, images, |handle| {
                        self.scenes[&handle].texture_descriptor()
                    });
            }
            if !overlay.is_empty() {
                self.overlay
                    .as_ref()
                    .expect("overlay is recreated with swapchain")
                    .draw(command, self.extent, overlay);
            }
            self.device.cmd_end_render_pass(command);
            self.device.end_command_buffer(command)?;
            let waits = [sync.image_available];
            let stages = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
            let commands = [command];
            let signals = [self.render_finished[index as usize]];
            let submit = vk::SubmitInfo::default()
                .wait_semaphores(&waits)
                .wait_dst_stage_mask(&stages)
                .command_buffers(&commands)
                .signal_semaphores(&signals);
            self.device.reset_fences(&[sync.fence])?;
            let started = self.timings.enabled().then(Instant::now);
            let submit_result = self.device.queue_submit(self.queue, &[submit], sync.fence);
            if let Some(started) = started {
                self.timings.record(Metric::Submit, started.elapsed());
            }
            submit_result?;
            // Rotate the slot so the next frame waits on the other in-flight
            // fence before reusing its acquire semaphore.
            self.frame_slot = (self.frame_slot + 1) % FRAMES_IN_FLIGHT;
            let chains = [self.swapchain];
            let indices = [index];
            let present = vk::PresentInfoKHR::default()
                .wait_semaphores(&signals)
                .swapchains(&chains)
                .image_indices(&indices);
            let started = self.timings.enabled().then(Instant::now);
            let present_result = self.swapchain_loader.queue_present(self.queue, &present);
            if let Some(started) = started {
                self.timings.record(Metric::Present, started.elapsed());
            }
            match present_result {
                Ok(present_suboptimal) => {
                    self.needs_resize = suboptimal || present_suboptimal;
                    Ok(FrameStatus::Presented)
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.needs_resize = true;
                    Ok(FrameStatus::Skipped)
                }
                Err(e) => Err(e.into()),
            }
        }
    }
}
impl Drop for WindowDevice {
    fn drop(&mut self) {
        unsafe {
            let started = self.timings.enabled().then(Instant::now);
            let wait_result = self.device.device_wait_idle();
            if let Some(started) = started {
                self.timings.record(Metric::TeardownWait, started.elapsed());
                if let Some(report) = self.timing_report() {
                    eprintln!("{report}");
                }
            }
            let _ = wait_result;
            self.destroy_swapchain();
            self.scenes.clear();
            self.destroy_render_pass();
            for slot in &mut self.frame_sync {
                if slot.fence != vk::Fence::null() {
                    self.device.destroy_fence(slot.fence, None);
                    slot.fence = vk::Fence::null();
                }
                if slot.image_available != vk::Semaphore::null() {
                    self.device.destroy_semaphore(slot.image_available, None);
                    slot.image_available = vk::Semaphore::null();
                }
            }
            if self.pool != vk::CommandPool::null() {
                self.device.destroy_command_pool(self.pool, None);
            }
            drop(self.allocator.take());
            self.device.destroy_device(None);
        }
    }
}
