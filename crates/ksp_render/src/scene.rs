//! Indexed textured geometry for a compatible render pass.
//!
//! The caller owns the device, allocator, queue and render pass. They must outlive
//! `Scene`; externally synchronize access to the queue and allocator. Upload waits
//! for the queue to become idle. Before dropping a scene, the caller must wait for
//! every submission using it to finish. Recreate it when render-pass compatibility
//! changes. The render pass must have one color attachment and a depth attachment;
//! clear depth to 0 and use reversed-Z projection. Viewport and scissor are dynamic.

use crate::timings::{Metric, RenderTimings};
use ash::{Device, vk};
use gpu_allocator::{
    MemoryLocation,
    vulkan::{Allocation, AllocationCreateDesc, AllocationScheme, Allocator},
};
use std::{
    ffi::CString,
    sync::{Arc, Mutex},
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

/// Vulkan objects are destroyed on drop; all GPU use must already be complete.
pub struct Scene {
    device: Device,
    allocator: Arc<Mutex<Allocator>>,
    vertex: vk::Buffer,
    index: vk::Buffer,
    image: vk::Image,
    vertex_memory: Option<Allocation>,
    index_memory: Option<Allocation>,
    image_memory: Option<Allocation>,
    view: vk::ImageView,
    sampler: vk::Sampler,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    descriptor: vk::DescriptorSet,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    transparent_pipeline: vk::Pipeline,
    index_count: u32,
}

const SHADER: &str = r#"
struct Transform { mvp: mat4x4<f32> };
var<push_constant> transform: Transform;
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs_main(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>) -> Out {
    var o: Out; o.pos = transform.mvp * vec4<f32>(pos, 1.0); o.uv = uv; return o;
}
@fragment fn fs_main(i: Out) -> @location(0) vec4<f32> { return textureSample(tex, samp, i.uv); }
"#;

fn compile_shader(stage: naga::ShaderStage, entry: &str) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(SHADER).map_err(|e| e.emit_to_string(SHADER))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::PUSH_CONSTANT,
    )
    .validate(&module)
    .map_err(|e| e.to_string())?;
    let mut options = naga::back::spv::Options::default();
    // Projection is Y-up; the negative-height viewport already flips Y for Vulkan.
    options
        .flags
        .remove(naga::back::spv::WriterFlags::ADJUST_COORDINATE_SPACE);
    naga::back::spv::write_vec(
        &module,
        &info,
        &options,
        Some(&naga::back::spv::PipelineOptions {
            shader_stage: stage,
            entry_point: entry.to_owned(),
        }),
    )
    .map_err(|e| e.to_string())
}

