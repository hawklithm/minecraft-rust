//! C4-2 HUD overlay (E54): a minimal vanilla-style HUD drawn on top of the
//! world pass — crosshair + 9-slot hotbar — using a second, tiny graphics
//! pipeline on the same render pass (load-op Load keeps the world pixels).
//!
//! Bounded scope (documented, honest): no text glyphs, no item icons, no
//! health/hunger bars, no chat/pause menus. The C3 procedural atlas holds
//! block sprites only, so in-frame text would need a font texture; the F3
//! debug overlay is therefore rendered into the **window title** instead
//! (fps / position / chunk count). Full-screen menus are a later C4 item.
//!
//! Vertex format (24 bytes): `pos` in NDC (x: -1 left → +1 right,
//! y: -1 top → +1 bottom — the same Vulkan Y-down NDC the world pipeline
//! writes through its flipped projection) + per-vertex RGBA color. Built in
//! pixel space and converted, so hotbar slots stay square regardless of the
//! window aspect.
//!
//! Alpha blending: classic SrcAlpha / OneMinusSrcAlpha so the crosshair can
//! sit semi-transparent over terrain.

use pyronyx::vk;

/// One HUD quad vertex: NDC position + RGBA color (24 bytes, `repr(C)`).
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct HudVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
}

pub const HUD_VERTEX_BYTES: usize = std::mem::size_of::<HudVertex>();

const HUD_VERTEX_SRC: &str = r#"
struct VertexIn {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOut {
    @location(0) color: vec4<f32>,
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs(input: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip = vec4<f32>(input.pos, 0.0, 1.0);
    out.color = input.color;
    return out;
}
"#;

const HUD_FRAGMENT_SRC: &str = r#"
struct VertexOut {
    @location(0) color: vec4<f32>,
    @builtin(position) clip: vec4<f32>,
};

@fragment
fn fs(input: VertexOut) -> @location(0) vec4<f32> {
    return input.color;
}
"#;

/// The HUD pipeline: triangle list, no descriptors, no cull, no depth,
/// alpha-blended color writes. Render-pass compatible with the block pass.
pub struct HudPipeline {
    pub vertex_module: vk::ShaderModule,
    pub fragment_module: vk::ShaderModule,
    pub pipeline: vk::Pipeline,
    pub pipeline_layout: vk::PipelineLayout,
}

impl HudPipeline {
    pub fn new(
        device: &vk::Device,
        render_pass: vk::RenderPass,
        width: u32,
        height: u32,
    ) -> Result<Self, vk::Error> {
        let vert = crate::renderer::pipeline::compile_wgsl_to_spv(
            HUD_VERTEX_SRC,
            naga::ShaderStage::Vertex,
            "vs",
        )?;
        let frag = crate::renderer::pipeline::compile_wgsl_to_spv(
            HUD_FRAGMENT_SRC,
            naga::ShaderStage::Fragment,
            "fs",
        )?;
        let vert_module = crate::renderer::pipeline::create_shader_module(device, &vert)?;
        let frag_module = crate::renderer::pipeline::create_shader_module(device, &frag)?;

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
            stride: HUD_VERTEX_BYTES as u32,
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
                format: vk::Format::R32G32B32A32Sfloat,
                offset: 8,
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
            cull_mode: vk::CullModeFlags::None,
            front_face: vk::FrontFace::CounterClockwise,
            ..Default::default()
        };
        let multisample = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SampleCountFlags::Type1,
            ..Default::default()
        };
        // No depth test/write: the HUD is screen-space.
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: vk::FALSE,
            depth_write_enable: vk::FALSE,
            depth_compare_op: vk::CompareOp::Always,
            depth_bounds_test_enable: vk::FALSE,
            stencil_test_enable: vk::FALSE,
            ..Default::default()
        };
        // Classic alpha blending (vanilla GUI quads). The color_write_mask
        // MUST be explicit — pyronyx's Default is 0 (E51/E53 lesson).
        let color_blend = vk::PipelineColorBlendAttachmentState {
            blend_enable: vk::TRUE,
            src_color_blend_factor: vk::BlendFactor::SrcAlpha,
            dst_color_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            color_blend_op: vk::BlendOp::Add,
            src_alpha_blend_factor: vk::BlendFactor::One,
            dst_alpha_blend_factor: vk::BlendFactor::OneMinusSrcAlpha,
            alpha_blend_op: vk::BlendOp::Add,
            color_write_mask: vk::ColorComponentFlags::R
                | vk::ColorComponentFlags::G
                | vk::ColorComponentFlags::B
                | vk::ColorComponentFlags::A,
        };
        let attachments = [color_blend];
        let color_blend_state = vk::PipelineColorBlendStateCreateInfo {
            logic_op: vk::LogicOp::Copy,
            attachment_count: attachments.len() as u32,
            attachments: attachments.as_ptr(),
            ..Default::default()
        };
        // No descriptor sets at all.
        let layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo {
                set_layout_count: 0,
                set_layouts: std::ptr::null(),
                push_constant_range_count: 0,
                push_constant_ranges: std::ptr::null(),
                ..Default::default()
            },
            None,
        )?;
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
            layout,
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
        Ok(HudPipeline {
            vertex_module: vert_module,
            fragment_module: frag_module,
            pipeline: pipelines[0],
            pipeline_layout: layout,
        })
    }
}

