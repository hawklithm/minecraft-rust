//! C3-2 rendering pipeline: graphics pipeline + SPIR-V shaders.
//! Ported from Pomme's `renderer/pipelines/chunk.rs` + `shaders/chunk.vert/frag`,
//! but simplified: a single vertex shader (position + UV + light) + fragment
//! shader (texture sample + light tint). Shaders are written in WGSL and
//! compiled to SPIR-V at runtime via `naga` (pure-Rust WGSL→SPIR-V, no external
//! glslangValidator binary needed, no CMake).
//!
//! The block face vertex layout mirrors Pomme's `chunk.vert` (locations 0-5),
//! with the packing taken from Pomme `renderer/chunk/packing_consts.rs`:
//!   location 0: vec2  pos_xy     (section-local x,z, unorm (local+4)/24)
//!   location 1: f32   pos_z      (section-local y, unorm (local+4)/24)
//!   location 2: u32   uv         (sprite-local UV, 12+12 bits; sky light in bits 24..31)
//!   location 3: u32   sprite     (low 13 bits sprite id, top 3 bits face code)
//!   location 4: vec4  light_tint (RGB light tint + AO/face shade)
//!   location 5: ivec3 origin     (section block origin; per-vertex here, C3-4 may instance it)
//!
//! Camera is a UBO at group(0) binding(2) — naga's WGSL front-end does not
//! support `@push_constant`, unlike Pomme's GLSL push-constant path:
//!   camera_block : ivec3  (block origin of the camera's section)
//!   camera_pos   : vec4   (camera eye offset in block units, w = far)
//!   view_proj    : mat4   (view-projection matrix)
//!
//! The atlas is a fixed 16x16 grid of sprites (C3-3 generates it). The vertex
//! shader resolves sprite id -> atlas cell, so the fragment shader needs no
//! sprite-rect SSBO (a bounded simplification of Pomme's `atlas_sprite.glsl`).
//!
//! Acceptance: a headless test compiles the WGSL to SPIR-V (CPU), and a second
//! test creates the shader modules + pipeline on a real Vulkan device (RTX 2060
//! SUPER). C3-4 wires the present loop + draw calls to actually render chunk
//! world data to the screen.

use naga::back::spv::{Options, PipelineOptions};
use naga::valid::Validator;
use pyronyx::vk;

/// Block-face vertex data (packed per Pomme's `chunk.vert`).
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct BlockVertex {
    pub pos_xy: [f32; 2],
    pub pos_z: f32,
    pub uv: u32,
    pub sprite: u32,
    pub light_tint: [f32; 4],
    pub origin: [i32; 3],
}

// ── Vertex packing: single source of truth for C3-3's mesher ───────────────
// Evidence: Pomme `renderer/chunk/packing_consts.rs` (included by mesher.rs
// and by build.rs, which generates packing.glsl for the vertex shaders).
// The WGSL constants above must stay in sync with these.
/// Section-local coords (block 0..16 plus model overhang) map into
/// `[-POS_BIAS, POS_RANGE - POS_BIAS]`. 16/24*65535 = 43690 is an exact
/// integer number of u16 steps, so the same world position encodes
/// identically in adjacent sections (no seams).
pub const POS_RANGE: f32 = 24.0;
pub const POS_BIAS: f32 = 4.0;
/// Sprite-local terrain UV: one sprite spans 0..=4095, 12 bits per axis.
pub const TERRAIN_UV_FIXED_SCALE: f32 = 4095.0;
pub const TERRAIN_UV_BITS: u32 = 12;
/// Low 13 bits of `sprite` hold the sprite id; the 3 above hold the face code.
pub const SPRITE_BITS: u32 = 13;
/// C3-3's procedural atlas is a fixed 16x16 grid of sprites.
// E124: 图集从 16x16（256 tile）扩到 64x64（4096 tile）—— 255 个 tile 装不下
// 1286 个方块，之前的"后面的方块全成了缺失贴图"。sprite 字段 13 位放得下 4096。
pub const ATLAS_GRID: u32 = 64;

/// Pomme `quantize_coord`: encode a section-local coordinate as unorm.
pub fn quantize_coord(local: f32) -> f32 {
    ((local + POS_BIAS) / POS_RANGE).clamp(0.0, 1.0)
}

/// Pomme `pack_sprite_uv`: 12-bit fixed-point sprite-local UV axis.
pub fn pack_sprite_uv(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * TERRAIN_UV_FIXED_SCALE + 0.5) as u32
}

/// Pack the two UV axes into the vertex `uv` field (u low, v at bit 12).
pub fn pack_uv(u: f32, v: f32) -> u32 {
    pack_sprite_uv(u) | (pack_sprite_uv(v) << TERRAIN_UV_BITS)
}