impl Scene {
    /// Creates and synchronously uploads one mesh and RGBA8 UNORM texture.
    /// `queue` must belong to `queue_family` and support graphics and transfer.
    /// `render_pass` subpass zero must use one color and one depth attachment,
    /// with sample count 1. Indices must reference vertices. Texture rows are
    /// tightly packed; no mipmaps are generated.
    ///
    /// # Safety
    /// Vulkan handles must be valid and belong to `device`. The queue must be
    /// externally synchronized, and its family must support the operations used.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn new(
        device: &Device,
        allocator: Arc<Mutex<Allocator>>,
        queue: vk::Queue,
        queue_family: u32,
        render_pass: vk::RenderPass,
        vertices: &[Vertex],
        indices: &[u32],
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self, String> {
        unsafe {
            Self::new_timed(
                device,
                allocator,
                queue,
                queue_family,
                render_pass,
                vertices,
                indices,
                width,
                height,
                rgba,
                None,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn new_timed(
        device: &Device,
        allocator: Arc<Mutex<Allocator>>,
        queue: vk::Queue,
        queue_family: u32,
        render_pass: vk::RenderPass,
        vertices: &[Vertex],
        indices: &[u32],
        width: u32,
        height: u32,
        rgba: &[u8],
        timings: Option<&mut RenderTimings>,
    ) -> Result<Self, String> {
        let pixels = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if vertices.is_empty()
            || indices.is_empty()
            || width == 0
            || height == 0
            || pixels != Some(rgba.len())
            || indices.len() > u32::MAX as usize
            || indices.iter().any(|&i| i as usize >= vertices.len())
        {
            return Err("invalid geometry or RGBA texture dimensions".into());
        }
        let mut s = Self {
            device: device.clone(),
            allocator,
            vertex: vk::Buffer::null(),
            index: vk::Buffer::null(),
            image: vk::Image::null(),
            vertex_memory: None,
            index_memory: None,
            image_memory: None,
            view: vk::ImageView::null(),
            sampler: vk::Sampler::null(),
            descriptor_layout: vk::DescriptorSetLayout::null(),
            descriptor_pool: vk::DescriptorPool::null(),
            descriptor: vk::DescriptorSet::null(),
            pipeline_layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            transparent_pipeline: vk::Pipeline::null(),
            index_count: indices.len() as u32,
        };
        let vb = std::slice::from_raw_parts(
            vertices.as_ptr().cast::<u8>(),
            std::mem::size_of_val(vertices),
        );
        let ib = std::slice::from_raw_parts(
            indices.as_ptr().cast::<u8>(),
            std::mem::size_of_val(indices),
        );
        // Host-visible buffers avoid an additional staging copy; flush even on coherent heaps.
        (s.vertex, s.vertex_memory) = s.buffer(vb, vk::BufferUsageFlags::VERTEX_BUFFER)?;
        (s.index, s.index_memory) = s.buffer(ib, vk::BufferUsageFlags::INDEX_BUFFER)?;
        let (staging, staging_mem) = s.buffer(rgba, vk::BufferUsageFlags::TRANSFER_SRC)?;
        let result = s.create_texture(queue, queue_family, width, height, staging, timings);
        device.destroy_buffer(staging, None);
        s.allocator
            .lock()
            .map_err(|e| e.to_string())?
            .free(staging_mem.expect("allocated staging buffer"))
            .map_err(|e| e.to_string())?;
        result?;
        s.create_pipeline(render_pass)?;
        Ok(s)
    }

    /// Recreate the graphics pipelines for a (possibly new) render pass while
    /// keeping the vertex/index/image buffers. Called on a surface-FORMAT
    /// change; a plain resize reuses the existing pipelines.
    ///
    /// # Safety
    /// `render_pass` must be valid for `device` and the device must be idle.
    pub unsafe fn recreate_pipeline(&mut self, render_pass: vk::RenderPass) -> Result<(), String> {
        self.device
            .destroy_pipeline(self.transparent_pipeline, None);
        self.device.destroy_pipeline(self.pipeline, None);
        self.pipeline = vk::Pipeline::null();
        self.transparent_pipeline = vk::Pipeline::null();
        self.create_pipeline(render_pass)
    }

    unsafe fn buffer(
        &self,
        bytes: &[u8],
        usage: vk::BufferUsageFlags,
    ) -> Result<(vk::Buffer, Option<Allocation>), String> {
        let buffer = self
            .device
            .create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(bytes.len() as u64)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )
            .map_err(|e| e.to_string())?;
        let req = self.device.get_buffer_memory_requirements(buffer);
        let allocation = self
            .allocator
            .lock()
            .map_err(|e| e.to_string())
            .and_then(|mut a| {
                a.allocate(&AllocationCreateDesc {
                    name: "scene buffer",
                    requirements: req,
                    location: MemoryLocation::CpuToGpu,
                    linear: true,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(|e| e.to_string())
            });
        let mut alloc = match allocation {
            Ok(a) => a,
            Err(e) => {
                self.device.destroy_buffer(buffer, None);
                return Err(e);
            }
        };
        let result: Result<(), String> = (|| {
            self.device
                .bind_buffer_memory(buffer, alloc.memory(), alloc.offset())
                .map_err(|e| e.to_string())?;
            alloc
                .mapped_slice_mut()
                .ok_or("buffer allocation is not mapped")?[..bytes.len()]
                .copy_from_slice(bytes);
            if !alloc
                .memory_properties()
                .contains(vk::MemoryPropertyFlags::HOST_COHERENT)
            {
                self.device
                    .flush_mapped_memory_ranges(&[vk::MappedMemoryRange::default()
                        .memory(alloc.memory())
                        .offset(0)
                        .size(vk::WHOLE_SIZE)])
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.device.destroy_buffer(buffer, None);
            self.allocator
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .free(alloc)
                .map_err(|e| e.to_string())?;
            return Err(e);
        }
        Ok((buffer, Some(alloc)))
    }

    unsafe fn create_texture(
        &mut self,
        queue: vk::Queue,
        family: u32,
        width: u32,
        height: u32,
        staging: vk::Buffer,
        mut timings: Option<&mut RenderTimings>,
    ) -> Result<(), String> {
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        self.image = self
            .device
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .extent(extent)
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )
            .map_err(|e| e.to_string())?;
        let req = self.device.get_image_memory_requirements(self.image);
        self.image_memory = Some(
            self.allocator
                .lock()
                .map_err(|e| e.to_string())?
                .allocate(&AllocationCreateDesc {
                    name: "scene texture",
                    requirements: req,
                    location: MemoryLocation::GpuOnly,
                    linear: false,
                    allocation_scheme: AllocationScheme::GpuAllocatorManaged,
                })
                .map_err(|e| e.to_string())?,
        );
        let mem = self.image_memory.as_ref().unwrap();
        self.device
            .bind_image_memory(self.image, mem.memory(), mem.offset())
            .map_err(|e| e.to_string())?;
        let pool = self
            .device
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )
            .map_err(|e| e.to_string())?;
        let result: Result<(), String> = (|| {
            let cmd = self
                .device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(|e| e.to_string())?[0];
            self.device
                .begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| e.to_string())?;
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.image)
                .subresource_range(range)
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            self.device.cmd_copy_buffer_to_image(
                cmd,
                staging,
                self.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            let barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.image)
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ);
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            self.device
                .end_command_buffer(cmd)
                .map_err(|e| e.to_string())?;
            let commands = [cmd];
            let submit = [vk::SubmitInfo::default().command_buffers(&commands)];
            self.device
                .queue_submit(queue, &submit, vk::Fence::null())
                .map_err(|e| e.to_string())?;
            let started = timings
                .as_ref()
                .filter(|timings| timings.enabled())
                .map(|_| std::time::Instant::now());
            let wait_result = self.device.queue_wait_idle(queue);
            if let (Some(timings), Some(started)) = (timings.as_deref_mut(), started) {
                timings.record(Metric::UploadWait, started.elapsed());
            }
            wait_result.map_err(|e| e.to_string())?;
            Ok(())
        })();
        self.device.destroy_command_pool(pool, None);
        result?;
        self.view = self
            .device
            .create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(self.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .level_count(1)
                            .layer_count(1),
                    ),
                None,
            )
            .map_err(|e| e.to_string())?;
        self.sampler = self
            .device
            .create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::REPEAT)
                    .address_mode_v(vk::SamplerAddressMode::REPEAT)
                    .address_mode_w(vk::SamplerAddressMode::REPEAT)
                    .max_lod(0.0),
                None,
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) fn texture_descriptor(&self) -> vk::DescriptorSet {
        self.descriptor
    }

    /// Re-upload RGBA pixels into the existing texture (same dimensions).
    /// Used by the font atlas, which rasterises glyphs after the initial upload.
    ///
    /// # Safety
    /// `queue` must be valid for `device`, and `rgba` must be `width * height * 4` bytes.
    pub unsafe fn update_texture(
        &mut self,
        queue: vk::Queue,
        family: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        unsafe { self.update_texture_timed(queue, family, width, height, rgba, None) }
    }

    pub(crate) unsafe fn update_texture_timed(
        &mut self,
        queue: vk::Queue,
        family: u32,
        width: u32,
        height: u32,
        rgba: &[u8],
        mut timings: Option<&mut RenderTimings>,
    ) -> Result<(), String> {
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        let (staging, staging_mem) = self.buffer(rgba, vk::BufferUsageFlags::TRANSFER_SRC)?;
        let result: Result<(), String> = (|| {
            let pool = self
                .device
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(family)
                        .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                    None,
                )
                .map_err(|e| e.to_string())?;
            let cmd = self
                .device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(|e| e.to_string())?[0];
            self.device
                .begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| e.to_string())?;
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.image)
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::SHADER_READ)
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(extent);
            self.device.cmd_copy_buffer_to_image(
                cmd,
                staging,
                self.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            let barrier = vk::ImageMemoryBarrier::default()
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(self.image)
                .subresource_range(range)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ);
            self.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier],
            );
            self.device
                .end_command_buffer(cmd)
                .map_err(|e| e.to_string())?;
            let commands = [cmd];
            let submit = [vk::SubmitInfo::default().command_buffers(&commands)];
            self.device
                .queue_submit(queue, &submit, vk::Fence::null())
                .map_err(|e| e.to_string())?;
            let started = timings
                .as_ref()
                .filter(|timings| timings.enabled())
                .map(|_| std::time::Instant::now());
            let wait_result = self.device.queue_wait_idle(queue);
            if let (Some(timings), Some(started)) = (timings.as_deref_mut(), started) {
                timings.record(Metric::UploadWait, started.elapsed());
            }
            wait_result.map_err(|e| e.to_string())?;
            self.device.destroy_command_pool(pool, None);
            Ok(())
        })();
        self.device.destroy_buffer(staging, None);
        self.allocator
            .lock()
            .map_err(|e| e.to_string())?
            .free(staging_mem.expect("allocated staging buffer"))
            .map_err(|e| e.to_string())?;
        result
    }

    pub(crate) fn texture_bindings() -> [vk::DescriptorSetLayoutBinding<'static>; 2] {
        [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ]
    }

    unsafe fn create_pipeline(&mut self, render_pass: vk::RenderPass) -> Result<(), String> {
        let bindings = Self::texture_bindings();
        self.descriptor_layout = self
            .device
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
            .map_err(|e| e.to_string())?;
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(1),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(1),
        ];
        self.descriptor_pool = self
            .device
            .create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
            .map_err(|e| e.to_string())?;
        let layouts = [self.descriptor_layout];
        self.descriptor = self
            .device
            .allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptor_pool)
                    .set_layouts(&layouts),
            )
            .map_err(|e| e.to_string())?[0];
        let image = [vk::DescriptorImageInfo::default()
            .image_view(self.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let sampler = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        self.device.update_descriptor_sets(
            &[
                vk::WriteDescriptorSet::default()
                    .dst_set(self.descriptor)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&image),
                vk::WriteDescriptorSet::default()
                    .dst_set(self.descriptor)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&sampler),
            ],
            &[],
        );
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .size(64)];
        self.pipeline_layout = self
            .device
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts)
                    .push_constant_ranges(&push),
                None,
            )
            .map_err(|e| e.to_string())?;
        let vs = compile_shader(naga::ShaderStage::Vertex, "vs_main")?;
        let fs = compile_shader(naga::ShaderStage::Fragment, "fs_main")?;
        let vert = self
            .device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vs), None)
            .map_err(|e| e.to_string())?;
        let frag = match self
            .device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&fs), None)
        {
            Ok(m) => m,
            Err(e) => {
                self.device.destroy_shader_module(vert, None);
                return Err(e.to_string());
            }
        };
        let vn = CString::new("vs_main").unwrap();
        let fn_ = CString::new("fs_main").unwrap();
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert)
                .name(&vn),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag)
                .name(&fn_),
        ];
        let binding = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(std::mem::size_of::<Vertex>() as u32)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let attrs = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(0),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(12),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&binding)
            .vertex_attribute_descriptions(&attrs);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::GREATER_OR_EQUAL);
        let attachment = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachment);
        let dyns = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dyns);
        let info = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.pipeline_layout)
            .render_pass(render_pass)
            .subpass(0)];
        let result = self
            .device
            .create_graphics_pipelines(vk::PipelineCache::null(), &info, None);
        let transparent_depth = depth.depth_write_enable(false);
        let transparent_attachment = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let transparent_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&transparent_attachment);
        let transparent_info = [info[0]
            .depth_stencil_state(&transparent_depth)
            .color_blend_state(&transparent_blend)];
        let transparent_result = if result.is_ok() {
            Some(self.device.create_graphics_pipelines(
                vk::PipelineCache::null(),
                &transparent_info,
                None,
            ))
        } else {
            None
        };
        self.device.destroy_shader_module(frag, None);
        self.device.destroy_shader_module(vert, None);
        self.pipeline = match result {
            Ok(p) => p[0],
            Err((pipelines, e)) => {
                for p in pipelines {
                    self.device.destroy_pipeline(p, None);
                }
                return Err(e.to_string());
            }
        };
        self.transparent_pipeline = match transparent_result.expect("opaque pipeline succeeded") {
            Ok(p) => p[0],
            Err((pipelines, e)) => {
                for p in pipelines {
                    self.device.destroy_pipeline(p, None);
                }
                return Err(e.to_string());
            }
        };
        Ok(())
    }

    /// Records a draw inside an active compatible render pass, subpass zero.
    /// `mvp` is column-major. Caller sets dynamic viewport and scissor first.
    /// # Safety
    /// The command buffer must be recording in the compatible render pass;
    /// all scene resources must remain alive until its GPU execution completes.
    pub unsafe fn draw(&self, cmd: vk::CommandBuffer, mvp: &[[f32; 4]; 4]) {
        self.draw_with_transparency(cmd, mvp, false);
    }

    /// Records a draw using straight-alpha blending when `transparent` is true.
    /// Transparent draws test depth but do not write it; sort them back-to-front.
    ///
    /// # Safety
    /// The command buffer must be recording in a compatible render pass, and all
    /// scene resources must remain alive until GPU execution completes.
    pub unsafe fn draw_with_transparency(
        &self,
        cmd: vk::CommandBuffer,
        mvp: &[[f32; 4]; 4],
        transparent: bool,
    ) {
        let pipeline = if transparent {
            self.transparent_pipeline
        } else {
            self.pipeline
        };
        self.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
        self.device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            self.pipeline_layout,
            0,
            &[self.descriptor],
            &[],
        );
        self.device
            .cmd_bind_vertex_buffers(cmd, 0, &[self.vertex], &[0]);
        self.device
            .cmd_bind_index_buffer(cmd, self.index, 0, vk::IndexType::UINT32);
        let bytes = std::slice::from_raw_parts(mvp.as_ptr().cast::<u8>(), 64);
        self.device.cmd_push_constants(
            cmd,
            self.pipeline_layout,
            vk::ShaderStageFlags::VERTEX,
            0,
            bytes,
        );
        self.device
            .cmd_draw_indexed(cmd, self.index_count, 1, 0, 0, 0);
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        unsafe {
            self.device
                .destroy_pipeline(self.transparent_pipeline, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_pool(self.descriptor_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
            self.device.destroy_sampler(self.sampler, None);
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            self.device.destroy_buffer(self.index, None);
            self.device.destroy_buffer(self.vertex, None);
            let mut allocator = self.allocator.lock().unwrap_or_else(|e| e.into_inner());
            for allocation in [
                &mut self.image_memory,
                &mut self.index_memory,
                &mut self.vertex_memory,
            ] {
                if let Some(a) = allocation.take() {
                    let _ = allocator.free(a);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SHADER, Vertex};

    #[test]
    fn shader_stages_compile() {
        for (stage, entry) in [
            (naga::ShaderStage::Vertex, "vs_main"),
            (naga::ShaderStage::Fragment, "fs_main"),
        ] {
            assert_eq!(super::compile_shader(stage, entry).unwrap()[0], 0x0723_0203);
        }
    }

    #[test]
    fn scene_spirv_does_not_flip_y_before_negative_height_viewport() {
        let spirv = super::compile_shader(naga::ShaderStage::Vertex, "vs_main").unwrap();
        let mut offset = 5;
        while offset < spirv.len() {
            let instruction = spirv[offset];
            let word_count = (instruction >> 16) as usize;
            assert!(word_count > 0 && offset + word_count <= spirv.len());
            // OpFNegate would introduce a second Y flip after the MVP transform.
            assert_ne!(instruction & 0xffff, 127, "unexpected SPIR-V OpFNegate");
            offset += word_count;
        }
        assert_eq!(offset, spirv.len());
    }

    #[test]
    fn vertex_layout_preserves_tmp_uv_at_location_one() {
        let vertex = Vertex {
            pos: [1.0, 2.0, 3.0],
            uv: [0.25, 0.75],
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&vertex as *const Vertex).cast::<u8>(),
                std::mem::size_of::<Vertex>(),
            )
        };
        let mut expected = Vec::new();
        expected.extend_from_slice(&1.0f32.to_ne_bytes());
        expected.extend_from_slice(&2.0f32.to_ne_bytes());
        expected.extend_from_slice(&3.0f32.to_ne_bytes());
        expected.extend_from_slice(&0.25f32.to_ne_bytes());
        expected.extend_from_slice(&0.75f32.to_ne_bytes());

        assert_eq!(std::mem::size_of::<Vertex>(), 20);
        assert_eq!(std::mem::offset_of!(Vertex, pos), 0);
        assert_eq!(std::mem::offset_of!(Vertex, uv), 12);
        assert_eq!(bytes, expected);

        let module = naga::front::wgsl::parse_str(SHADER).unwrap();
        let vertex_stage = module
            .entry_points
            .iter()
            .find(|entry| entry.name == "vs_main")
            .unwrap();
        let uv_input = vertex_stage
            .function
            .arguments
            .iter()
            .find(|argument| {
                matches!(
                    argument.binding,
                    Some(naga::Binding::Location { location: 1, .. })
                )
            })
            .unwrap();
        assert!(matches!(
            module.types[uv_input.ty].inner,
            naga::TypeInner::Vector {
                size: naga::VectorSize::Bi,
                scalar: naga::Scalar {
                    kind: naga::ScalarKind::Float,
                    width: 4
                },
            }
        ));
    }
}
