//! Screen-space solid rectangle overlay.
use ash::vk;

/// Rectangle in physical pixels, measured from the top-left of the swapchain.
/// Color is linear, straight (not premultiplied) RGBA. Rectangles are drawn in slice order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub color: [f32; 4],
}

impl OverlayRect {
    fn constants(self, extent: vk::Extent2D) -> Option<[f32; 8]> {
        if extent.width == 0
            || extent.height == 0
            || self.width <= 0.0
            || self.height <= 0.0
            || ![self.x, self.y, self.width, self.height]
                .iter()
                .chain(self.color.iter())
                .all(|v| v.is_finite())
        {
            return None;
        }
        let values = [
            self.x / extent.width as f32 * 2.0 - 1.0,
            self.y / extent.height as f32 * 2.0 - 1.0,
            self.width / extent.width as f32 * 2.0,
            self.height / extent.height as f32 * 2.0,
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ];
        values.iter().all(|v| v.is_finite()).then_some(values)
    }
}

#[derive(Clone, Copy)]
pub struct OverlayImage {
    pub rect: OverlayRect,
    pub texture: crate::window::SceneHandle,
    pub uv: [f32; 4],
}

const SHADER: &str = r#"
struct Params { rect: vec4f, color: vec4f, uv: vec4f };
var<push_constant> params: Params;
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var tex_sampler: sampler;
struct Output { @builtin(position) position: vec4f, @location(0) color: vec4f, @location(1) uv: vec2f };
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> Output {
    var corners = array<vec2f, 6>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0), vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0));
    var out: Output;
    let p = params.rect.xy + corners[i] * params.rect.zw;
    // Naga's Y adjustment cancels the renderer's negative-height viewport.
    out.position = vec4f(p.x, p.y, 0.0, 1.0);
    out.color = params.color;
    out.uv = mix(params.uv.xy, params.uv.zw, corners[i]);
    return out;
}
@fragment fn fs_main(in: Output) -> @location(0) vec4f { return in.color; }
@fragment fn fs_image(in: Output) -> @location(0) vec4f {
    return in.color * textureSample(tex, tex_sampler, in.uv);
}
"#;