const VERTEX_SRC: &str = r#"
struct Camera {
    camera_block: vec3<i32>,
    camera_pos: vec4<f32>,
    view_proj: mat4x4<f32>,
};
@group(0) @binding(2) var<uniform> camera: Camera;

// Pomme renderer/chunk/packing_consts.rs (single source of truth for the
// mesher + shader): POS_RANGE=24.0, POS_BIAS=4.0, TERRAIN_UV_BITS=12,
// SPRITE_BITS=13. C3-3's mesher must emit vertices with exactly this encoding.
const POS_RANGE: f32 = 24.0;
const POS_BIAS: f32 = 4.0;
const ATLAS_GRID: f32 = 64.0;

struct VertexIn {
    @location(0) pos_xy: vec2<f32>,
    @location(1) pos_z: f32,
    @location(2) uv: u32,
    @location(3) sprite: u32,
    @location(4) light_tint: vec4<f32>,
    @location(5) origin: vec3<i32>,
};

struct VertexOut {
    @location(0) atlas_uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs(input: VertexIn) -> VertexOut {
    var out: VertexOut;
    let local = vec3<f32>(input.pos_xy.x, input.pos_z, input.pos_xy.y) * POS_RANGE - POS_BIAS;
    // Pomme chunk.vert: rel = (origin - camera_block) - camera_pos + local
    let rel = vec3<f32>(input.origin) - vec3<f32>(camera.camera_block)
            - vec3<f32>(camera.camera_pos.x, camera.camera_pos.y, camera.camera_pos.z) + local;
    out.clip = camera.view_proj * vec4<f32>(rel, 1.0);
    // 12 bits per axis (0..4095); bits 24..31 hold sky light in Pomme, which
    // we carry separately in light_tint instead.
    //
    // E126 修正：`pipeline::pack_uv(u, v)` 把 **u 放在低 12 位**、v 放在高 12 位
    // （`pack_sprite_uv(u) | (pack_sprite_uv(v) << 12)`）。这里原来写反了
    // （x 取高位、y 取低位），等于把 UV 转置。整块方块的 UV 只有 0/1，
    // 转置后看不出来；一旦引入 model 的**子矩形 UV**（台阶侧面 `[0,8,16,16]`、
    // 火把 `[7,6,9,16]`），采样点就会跑到贴图外 —— 表现是火把被渲染成红色
    // （采到图集里别的方块）。
    let sprite_uv = vec2<f32>(f32(input.uv & 4095u), f32((input.uv >> 12u) & 4095u)) / 4095.0;
    let sprite = input.sprite & 8191u;
    let cell = vec2<f32>(f32(sprite % 64u), f32(sprite / 64u));
    out.atlas_uv = (cell + sprite_uv) / ATLAS_GRID;
    out.color = input.light_tint.xyz;
    return out;
}
"#;

const FRAGMENT_SRC: &str = r#"
struct VertexOut {
    @location(0) atlas_uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @builtin(position) clip: vec4<f32>,
};

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@fragment
fn fs(input: VertexOut) -> @location(0) vec4<f32> {
    let color = textureSample(atlas_tex, atlas_sampler, input.atlas_uv);
    if (color.a < 0.5) {
        discard;
    }
    return vec4<f32>(color.rgb * input.color, color.a);
}
"#;

/// E124：透明 pass 的片段着色器 —— 不丢弃半透明像素，把贴图 alpha 作为
/// 不透明度交给固定功能混合（`SrcAlpha / OneMinusSrcAlpha`）。
/// 水贴图 alpha = 180/255 ≈ 0.71，和前一张图"不透明水面"相比能看到水下地形。
const FRAGMENT_SRC_BLEND: &str = r#"
struct VertexOut {
    @location(0) atlas_uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @builtin(position) clip: vec4<f32>,
};

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@fragment
fn fs(input: VertexOut) -> @location(0) vec4<f32> {
    let color = textureSample(atlas_tex, atlas_sampler, input.atlas_uv);
    // 贴图里 alpha 极低（<0.05）的像素仍按丢弃处理，避免全透明面写深度/混合。
    if (color.a < 0.05) {
        discard;
    }
    return vec4<f32>(color.rgb * input.color, color.a);
}
"#;

const OUTLINE_VERTEX_SRC: &str = r#"
struct Camera {
    camera_block: vec3<i32>,
    camera_pos: vec4<f32>,
    view_proj: mat4x4<f32>,
};
@group(0) @binding(2) var<uniform> camera: Camera;

struct VertexIn {
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
    @location(2) origin: vec3<i32>,
    @location(3) corner: u32,
    @location(4) screen_size: vec2<f32>,
    @location(5) line_width: f32,
};
struct VertexOut { @builtin(position) position: vec4<f32> };

@vertex
fn vs(input: VertexIn) -> VertexOut {
    var out: VertexOut;
    let block_delta = vec3<f32>(input.origin - camera.camera_block) - camera.camera_pos.xyz;
    let shrink = 1.0 - (1.0 / 256.0);
    var clip_start = camera.view_proj * vec4<f32>((block_delta + input.start) * shrink, 1.0);
    var clip_end = camera.view_proj * vec4<f32>((block_delta + input.end) * shrink, 1.0);
    // Clip in homogeneous coordinates before dividing by w, so a selected
    // segment crossing the camera near plane cannot produce NaN offsets.
    let start_near = clip_start.z;
    let end_near = clip_end.z;
    if start_near < 0.0 && end_near < 0.0 {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    if start_near < 0.0 {
        clip_start = mix(clip_start, clip_end, start_near / (start_near - end_near));
    } else if end_near < 0.0 {
        clip_end = mix(clip_end, clip_start, end_near / (end_near - start_near));
    }
    let epsilon = 0.00001;
    if clip_start.w < epsilon && clip_end.w < epsilon {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    if clip_start.w < epsilon {
        clip_start = mix(clip_start, clip_end, (epsilon - clip_start.w) / (clip_end.w - clip_start.w));
    } else if clip_end.w < epsilon {
        clip_end = mix(clip_end, clip_start, (epsilon - clip_end.w) / (clip_start.w - clip_end.w));
    }
    let ndc_start = clip_start.xy / clip_start.w;
    let ndc_end = clip_end.xy / clip_end.w;
    let screen_delta = (ndc_end - ndc_start) * input.screen_size;
    var direction = vec2<f32>(1.0, 0.0);
    if length(screen_delta) > 0.00001 {
        direction = normalize(screen_delta);
    }
    var offset = vec2<f32>(-direction.y, direction.x) * input.line_width / input.screen_size;
    if offset.x < 0.0 {
        offset = -offset;
    }
    let endpoint = select(clip_start, clip_end, input.corner == 1u || input.corner == 2u);
    let side = select(1.0, -1.0, input.corner == 2u || input.corner == 3u);
    let expanded_ndc = endpoint.xy / endpoint.w + offset * side;
    out.position = vec4<f32>(expanded_ndc * endpoint.w, endpoint.z, endpoint.w);
    return out;
}
"#;

const OUTLINE_FRAGMENT_SRC: &str = r#"
@fragment
fn fs() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 102.0 / 255.0);
}
"#;

/// Compiled SPIR-V shader modules + graphics pipeline for block faces.
pub struct BlockPipeline {
    pub vertex_module: vk::ShaderModule,
    pub fragment_module: vk::ShaderModule,
    pub pipeline: vk::Pipeline,
    pub pipeline_layout: vk::PipelineLayout,
    /// Set layout for the single descriptor set (binding 0 atlas image,
    /// 1 sampler, 2 camera UBO). C3-4 needs it to allocate a descriptor set.
    pub descriptor_set_layout: vk::DescriptorSetLayout,
    pub render_pass: vk::RenderPass,
}

/// Depth-tested Native-style block selection lines, sharing the block camera UBO layout.
pub struct OutlinePipeline {
    pub vertex_module: vk::ShaderModule,
    pub fragment_module: vk::ShaderModule,
    pub pipeline: vk::Pipeline,
    pub pipeline_layout: vk::PipelineLayout,
}

impl OutlinePipeline {
    pub fn new(
        device: &vk::Device,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
        descriptor_set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, vk::Error> {
        let vert = compile_wgsl_to_spv(OUTLINE_VERTEX_SRC, naga::ShaderStage::Vertex, "vs")?;
        let frag = compile_wgsl_to_spv(OUTLINE_FRAGMENT_SRC, naga::ShaderStage::Fragment, "fs")?;
        let vertex_module = create_shader_module(device, &vert)?;
        let fragment_module = match create_shader_module(device, &frag) {
            Ok(module) => module,
            Err(error) => {
                unsafe { device.destroy_shader_module(vertex_module, None) };
                return Err(error);
            }
        };
        let set_layouts = [descriptor_set_layout];
        let pipeline_layout = match device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo {
                set_layout_count: 1,
                set_layouts: set_layouts.as_ptr(),
                ..Default::default()
            },
            None,
        ) {
            Ok(layout) => layout,
            Err(error) => {
                unsafe {
                    device.destroy_shader_module(fragment_module, None);
                    device.destroy_shader_module(vertex_module, None);
                }
                return Err(error);
            }
        };
        let stages = [
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::Vertex,
                module: vertex_module,
                name: b"vs\0".as_ptr().cast(),
                ..Default::default()
            },
            vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::Fragment,
                module: fragment_module,
                name: b"fs\0".as_ptr().cast(),
                ..Default::default()
            },
        ];
        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: std::mem::size_of::<crate::renderer::selection_outline::OutlineVertex>() as u32,
            input_rate: vk::VertexInputRate::Vertex,
        }];
        let attrs = [
            vk::VertexInputAttributeDescription {
                location: 0, binding: 0, format: vk::Format::R32G32B32Sfloat,
                offset: 0, ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 1, binding: 0, format: vk::Format::R32G32B32Sfloat,
                offset: 12, ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 2, binding: 0, format: vk::Format::R32G32B32Sint,
                offset: 24, ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 3, binding: 0, format: vk::Format::R32Uint,
                offset: 36, ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 4, binding: 0, format: vk::Format::R32G32Sfloat,
                offset: 40, ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 5, binding: 0, format: vk::Format::R32Sfloat,
                offset: 48, ..Default::default()
            },
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: bindings.len() as u32,
            vertex_binding_descriptions: bindings.as_ptr(),
            vertex_attribute_description_count: attrs.len() as u32,
            vertex_attribute_descriptions: attrs.as_ptr(),
            ..Default::default()
        };
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TriangleList,
            ..Default::default()
        };
        let viewport = vk::Viewport {
            x: 0.0, y: 0.0, width: width as f32, height: height as f32,
            min_depth: 0.0, max_depth: 1.0,
        };
        let scissor = vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D { width, height },
        };
        let viewport_state = vk::PipelineViewportStateCreateInfo {
            viewport_count: 1, viewports: &viewport,
            scissor_count: 1, scissors: &scissor,
            ..Default::default()
        };
        let rasterization = vk::PipelineRasterizationStateCreateInfo {
            depth_clamp_enable: vk::FALSE,
            rasterizer_discard_enable: vk::FALSE,
            polygon_mode: vk::PolygonMode::Fill,
            line_width: 1.0,
            cull_mode: vk::CullModeFlags::None,
            front_face: vk::FrontFace::CounterClockwise,
            ..Default::default()
        };
        let multisample = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SampleCountFlags::Type1,
            ..Default::default()
        };
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::TRUE,
            depth_write_enable: vk::FALSE,
            depth_compare_op: vk::CompareOp::LessOrEqual,
            depth_bounds_test_enable: vk::FALSE,
            stencil_test_enable: vk::FALSE,
            ..Default::default()
        };
        let blend = vk::PipelineColorBlendAttachmentState {
            blend_enable: vk::TRUE,
            src_color_blend_factor: vk::BlendFactor::SrcAlpha,
            dst_color_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            color_blend_op: vk::BlendOp::Add,
            src_alpha_blend_factor: vk::BlendFactor::One,
            dst_alpha_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            alpha_blend_op: vk::BlendOp::Add,
            color_write_mask: vk::ColorComponentFlags::R | vk::ColorComponentFlags::G
                | vk::ColorComponentFlags::B | vk::ColorComponentFlags::A,
        };
        let blends = [blend];
        let color_blend = vk::PipelineColorBlendStateCreateInfo {
            logic_op: vk::LogicOp::Copy,
            attachment_count: blends.len() as u32,
            attachments: blends.as_ptr(),
            ..Default::default()
        };
        let create = vk::GraphicsPipelineCreateInfo {
            stage_count: stages.len() as u32,
            stages: stages.as_ptr(),
            vertex_input_state: &vertex_input,
            input_assembly_state: &input_assembly,
            viewport_state: &viewport_state,
            rasterization_state: &rasterization,
            multisample_state: &multisample,
            depth_stencil_state: &depth_stencil,
            color_blend_state: &color_blend,
            layout: pipeline_layout,
            render_pass,
            subpass: 0,
            base_pipeline_index: -1,
            base_pipeline_handle: vk::Pipeline::null(),
            ..Default::default()
        };
        let mut pipelines = [vk::Pipeline::null()];
        if let Err(error) = device.create_graphics_pipelines(
            vk::PipelineCache::null(), &[create], None, &mut pipelines,
        ) {
            unsafe {
                device.destroy_pipeline_layout(pipeline_layout, None);
                device.destroy_shader_module(fragment_module, None);
                device.destroy_shader_module(vertex_module, None);
            }
            return Err(error);
        }
        Ok(Self { vertex_module, fragment_module, pipeline: pipelines[0], pipeline_layout })
    }

    pub fn destroy(&mut self, device: &vk::Device) {
        unsafe {
            if self.pipeline != vk::Pipeline::null() {
                device.destroy_pipeline(self.pipeline, None);
                self.pipeline = vk::Pipeline::null();
            }
            if self.pipeline_layout != vk::PipelineLayout::null() {
                device.destroy_pipeline_layout(self.pipeline_layout, None);
                self.pipeline_layout = vk::PipelineLayout::null();
            }
            if self.vertex_module != vk::ShaderModule::null() {
                device.destroy_shader_module(self.vertex_module, None);
                self.vertex_module = vk::ShaderModule::null();
            }
            if self.fragment_module != vk::ShaderModule::null() {
                device.destroy_shader_module(self.fragment_module, None);
                self.fragment_module = vk::ShaderModule::null();
            }
        }
    }
}