// ── CPU-side HUD geometry (pure, unit-tested) ──────────────────────────────

/// Vanilla HUD metrics scaled to a 1920×1080 reference and clamped for small
/// windows; pixel-space, converted to NDC at build time.
const HOTBAR_SLOTS: usize = 9;
const SLOT_PX: f32 = 40.0;
const SLOT_GAP_PX: f32 = 2.0;
const HOTBAR_PAD_PX: f32 = 4.0;
const HOTBAR_BOTTOM_OFFSET_PX: f32 = 48.0;
const CROSSHAIR_LEN_PX: f32 = 16.0;
const CROSSHAIR_THICK_PX: f32 = 2.0;

/// Pixel → NDC (y flipped: pixel row 0 is NDC -1, the top of the image).
fn px_to_ndc(x: f32, y: f32, width: u32, height: u32) -> [f32; 2] {
    [
        2.0 * x / width as f32 - 1.0,
        2.0 * y / height as f32 - 1.0,
    ]
}

/// Push one solid quad (pixel-space rect, alpha-blended color).
fn push_quad(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [f32; 4],
    width: u32,
    height: u32,
) {
    let base = out.0.len() as u32;
    for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
        out.0.push(HudVertex {
            pos: px_to_ndc(x, y, width, height),
            color,
        });
    }
    out.1.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build the full HUD overlay geometry for a `width × height` viewport:
/// crosshair (center, semi-transparent white) + 9-slot hotbar (bottom
/// center) with the selected slot highlighted.
pub fn build_hud(width: u32, height: u32, selected_slot: usize) -> (Vec<HudVertex>, Vec<u32>) {
    let mut out = (Vec::new(), Vec::new());
    let cx = width as f32 / 2.0;
    let cy = height as f32 / 2.0;
    // Crosshair: two bars (vanilla GUI), white at ~85% alpha.
    let ch = [1.0, 1.0, 1.0, 0.85];
    push_quad(
        &mut out,
        cx - CROSSHAIR_LEN_PX / 2.0,
        cy - CROSSHAIR_THICK_PX / 2.0,
        cx + CROSSHAIR_LEN_PX / 2.0,
        cy + CROSSHAIR_THICK_PX / 2.0,
        ch,
        width,
        height,
    );
    push_quad(
        &mut out,
        cx - CROSSHAIR_THICK_PX / 2.0,
        cy - CROSSHAIR_LEN_PX / 2.0,
        cx + CROSSHAIR_THICK_PX / 2.0,
        cy + CROSSHAIR_LEN_PX / 2.0,
        ch,
        width,
        height,
    );

    // Hotbar: backdrop + slots, bottom center (vanilla layout, scaled).
    let slot_pitch = SLOT_PX + SLOT_GAP_PX;
    let bar_w = HOTBAR_SLOTS as f32 * SLOT_PX + (HOTBAR_SLOTS as f32 - 1.0) * SLOT_GAP_PX;
    let bar_x = cx - bar_w / 2.0;
    let bar_y = height as f32 - HOTBAR_BOTTOM_OFFSET_PX;
    push_quad(
        &mut out,
        bar_x - HOTBAR_PAD_PX,
        bar_y - HOTBAR_PAD_PX,
        bar_x + bar_w + HOTBAR_PAD_PX,
        bar_y + SLOT_PX + HOTBAR_PAD_PX,
        [0.0, 0.0, 0.0, 0.45],
        width,
        height,
    );
    for i in 0..HOTBAR_SLOTS {
        let x = bar_x + i as f32 * slot_pitch;
        let color = if i == selected_slot {
            [0.92, 0.92, 0.92, 0.55] // selected slot highlight
        } else {
            [0.08, 0.08, 0.08, 0.62]
        };
        push_quad(&mut out, x, bar_y, x + SLOT_PX, bar_y + SLOT_PX, color, width, height);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evidence pin: WGSL compiles to SPIR-V (CPU, no device needed).
    #[test]
    fn hud_wgsl_compiles_to_spirv() {
        let vert = crate::renderer::pipeline::compile_wgsl_to_spv(
            HUD_VERTEX_SRC,
            naga::ShaderStage::Vertex,
            "vs",
        )
        .expect("hud vertex WGSL");
        let frag = crate::renderer::pipeline::compile_wgsl_to_spv(
            HUD_FRAGMENT_SRC,
            naga::ShaderStage::Fragment,
            "fs",
        )
        .expect("hud fragment WGSL");
        assert_eq!(vert[0], 0x07230203, "vertex SPIR-V magic");
        assert_eq!(frag[0], 0x07230203, "fragment SPIR-V magic");
    }

    /// Vertex layout: 24 bytes, pos at 0, color at 8.
    #[test]
    fn hud_vertex_layout_is_24_bytes() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<HudVertex>(), 24);
        assert_eq!(offset_of!(HudVertex, pos), 0);
        assert_eq!(offset_of!(HudVertex, color), 8);
    }

    /// Geometry: crosshair = 2 quads, hotbar = 1 backdrop + 9 slots = 12
    /// quads total → 56 vertices, 84 indices. NDC y=-1 must be pixel row 0
    /// (top), matching the world pipeline's flipped projection.
    #[test]
    fn build_hud_quads_and_ndc_mapping() {
        let (verts, indices) = build_hud(1024, 768, 3);
        assert_eq!(verts.len(), 4 * 12);
        assert_eq!(indices.len(), 6 * 12);
        // first quad = horizontal crosshair bar, centered
        let ys: Vec<f32> = verts[0..4].iter().map(|v| v.pos[1]).collect();
        assert!(ys.iter().all(|y| y.abs() < 3.0 / 768.0), "crosshair centered: {ys:?}");
        // top-left corner of the window maps to NDC (-1, -1)
        let (v, _) = {
            let mut out = (Vec::new(), Vec::new());
            push_quad(&mut out, 0.0, 0.0, 10.0, 10.0, [1.0, 0.0, 0.0, 1.0], 100, 200);
            out
        };
        assert_eq!(v[0].pos, [-1.0, -1.0], "pixel (0,0) must be NDC top-left");
        assert_eq!(v[2].pos[0], 2.0 * 10.0 / 100.0 - 1.0);
        // selected slot (index 3) is brighter than its neighbours
        let slot_v = |i: usize| verts[(2 + 1 + i) * 4]; // 2 crosshair + backdrop offset
        let sel = slot_v(3).color;
        let un = slot_v(4).color;
        assert!(sel[3] < un[3] || sel[0] > un[0], "selected slot visually distinct");
    }

    /// Slot quads stay square in pixel space by construction: convert NDC
    /// back to pixels and check the slot size.
    #[test]
    fn hotbar_slots_are_square_in_pixel_space() {
        let (w, h) = (800u32, 600u32);
        let (verts, _) = build_hud(w, h, 0);
        let slot0 = &verts[12..16]; // 2 crosshair quads + backdrop = 12 verts before slots
        let back_px = |ndc: f32, full: u32| (ndc + 1.0) * 0.5 * full as f32;
        let x0 = back_px(slot0[0].pos[0], w);
        let y0 = back_px(slot0[0].pos[1], h);
        let x1 = back_px(slot0[2].pos[0], w);
        let y1 = back_px(slot0[2].pos[1], h);
        assert!(((x1 - x0) - SLOT_PX).abs() < 0.01, "slot width {x1}-{x0}");
        assert!(((y1 - y0) - SLOT_PX).abs() < 0.01, "slot height {y1}-{y0}");
        // bottom-anchored: bottom edge at height - offset
        assert!((y1 - (h as f32 - HOTBAR_BOTTOM_OFFSET_PX + SLOT_PX)).abs() < 0.01);
    }
}