pub(crate) struct Overlay {
    device: ash::Device,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    image_pipeline: vk::Pipeline,
    descriptor_layout: vk::DescriptorSetLayout,
}
impl Overlay {
    pub(crate) unsafe fn new(
        device: &ash::Device,
        render_pass: vk::RenderPass,
    ) -> Result<Self, String> {
        let vs = crate::compile_wgsl(SHADER, naga::ShaderStage::Vertex, "vs_main")?;
        let mut result = Self {
            device: device.clone(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            image_pipeline: vk::Pipeline::null(),
            descriptor_layout: vk::DescriptorSetLayout::null(),
        };
        let bindings = crate::scene::Scene::texture_bindings();
        result.descriptor_layout = device
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
            .map_err(|e| e.to_string())?;
        let layouts = [result.descriptor_layout];
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX)
            .size(48)];
        result.layout = device
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&layouts)
                    .push_constant_ranges(&ranges),
                None,
            )
            .map_err(|e| e.to_string())?;
        let vert = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vs), None)
            .map_err(|e| e.to_string())?;
        let make_pipeline = |entry: &std::ffi::CStr| -> Result<vk::Pipeline, String> {
            let fs =
                crate::compile_wgsl(SHADER, naga::ShaderStage::Fragment, entry.to_str().unwrap())?;
            let frag = device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&fs), None)
                .map_err(|e| e.to_string())?;
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(vert)
                    .name(c"vs_main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(frag)
                    .name(entry),
            ];
            let vertex = vk::PipelineVertexInputStateCreateInfo::default();
            let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .line_width(1.0);
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(false)
                .depth_write_enable(false);
            let attachments = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
            let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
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
                .layout(result.layout)
                .render_pass(render_pass)
                .subpass(0)];
            let pipeline = device.create_graphics_pipelines(vk::PipelineCache::null(), &info, None);
            device.destroy_shader_module(frag, None);
            match pipeline {
                Ok(p) => Ok(p[0]),
                Err((ps, e)) => {
                    for p in ps {
                        device.destroy_pipeline(p, None);
                    }
                    Err(e.to_string())
                }
            }
        };
        let solid = make_pipeline(c"fs_main");
        let image = if solid.is_ok() {
            Some(make_pipeline(c"fs_image"))
        } else {
            None
        };
        device.destroy_shader_module(vert, None);
        result.pipeline = solid?;
        result.image_pipeline = image.expect("solid pipeline compiled")?;
        Ok(result)
    }
    pub(crate) unsafe fn draw(
        &self,
        command: vk::CommandBuffer,
        extent: vk::Extent2D,
        rects: &[OverlayRect],
    ) {
        self.device
            .cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
        for rect in rects {
            self.draw_rect(command, extent, *rect, [0.0; 4]);
        }
    }

    pub(crate) unsafe fn draw_images(
        &self,
        command: vk::CommandBuffer,
        extent: vk::Extent2D,
        images: &[OverlayImage],
        descriptor: impl Fn(crate::window::SceneHandle) -> vk::DescriptorSet,
    ) {
        self.device.cmd_bind_pipeline(
            command,
            vk::PipelineBindPoint::GRAPHICS,
            self.image_pipeline,
        );
        let mut last = vk::DescriptorSet::null();
        for image in images {
            let set = descriptor(image.texture);
            if last != set {
                self.device.cmd_bind_descriptor_sets(
                    command,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.layout,
                    0,
                    &[set],
                    &[],
                );
                last = set;
            }
            self.draw_rect(command, extent, image.rect, image.uv);
        }
    }

    unsafe fn draw_rect(
        &self,
        command: vk::CommandBuffer,
        extent: vk::Extent2D,
        rect: OverlayRect,
        uv: [f32; 4],
    ) {
        if let Some(base) = rect.constants(extent) {
            let mut values = [0.0; 12];
            values[..8].copy_from_slice(&base);
            values[8..].copy_from_slice(&uv);
            let bytes = std::slice::from_raw_parts(
                values.as_ptr().cast::<u8>(),
                std::mem::size_of_val(&values),
            );
            self.device.cmd_push_constants(
                command,
                self.layout,
                vk::ShaderStageFlags::VERTEX,
                0,
                bytes,
            );
            self.device.cmd_draw(command, 6, 1, 0, 0);
        }
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline(self.image_pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shader_compiles_for_both_stages() {
        for (stage, entry) in [
            (naga::ShaderStage::Vertex, "vs_main"),
            (naga::ShaderStage::Fragment, "fs_main"),
            (naga::ShaderStage::Fragment, "fs_image"),
        ] {
            assert_eq!(
                crate::compile_wgsl(SHADER, stage, entry).unwrap()[0],
                0x0723_0203
            );
        }
    }
    #[test]
    fn shader_and_negative_viewport_preserve_top_left_pixel_coordinates() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap();
        let vertex = &module
            .entry_points
            .iter()
            .find(|entry| entry.name == "vs_main")
            .unwrap()
            .function;
        let position = vertex
            .body
            .iter()
            .find_map(|statement| {
                let naga::Statement::Store { pointer, value } = *statement else {
                    return None;
                };
                let naga::Expression::AccessIndex { base, index: 0 } = vertex.expressions[pointer]
                else {
                    return None;
                };
                matches!(vertex.expressions[base], naga::Expression::LocalVariable(_))
                    .then_some(value)
            })
            .expect("vertex shader writes out.position");
        let naga::Expression::Compose { ref components, .. } = vertex.expressions[position] else {
            panic!("position must be a vec4");
        };
        fn coordinate(
            function: &naga::Function,
            expression: naga::Handle<naga::Expression>,
            p: [f32; 2],
        ) -> f32 {
            match function.expressions[expression] {
                naga::Expression::AccessIndex { index, .. } => p[index as usize],
                naga::Expression::Unary {
                    op: naga::UnaryOperator::Negate,
                    expr,
                } => -coordinate(function, expr, p),
                ref other => panic!("unexpected coordinate expression: {other:?}"),
            }
        }
        let options = naga::back::spv::Options::default();
        assert!(
            options
                .flags
                .contains(naga::back::spv::WriterFlags::ADJUST_COORDINATE_SPACE)
        );
        let extent = vk::Extent2D {
            width: 200,
            height: 100,
        };
        let rect = OverlayRect {
            x: 17.0,
            y: 11.0,
            width: 83.0,
            height: 37.0,
            color: [1.0; 4],
        };
        let constants = rect.constants(extent).unwrap();
        for corner in [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
            let p = [
                constants[0] + corner[0] * constants[2],
                constants[1] + corner[1] * constants[3],
            ];
            let shader_x = coordinate(vertex, components[0], p);
            let shader_y = coordinate(vertex, components[1], p);
            let spirv_y = -shader_y;
            let screen = [
                (shader_x + 1.0) * extent.width as f32 * 0.5,
                extent.height as f32 - (spirv_y + 1.0) * extent.height as f32 * 0.5,
            ];
            let expected = [
                rect.x + corner[0] * rect.width,
                rect.y + corner[1] * rect.height,
            ];
            for axis in 0..2 {
                assert!(
                    (screen[axis] - expected[axis]).abs() < 0.0001,
                    "{screen:?} != {expected:?}"
                );
            }
        }
    }

    #[test]
    fn pixel_coordinates_and_invalid_rectangles() {
        let extent = vk::Extent2D {
            width: 200,
            height: 100,
        };
        let rect = OverlayRect {
            x: 50.0,
            y: 25.0,
            width: 100.0,
            height: 50.0,
            color: [1.0, 0.5, 0.0, 0.25],
        };
        assert_eq!(
            rect.constants(extent),
            Some([-0.5, -0.5, 1.0, 1.0, 1.0, 0.5, 0.0, 0.25])
        );
        assert!(
            (OverlayRect { width: 0.0, ..rect })
                .constants(extent)
                .is_none()
        );
        assert!(
            (OverlayRect {
                x: f32::NAN,
                ..rect
            })
            .constants(extent)
            .is_none()
        );
        assert!(rect.constants(vk::Extent2D::default()).is_none());
    }
}