impl BlockPipeline {
    /// Create the block rendering pipeline on `device` for `render_pass` at
    /// `width × height` (the swapchain extent). Mirrors Pomme's chunk-pipeline
    /// creation path (shader modules + vertex-input + input-assembly +
    /// viewport + rasterization + multisample + depth-stencil + color-blend +
    /// pipeline-layout).
    pub fn new(
        device: &vk::Device,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
    ) -> Result<Self, vk::Error> {
        Self::build(device, render_pass, width, height, false)
    }

    /// E124：流体用的透明管线（保留 alpha、开混合、关深度写）。
    pub fn new_translucent(
        device: &vk::Device,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
    ) -> Result<Self, vk::Error> {
        Self::build(device, render_pass, width, height, true)
    }

    fn build(
        device: &vk::Device,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
        translucent: bool,
    ) -> Result<Self, vk::Error> {
        let vert = compile_wgsl_to_spv(VERTEX_SRC, naga::ShaderStage::Vertex, "vs")?;
        let frag = compile_wgsl_to_spv(
            if translucent { FRAGMENT_SRC_BLEND } else { FRAGMENT_SRC },
            naga::ShaderStage::Fragment,
            "fs",
        )?;

        let vert_module = create_shader_module(device, &vert)?;
        let frag_module = create_shader_module(device, &frag)?;

        let vert_stage = vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::Vertex,
            module: vert_module,
            name: b"vs\0".as_ptr().cast(),
            ..Default::default()
        };
        let frag_stage = vk::PipelineShaderStageCreateInfo {
            stage: vk::ShaderStageFlags::Fragment,
            module: frag_module,
            name: b"fs\0".as_ptr().cast(),
            ..Default::default()
        };
        let stages = [vert_stage, frag_stage];

        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: std::mem::size_of::<BlockVertex>() as u32,
            input_rate: vk::VertexInputRate::Vertex,
        }];
        let attrs = [
            vk::VertexInputAttributeDescription {
                location: 0,
                binding: 0,
                format: vk::Format::R32G32Sfloat,
                offset: 0,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 1,
                binding: 0,
                format: vk::Format::R32Sfloat,
                offset: 8,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 2,
                binding: 0,
                format: vk::Format::R32Uint,
                offset: 12,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 3,
                binding: 0,
                format: vk::Format::R32Uint,
                offset: 16,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 4,
                binding: 0,
                format: vk::Format::R32G32B32A32Sfloat,
                offset: 20,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 5,
                binding: 0,
                format: vk::Format::R32G32B32Sint,
                offset: 36,
                ..Default::default()
            },
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: bindings.len() as u32,
            vertex_binding_descriptions: bindings.as_ptr(),
            vertex_attribute_description_count: attrs.len() as u32,
            vertex_attribute_descriptions: attrs.as_ptr(),
            ..Default::default()
        };

        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PrimitiveTopology::TriangleList,
            ..Default::default()
        };

        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let scissor = vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: vk::Extent2D { width, height },
        };
        let viewport_state = vk::PipelineViewportStateCreateInfo {
            viewport_count: 1,
            viewports: &viewport,
            scissor_count: 1,
            scissors: &scissor,
            ..Default::default()
        };

        let rasterization = vk::PipelineRasterizationStateCreateInfo {
            depth_clamp_enable: vk::FALSE,
            rasterizer_discard_enable: vk::FALSE,
            polygon_mode: vk::PolygonMode::Fill,
            line_width: 1.0,
            cull_mode: if std::env::var("MC_NO_CULL").is_ok() {
                vk::CullModeFlags::None
            } else {
                vk::CullModeFlags::Back
            },
            // E123: 保持 CCW。之前 `perspective_vk` 多了一次 Y 取反，把图像镜像
            // 了 → 屏幕空间绕序整体反向 → 外向面全被判成背面剔掉（"垂直向下看
            // 地面消失/发黑"就是这个），而截图读回的行翻转又把镜像掩盖了。
            // 现在投影是 +Y 向上、绕序保持 CCW，两者自洽。
            // `MC_NO_CULL=1` 可关掉剔除做对照（诊断用）。
            front_face: vk::FrontFace::CounterClockwise,
            ..Default::default()
        };

        let multisample = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SampleCountFlags::Type1,
            ..Default::default()
        };

        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::TRUE,
            // 透明的流体不写深度：否则同一层水的前后片会互相裁剪。
            depth_write_enable: if translucent { vk::FALSE } else { vk::TRUE },
            depth_compare_op: vk::CompareOp::Less,
            depth_bounds_test_enable: vk::FALSE,
            stencil_test_enable: vk::FALSE,
            ..Default::default()
        };

        // `Default` leaves color_write_mask EMPTY (0) — nothing would ever be
        // written to the color attachment. Found while wiring C3-4's first
        // real draw: the pipeline was created fine but every frame stayed at
        // the clear colour. Vanilla/Pomme write all four channels.
        let color_blend = vk::PipelineColorBlendAttachmentState {
            color_write_mask: vk::ColorComponentFlags::R
                | vk::ColorComponentFlags::G
                | vk::ColorComponentFlags::B
                | vk::ColorComponentFlags::A,
            // E124：流体开 alpha 混合（普通方块保持关闭，写入即覆盖）。
            blend_enable: if translucent { vk::TRUE } else { vk::FALSE },
            src_color_blend_factor: vk::BlendFactor::SrcAlpha,
            dst_color_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            color_blend_op: vk::BlendOp::Add,
            src_alpha_blend_factor: vk::BlendFactor::One,
            dst_alpha_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            alpha_blend_op: vk::BlendOp::Add,
        };
        let attachments = [color_blend];
        let color_blend_state = vk::PipelineColorBlendStateCreateInfo {
            logic_op: vk::LogicOp::Copy,
            attachment_count: attachments.len() as u32,
            attachments: attachments.as_ptr(),
            ..Default::default()
        };

        let (pipeline_layout, descriptor_set_layout) = create_pipeline_layout(device)?;
        let create_info = vk::GraphicsPipelineCreateInfo {
            stage_count: stages.len() as u32,
            stages: stages.as_ptr(),
            vertex_input_state: &vertex_input,
            input_assembly_state: &input_assembly,
            viewport_state: &viewport_state,
            rasterization_state: &rasterization,
            multisample_state: &multisample,
            depth_stencil_state: &depth_stencil,
            color_blend_state: &color_blend_state,
            layout: pipeline_layout,
            render_pass,
            subpass: 0,
            base_pipeline_index: -1,
            base_pipeline_handle: vk::Pipeline::null(),
            ..Default::default()
        };
        let mut pipelines = [vk::Pipeline::null()];
        device.create_graphics_pipelines(
            vk::PipelineCache::null(),
            &[create_info],
            None,
            &mut pipelines,
        )?;
        let pipeline = pipelines[0];

        Ok(BlockPipeline {
            vertex_module: vert_module,
            fragment_module: frag_module,
            pipeline,
            pipeline_layout,
            descriptor_set_layout,
            render_pass,
        })
    }
}

/// Create a shader module from SPIR-V words (u32 array).
pub(crate) fn create_shader_module(device: &vk::Device, code: &[u32]) -> Result<vk::ShaderModule, vk::Error> {
    device.create_shader_module(
        &vk::ShaderModuleCreateInfo {
            code_size: code.len() * 4,
            code: code.as_ptr(),
            ..Default::default()
        },
        None,
    )
}

/// Pipeline layout: one descriptor set (atlas texture + sampler + camera
/// uniform buffer) — camera is a UBO at group(0) binding(2), no push
/// constants (naga's WGSL front-end does not support @push_constant).
fn create_pipeline_layout(
    device: &vk::Device,
) -> Result<(vk::PipelineLayout, vk::DescriptorSetLayout), vk::Error> {
    let bindings = [
        vk::DescriptorSetLayoutBinding {
            binding: 0,
            descriptor_type: vk::DescriptorType::SampledImage,
            descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::Fragment,
            immutable_samplers: std::ptr::null(),
            ..Default::default()
        },
        vk::DescriptorSetLayoutBinding {
            binding: 1,
            descriptor_type: vk::DescriptorType::Sampler,
            descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::Fragment,
            immutable_samplers: std::ptr::null(),
            ..Default::default()
        },
        vk::DescriptorSetLayoutBinding {
            binding: 2,
            descriptor_type: vk::DescriptorType::UniformBuffer,
            descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::Vertex,
            immutable_samplers: std::ptr::null(),
            ..Default::default()
        },
    ];
    let set_layout = device.create_descriptor_set_layout(
        &vk::DescriptorSetLayoutCreateInfo {
            binding_count: bindings.len() as u32,
            bindings: bindings.as_ptr(),
            ..Default::default()
        },
        None,
    )?;
    let set_layouts = [set_layout];
    let layout = device.create_pipeline_layout(
        &vk::PipelineLayoutCreateInfo {
            set_layout_count: 1,
            set_layouts: set_layouts.as_ptr(),
            push_constant_range_count: 0,
            push_constant_ranges: std::ptr::null(),
            ..Default::default()
        },
        None,
    )?;
    Ok((layout, set_layout))
}

/// Compile a WGSL source to SPIR-V words using `naga` (pure-Rust WGSL→SPIR-V,
/// no external glslangValidator binary, no CMake).
pub(crate) fn compile_wgsl_to_spv(
    source: &str,
    stage: naga::ShaderStage,
    entry_point: &str,
) -> Result<Vec<u32>, vk::Error> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| {
        eprintln!("WGSL parse error: {e}");
        vk::Error::Incomplete
    })?;
    let info = Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .map_err(|e| {
            eprintln!("WGSL validate error: {e}");
            vk::Error::Incomplete
        })?;
    let options = Options::default();
    let pipeline_options = PipelineOptions {
        shader_stage: stage,
        entry_point: entry_point.to_string(),
    };
    naga::back::spv::write_vec(&module, &info, &options, Some(&pipeline_options)).map_err(|e| {
        eprintln!("SPIR-V write error: {e}");
        vk::Error::Incomplete
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::rhi;

    /// Evidence pin: the Rust-side packing constants (consumed by C3-3's
    /// mesher) and the WGSL constants must not drift apart. Values come from
    /// Pomme `renderer/chunk/packing_consts.rs` / `chunk.vert`.
    #[test]
    fn wgsl_packing_constants_match_pomme_evidence() {
        assert_eq!(POS_RANGE, 24.0);
        assert_eq!(POS_BIAS, 4.0);
        assert_eq!(TERRAIN_UV_BITS, 12);
        assert_eq!(SPRITE_BITS, 13);
        assert_eq!(ATLAS_GRID, 64);
        for (name, value) in [
            ("POS_RANGE", "24.0"),
            ("POS_BIAS", "4.0"),
            ("ATLAS_GRID", "64.0"),
        ] {
            assert!(
                VERTEX_SRC.contains(&format!("const {name}: f32 = {value};")),
                "WGSL constant {name} drifted from the Rust side"
            );
        }
        assert!(VERTEX_SRC.contains(">> 12u) & 4095u"));
        assert!(VERTEX_SRC.contains("input.sprite & 8191u"));
        // Pomme's seam-free property: a 16-block shift is an exact integer
        // number of u16 steps (16/24 * 65535 = 43690).
        assert_eq!((16.0 / POS_RANGE * 65535.0) as u32, 43690);
        assert!((quantize_coord(0.0) - 4.0 / 24.0).abs() < 1e-6);
        assert!((quantize_coord(16.0) - 20.0 / 24.0).abs() < 1e-6);
        assert_eq!(pack_uv(0.0, 0.0), 0);
        assert_eq!(pack_uv(1.0, 1.0), 4095 | (4095 << 12));
    }

    /// E126: `pack_uv(u, v)` 把 **u 放低 12 位、v 放高 12 位**，WGSL 必须按
    /// 同一顺序解码。这条钉住轴向 —— 写反就是"UV 转置"，整块方块（UV 只有
    /// 0/1）看不出来，但子矩形 UV（台阶/火把）会采样到图集里别的方块。
    #[test]
    fn wgsl_decodes_uv_axes_in_the_same_order_as_pack_uv() {
        // Rust 侧：u 低、v 高。
        let packed = pack_uv(0.25, 0.75);
        assert_eq!(packed & 4095, pack_sprite_uv(0.25), "u 在低 12 位");
        assert_eq!((packed >> 12) & 4095, pack_sprite_uv(0.75), "v 在高 12 位");
        // WGSL 侧必须写成 `input.uv & 4095` 取 u、`>> 12` 取 v。
        assert!(
            VERTEX_SRC.contains("f32(input.uv & 4095u)"),
            "WGSL 必须把 u 当作低 12 位"
        );
        assert!(
            VERTEX_SRC.contains("f32((input.uv >> 12u) & 4095u)"),
            "WGSL 必须把 v 当作高 12 位"
        );
        // 反例：旧写法（x 取高位）不能再出现。
        assert!(
            !VERTEX_SRC.contains("f32((input.uv >> 12u) & 4095u), f32(input.uv & 4095u)"),
            "旧的反向解码（UV 转置）不能回来"
        );
    }

    /// Evidence pin: the vertex attribute table must cover every WGSL
    /// @location, and `BlockVertex`'s C layout must match the offsets in
    /// `BlockPipeline::new`.
    #[test]
    fn block_vertex_layout_matches_wgsl_locations() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<BlockVertex>(), 48);
        assert_eq!(offset_of!(BlockVertex, pos_xy), 0);
        assert_eq!(offset_of!(BlockVertex, pos_z), 8);
        assert_eq!(offset_of!(BlockVertex, uv), 12);
        assert_eq!(offset_of!(BlockVertex, sprite), 16);
        assert_eq!(offset_of!(BlockVertex, light_tint), 20);
        assert_eq!(offset_of!(BlockVertex, origin), 36);
    }

    /// Headless probe: naga compiles the WGSL vertex + fragment sources to
    /// SPIR-V without a Vulkan device (pure CPU compile).
    #[test]
    fn wgsl_compiles_block_shaders_to_spirv() {
        let vert =
            compile_wgsl_to_spv(VERTEX_SRC, naga::ShaderStage::Vertex, "vs").expect("vertex WGSL");
        let frag = compile_wgsl_to_spv(FRAGMENT_SRC, naga::ShaderStage::Fragment, "fs")
            .expect("fragment WGSL");
        // SPIR-V magic number 0x07230203 (little-endian first word = 0x07230203,
        // stored as u32 words [0x03, 0x02, 0x23, 0x07] in little-endian bytes).
        assert_eq!(vert[0], 0x07230203, "vertex SPIR-V magic");
        assert_eq!(frag[0], 0x07230203, "fragment SPIR-V magic");
        assert!(vert.len() > 16, "vertex SPIR-V too small");
        assert!(frag.len() > 16, "fragment SPIR-V too small");
    }

    #[test]
    fn wgsl_compiles_depth_tested_selection_outline_shaders() {
        let vert = compile_wgsl_to_spv(OUTLINE_VERTEX_SRC, naga::ShaderStage::Vertex, "vs")
            .expect("outline vertex WGSL");
        let frag = compile_wgsl_to_spv(OUTLINE_FRAGMENT_SRC, naga::ShaderStage::Fragment, "fs")
            .expect("outline fragment WGSL");
        assert_eq!(vert[0], 0x07230203);
        assert_eq!(frag[0], 0x07230203);
        assert!(OUTLINE_FRAGMENT_SRC.contains("102.0 / 255.0"), "Native normal outline alpha is 102/255");
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<crate::renderer::selection_outline::OutlineVertex>(), 52);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, start), 0);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, end), 12);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, origin), 24);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, corner), 36);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, screen_size), 40);
        assert_eq!(offset_of!(crate::renderer::selection_outline::OutlineVertex, line_width), 48);
    }

    /// Device-side probe: create the block pipeline on a real Vulkan device
    /// (RTX 2060 SUPER). Mirrors Pomme's pipeline-create path.
    #[test]
    fn block_pipeline_creates_on_real_device() {
        let app_info = vk::ApplicationInfo {
            application_name: b"test\0".as_ptr().cast(),
            engine_name: b"test\0".as_ptr().cast(),
            api_version: vk::API_VERSION_1_2,
            ..Default::default()
        };
        let instance = unsafe {
            vk::Instance::create(
                &vk::InstanceCreateInfo {
                    application_info: &app_info,
                    ..Default::default()
                },
                None,
            )
        }
        .expect("instance");
        let devices = unsafe { instance.enumerate_physical_devices() }.expect("enumerate");
        let physical = devices
            .iter()
            .find(|d| {
                d.get_queue_family_properties()
                    .iter()
                    .any(|f| f.queue_flags.contains(vk::QueueFlags::Graphics))
            })
            .expect("no graphics device");
        let family = physical
            .get_queue_family_properties()
            .iter()
            .enumerate()
            .find(|(_, f)| f.queue_flags.contains(vk::QueueFlags::Graphics))
            .expect("no graphics family")
            .0 as u32;
        let priorities: &[f32] = &[1.0];
        let qi = vk::DeviceQueueCreateInfo {
            queue_family_index: family,
            queue_priorities: priorities.as_ptr(),
            queue_count: 1,
            ..Default::default()
        };
        let di = vk::DeviceCreateInfo {
            queue_create_info_count: 1,
            queue_create_infos: &qi,
            enabled_features: &vk::PhysicalDeviceFeatures::default(),
            ..Default::default()
        };
        let device = unsafe { physical.create_device(&di, None, &instance) }.expect("device");
        let render_pass = rhi::create_render_pass(&device).expect("render pass");

        let _pipeline =
            BlockPipeline::new(&device, render_pass, 1024, 768).expect("pipeline created");

        unsafe {
            device.destroy_pipeline(_pipeline.pipeline, None);
            device.destroy_pipeline_layout(_pipeline.pipeline_layout, None);
            device.destroy_shader_module(_pipeline.vertex_module, None);
            device.destroy_shader_module(_pipeline.fragment_module, None);
            device.destroy_render_pass(render_pass, None);
            device.destroy(None);
        }
    }
}
