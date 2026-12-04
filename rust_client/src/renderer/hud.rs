//! C4-2 HUD overlay (E54): a minimal vanilla-style HUD drawn on top of the
//! world pass — crosshair + 9-slot hotbar — using a second, tiny graphics
//! pipeline on the same render pass (load-op Load keeps the world pixels).
//!
//! Provider fonts use one alpha-sampled quad per glyph. Missing resource or
//! atlas-budget failure retains the bounded row-geometry/legacy fallback.
//!
//! Vertex format (36 bytes): position, RGBA and font UV/array layer.
//! `pos` in NDC (x: -1 left → +1 right,
//! y: +1 top → -1 bottom — E123 实测：这个渲染目标 NDC +Y 在屏幕顶部）
//! writes through its flipped projection) + per-vertex RGBA color. Built in
//! pixel space and converted, so hotbar slots stay square regardless of the
//! window aspect.
//!
//! Alpha blending: classic SrcAlpha / OneMinusSrcAlpha so the crosshair can
//! sit semi-transparent over terrain.

use pyronyx::vk;

/// One HUD quad vertex: NDC position, RGBA, font UV and array layer.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct HudVertex {
    pub pos: [f32; 2],
    pub color: [f32; 4],
    pub tex: [f32; 3],
}

pub const HUD_VERTEX_BYTES: usize = std::mem::size_of::<HudVertex>();

const HUD_VERTEX_SRC: &str = r#"
struct VertexIn {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) tex: vec3<f32>,
};

struct VertexOut {
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) layer: i32,
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs(input: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip = vec4<f32>(input.pos, 0.0, 1.0);
    out.color = input.color;
    out.uv = input.tex.xy;
    out.layer = i32(input.tex.z);
    return out;
}
"#;

const HUD_FRAGMENT_SRC: &str = r#"
@group(0) @binding(0) var font_mask: texture_2d_array<f32>;
@group(0) @binding(1) var font_sampler: sampler;
struct VertexOut {
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) layer: i32,
    @builtin(position) clip: vec4<f32>,
};

@fragment
fn fs(input: VertexOut) -> @location(0) vec4<f32> {
    // Resolve exact texel-edge ties consistently with top-left solid quads.
    let uv = input.uv + vec2<f32>(1.0 / 1024.0) / vec2<f32>(textureDimensions(font_mask));
    let is_item = input.layer < 0;
    let layer = select(input.layer, -input.layer - 1, is_item);
    let sampled = textureSampleLevel(font_mask, font_sampler, uv, layer, 0.0);
    let glyph = vec4<f32>(input.color.rgb, input.color.a * sampled.r);
    return select(glyph, sampled * input.color, is_item);
}
"#;

/// Consecutive indexed triangles keep painter order while selecting the
/// font mask or RGBA item image through compatible descriptor sets.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct TextureBatch{pub item:bool,pub first:u32,pub count:u32}
pub fn texture_batches(vertices:&[HudVertex],indices:&[u32])->Result<Vec<TextureBatch>,String>{
    if indices.len()%3!=0||indices.len()>u32::MAX as usize{return Err("invalid HUD triangle index count".into());}
    let mut batches:Vec<TextureBatch>=Vec::new();
    for(first,triangle)in indices.chunks_exact(3).enumerate(){
        let mut mode=None;
        for index in triangle{
            let vertex=vertices.get(*index as usize).ok_or("HUD vertex index out of bounds")?;
            if !vertex.tex[2].is_finite(){return Err("nonfinite HUD texture layer".into());}
            let item=vertex.tex[2]<0.0;
            if mode.is_some_and(|previous|previous!=item){return Err("mixed HUD texture sources within triangle".into());}
            mode=Some(item);
        }
        let item=mode.unwrap();
        if let Some(batch)=batches.last_mut().filter(|batch|batch.item==item){batch.count+=3;}
        else{batches.push(TextureBatch{item,first:(first*3)as u32,count:3});}
    }
    Ok(batches)
}

/// The HUD pipeline: sampled font alpha, no cull, no depth,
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
        descriptor_set_layout: vk::DescriptorSetLayout,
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
            vk::VertexInputAttributeDescription {
                location: 2, binding: 0, format: vk::Format::R32G32B32Sfloat,
                offset: 24, ..Default::default()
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
        // Same image/sampler/unused-UBO layout as the world pipeline, separate set.
        let layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo {
                set_layout_count: 1,
                set_layouts: &descriptor_set_layout,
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

/// Pixel → NDC。
///
/// **E123 修正**：这个渲染目标上 **NDC +1 落在图像第 0 行（屏幕顶部）**，
/// 也就是 Y 轴朝上（与 Vulkan 文档里"NDC +Y 向下"相反；实测方式见
/// `frame.rs::perspective_vk` 的注释）。
/// 所以像素行 0（顶部）要映到 +1，而不是 -1 —— 原来的写法把整个 HUD
/// 画成了上下颠倒、位置也翻到另一头。
fn px_to_ndc(x: f32, y: f32, width: u32, height: u32) -> [f32; 2] {
    [
        2.0 * x / width as f32 - 1.0,
        1.0 - 2.0 * y / height as f32,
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
    let white = super::font_atlas::global().map_or([0.5,0.5,0.0], |atlas| atlas.white_uv());
    push_textured_quad(out,x0,y0,x1,y1,color,width,height,white,white);
}

fn push_in_game_backdrop(out: &mut (Vec<HudVertex>, Vec<u32>), width: u32, height: u32) {
    let base = out.0.len();
    push_quad(out, 0.0, 0.0, width as f32, height as f32,
              [16.0 / 255.0, 16.0 / 255.0, 16.0 / 255.0, 192.0 / 255.0], width, height);
    for vertex in &mut out.0[base + 2..base + 4] {
        vertex.color[3] = 208.0 / 255.0;
    }
}

fn push_textured_quad(out: &mut (Vec<HudVertex>, Vec<u32>),
    x0: f32, y0: f32, x1: f32, y1: f32, color: [f32;4], width: u32, height: u32,
    uv0: [f32;3], uv1: [f32;3]) {
    let base = out.0.len() as u32;
    for (x, y, u, v) in [(x0,y0,uv0[0],uv0[1]),(x1,y0,uv1[0],uv0[1]),
                         (x1,y1,uv1[0],uv1[1]),(x0,y1,uv0[0],uv1[1])] {
        out.0.push(HudVertex {
            pos: px_to_ndc(x, y, width, height),
            color,
            tex: [u,v,uv0[2]],
        });
    }
    out.1.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build the E54 base overlay geometry for a `width × height` viewport:
/// crosshair (center, semi-transparent white) + 9-slot hotbar (bottom
/// center) with the selected slot highlighted.
fn build_base(width: u32, height: u32, selected_slot: usize) -> (Vec<HudVertex>, Vec<u32>) {
    build_base_with_visibility(width, height, selected_slot, true)
}

fn build_base_with_visibility(width: u32, height: u32, selected_slot: usize, show_hud: bool) -> (Vec<HudVertex>, Vec<u32>) {
    if !show_hud { return (Vec::new(), Vec::new()); }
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

// ── C4-2 (E61): in-frame text, bars, chat and menus ────────────────────────
//
// A 5×7 bitmap font is emitted as coloured quads through the *existing* HUD
// pipeline (24-byte `HudVertex`, no texture / descriptor changes). That keeps
// the E51/E54 rendering contract intact: the second graphics pipeline stays
// descriptor-free and alpha-blended.

/// `MENU_ITEMS` shown on the pause menu (selection driven by Up/Down + Enter).
pub const MENU_ITEMS: [&str; 5] = ["BACK TO GAME", "OPTIONS", "SERVER LIST", "STATISTICS", "QUIT GAME"];
pub const TITLE_MENU_ITEMS: [&str; 4] = ["SINGLEPLAYER", "MULTIPLAYER", "OPTIONS", "QUIT GAME"];
pub const QUIT_CONFIRM_ITEMS: [&str; 2] = ["QUIT GAME", "CANCEL"];

pub fn menu_item_count(page: u8, quit_confirm: bool) -> usize {
    if quit_confirm && page == 0 { QUIT_CONFIRM_ITEMS.len() } else {
        match page {
            1 => 9,
            3 => 10,
            2 => 3,
            5 => TITLE_MENU_ITEMS.len(),
            9 => 2,
            7 => 7,
            _ => MENU_ITEMS.len(),
        }
    }
}

/// Return the menu row under a physical-pixel cursor position. Bounds match
/// the highlight rectangles emitted by `build_hud_ex`.
pub fn menu_item_at(width: u32, height: u32, page: u8, quit_confirm: bool, cursor: (f32, f32)) -> Option<usize> {
    let widgets = if quit_confirm && page == 0 {
        super::screens::quit_confirm_widgets(width, height)
    } else if page == 7 {
        super::screens::create_world_widgets(width, height)
    } else if page == 9 {
        super::screens::local_shutdown_recovery_widgets(width, height, false, false)
    } else {
        super::screens::pause_menu_widgets(width, height, page, &super::options::ClientOptions::default())
    };
    widgets.into_iter().find(|widget| widget.bounds.contains(cursor)).map(|widget| widget.id)
}

/// Keep FOV controls in the same range and five-degree increments as the
/// vanilla options slider.
pub fn adjust_fov(current: f32, steps: i32) -> f32 {
    ((current.round() as i32 + steps * 5).clamp(30, 110) / 5 * 5) as f32
}

#[derive(Debug, Clone, PartialEq)]
pub struct HudState {
    pub selected_slot: usize,
    pub health: f32,
    pub max_health: f32,
    pub armor: f32,
    pub hunger: f32,
    pub max_hunger: f32,
    pub air: f32,
    pub max_air: f32,
    pub show_survival_stats: bool,
    /// Latest authoritative 26.3 experience packet for the active connection.
    pub experience: Option<crate::game::ExperienceState>,
    pub show_f3: bool,
    pub f3_lines: Vec<String>,
    pub chat_lines: Vec<String>,
    pub chat_suggestions: Vec<String>,
    pub chat_scroll: usize,
    pub chat_open: bool,
    pub chat_input: String,
    pub paused: bool,
    /// True while the in-game quit action awaits explicit confirmation.
    pub pause_quit_confirm: bool,
    /// 0 = main menu, 1 = options, 2 = server list.
    pub menu_page: u8,
    pub menu_index: usize,
    pub statistics: crate::statistics::StatisticsView,
    pub statistics_available: bool,
    pub statistics_request_pending: bool,
    /// Movement binding row waiting for its next physical keyboard input.
    pub key_capture: Option<usize>,
    pub controls_page: usize,
    pub screen_manager: super::screens::ScreenManager,
    pub servers: super::servers::ServerList,
    pub server_runtime: super::servers::ServerListRuntime,
    pub selected_server: Option<usize>,
    pub delete_confirmation: Option<usize>,
    /// Index of the owned world pending delete confirmation on the saves page.
    pub world_delete_confirmation: Option<usize>,
    /// Owned-world id queued for deletion.
    pub delete_local_world_request: Option<String>,
    /// Owned-world id queued for backup.
    pub backup_local_world_request: Option<String>,
    /// Backup id queued for recovery.
    pub recover_local_world_request: Option<String>,
    pub server_scroll: usize,
    pub server_feedback: String,
    pub local_worlds: Vec<LocalWorldRow>,
    pub local_world_scroll: usize,
    pub selected_local_world: Option<usize>,
    pub local_world_feedback: String,
    pub reload_local_worlds: bool,
    pub create_world_settings: crate::local_worlds::WorldSettings,
    pub create_world_request: Option<crate::local_worlds::WorldSettings>,
    pub start_local_world_request: Option<String>,
    /// Nonterminal local-world save failure; the controller and world lock remain owned.
    pub local_shutdown_attempt: Option<u64>,
    pub local_shutdown_status: String,
    pub local_shutdown_error: String,
    pub local_shutdown_retry_request: bool,
    pub local_shutdown_force_request: bool,
    pub local_shutdown_force_confirmation: bool,
    pub local_shutdown_force_pending: bool,
    pub fov_degrees: f32,
    pub client_options: super::options::ClientOptions,
    /// Dynamic registry names needed by selector-backed item models.
    pub registry_context: std::sync::Arc<component_core::registry_context::RegistryContext>,
    /// Owned stack snapshots preserve immutable component patches for rendering.
    pub hotbar: Vec<Option<crate::inventory::Stack>>,
    /// E68: an open container window (chest / hopper), `None` when closed.
    pub window: Option<WindowPanel>,
    /// Creative catalog overlay; independent of server-owned inventory state.
    pub creative: CreativeUiState,
    /// Cursor position in screen pixels (for the hover highlight + carried item).
    pub cursor: (f32, f32),
    /// E69: the block under the crosshair (None = nothing targeted).
    pub target_block: Option<(i32, i32, i32)>,
    /// E69: break progress 0..1 as broadcast by CB 6.
    pub mining_fraction: f32,
    /// Authoritative client game tick used by non-interpolated item sprite animations.
    pub animation_tick: u64,
    /// Remaining local attack cooldown ticks, counted down each session tick.
    pub attack_cooldown_ticks: u32,
    /// Remaining server-broadcast item/use cooldown ticks for the active group.
    pub use_cooldown_ticks: u32,
    /// Name of the active server cooldown group, for feedback text.
    pub use_cooldown_group: String,
    /// True while the local player is dead and the death screen is shown.
    pub dead: bool,
    /// Death context text shown on the death screen.
    pub death_message: String,
    /// Death-screen RESPAWN was chosen; the controller sends the respawn request.
    pub respawn_request: bool,
    /// Death-screen TITLE was chosen; the controller disconnects to the title.
    pub title_request: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalWorldRow {
    pub id: String,
    pub name: String,
    pub world_preset: crate::local_worlds::LocalWorldPreset,
}

impl LocalWorldRow {
    pub fn display_name(&self) -> String {
        format!("{}  |  {}", self.name, self.world_preset.property().to_uppercase())
    }
}

/// E68: HUD-side snapshot of an open container window.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowPanel {
    pub title: String,
    /// 26.3 `MenuType` registry id used to select vanilla slot geometry.
    pub menu_type: u32,
    /// Container slots (27 for a chest, 5 for a hopper).
    pub container_slots: usize,
    /// Menu slots in wire order (container… then the 36 player slots).
    pub slots: Vec<Option<crate::inventory::Stack>>,
    pub carried: Option<crate::inventory::Stack>,
    /// Stonecutter recipe index acknowledged by CB 20 (negative means none).
    pub selected_recipe: Option<i16>,
    /// Native furnace properties: lit time/duration, cooking progress/total.
    pub furnace_data: [Option<i16>; 4],
    pub brewing_data: [Option<i16>; 4],
    /// `EnchantmentMenu` data slots (costs, seed and the six clues).
    pub enchanting_data: [Option<i16>; 10],
}

/// UI-only state for the vanilla creative inventory. Catalog picks remain a
/// local cursor preview until the player clicks a real inventory slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeUiState {
    pub open: bool,
    pub selected_tab: String,
    pub search: String,
    pub search_focused: bool,
    pub scroll_row: usize,
    pub carried: Option<crate::creative_catalog::CreativeStack>,
    pub feedback: Option<String>,
}

impl Default for CreativeUiState {
    fn default() -> Self {
        Self {
            open: false,
            selected_tab: "minecraft:search".into(),
            search: String::new(),
            search_focused: false,
            scroll_row: 0,
            carried: None,
            feedback: None,
        }
    }
}

impl CreativeUiState {
    pub fn open_search(&mut self) {
        self.open = true;
        self.selected_tab = "minecraft:search".into();
        self.search.clear();
        self.search_focused = true;
        self.scroll_row = 0;
        self.carried = None;
        self.feedback = None;
    }

    pub fn close(&mut self) {
        // A catalog cursor stack has never entered server inventory state.
        self.open = false;
        self.search_focused = false;
        self.scroll_row = 0;
        self.carried = None;
        self.feedback = None;
    }

    pub fn select_tab(&mut self, key: &str) {
        self.selected_tab.clear();
        self.selected_tab.push_str(key);
        self.scroll_row = 0;
        self.search_focused = key == "minecraft:search";
        self.feedback = None;
    }

    pub fn append_search(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if self.search.chars().count() >= 50 { break; }
            self.search.push(ch);
        }
        self.scroll_row = 0;
        self.feedback = None;
    }

    pub fn backspace_search(&mut self) {
        self.search.pop();
        self.scroll_row = 0;
        self.feedback = None;
    }
}

/// Creative-only rectangle with physical-pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CreativeRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl CreativeRect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

/// Shared physical-pixel geometry for creative drawing and hit testing.
/// Coordinates are vanilla GUI units multiplied by the effective GUI scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CreativeLayout {
    pub scale: u32,
    pub panel: CreativeRect,
    pub search_field: CreativeRect,
    pub grid: CreativeRect,
    pub scrollbar: CreativeRect,
}

impl CreativeLayout {
    pub fn for_viewport(width: u32, height: u32, requested_scale: u8) -> Self {
        Self::for_screen(width, height, requested_scale, false)
    }

    pub fn for_screen(width: u32, height: u32, requested_scale: u8, _inventory_tab: bool) -> Self {
        let mut max_scale = 1u32;
        while width / (max_scale + 1) >= 320 && height / (max_scale + 1) >= 240 {
            max_scale += 1;
        }
        let scale = if requested_scale == 0 {
            max_scale
        } else {
            u32::from(requested_scale).clamp(1, max_scale)
        };
        let s = scale as f32;
        let logical_w = width.div_ceil(scale);
        let logical_h = height.div_ceil(scale);
        let panel_w = 195u32;
        let panel_h = 136u32;
        // Window.getGuiScaledWidth/Height uses ceil; AbstractContainerScreen
        // then uses Java integer division for leftPos/topPos.
        let x = logical_w.saturating_sub(panel_w) / 2;
        let y = logical_h.saturating_sub(panel_h) / 2;
        let rect = |x: f32, y: f32, w: f32, h: f32| CreativeRect {
            x: x * s, y: y * s, w: w * s, h: h * s,
        };
        Self {
            scale,
            panel: rect(x as f32, y as f32, panel_w as f32, panel_h as f32),
            search_field: rect(x as f32 + 82.0, y as f32 + 6.0, 80.0, 9.0),
            grid: rect(x as f32 + 9.0, y as f32 + 18.0, 162.0, 90.0),
            scrollbar: rect(x as f32 + 174.0, y as f32 + 18.0, 12.0, 90.0),
        }
    }

    pub fn tab_art_rect(&self, row: &str, column: i32, aligned_right: bool) -> CreativeRect {
        let s = self.scale as f32;
        let column = column.max(0) as f32;
        let x = if aligned_right {
            195.0 - 27.0 * (7.0 - column) + 1.0
        } else {
            27.0 * column
        };
        let y = if row.eq_ignore_ascii_case("bottom") { 132.0 } else { -28.0 };
        CreativeRect { x: self.panel.x + x * s, y: self.panel.y + y * s, w: 26.0 * s, h: 32.0 * s }
    }

    /// Native `checkTabClicked` rectangle, distinct from the inset tooltip hover.
    pub fn tab_rect(&self, row: &str, column: i32, aligned_right: bool) -> CreativeRect {
        let s = self.scale as f32;
        let art = self.tab_art_rect(row, column, aligned_right);
        let y = if row.eq_ignore_ascii_case("bottom") { self.panel.y + self.panel.h }
                else { self.panel.y - 32.0 * s };
        CreativeRect { x: art.x, y, w: 26.0 * s, h: 32.0 * s }
    }

    /// Native `checkTabHovering` passes (x+3,y+3,21,27) through the generic
    /// isHovering helper, which expands that area by one pixel on each side.
    pub fn tab_hover_rect(&self, row: &str, column: i32, aligned_right: bool) -> CreativeRect {
        let click = self.tab_rect(row, column, aligned_right);
        let inset = 2.0 * self.scale as f32;
        CreativeRect { x: click.x + inset, y: click.y + inset,
                       w: 23.0 * self.scale as f32, h: 29.0 * self.scale as f32 }
    }

    pub fn grid_slot(&self, index: usize) -> CreativeRect {
        let s = self.scale as f32;
        CreativeRect {
            // `grid` is the content origin. The native 16x16 slot is hovered
            // as an 18x18 rect starting one GUI pixel up and left.
            x: self.grid.x + ((index % 9) as f32 * 18.0 - 1.0) * s,
            y: self.grid.y + ((index / 9) as f32 * 18.0 - 1.0) * s,
            w: 18.0 * s,
            h: 18.0 * s,
        }
    }

    pub fn hotbar_slot(&self, index: usize) -> CreativeRect {
        let s = self.scale as f32;
        CreativeRect {
            x: self.grid.x + (index.min(8) as f32 * 18.0 - 1.0) * s,
            y: self.panel.y + 111.0 * s,
            w: 18.0 * s,
            h: 18.0 * s,
        }
    }

    /// Local InventoryMenu slot IDs and positions, used by the Inventory tab.
    pub fn inventory_slot(&self, slot: i16) -> Option<CreativeRect> {
        let s = self.scale as f32;
        let (x, y) = match slot {
            0 => (154.0, 28.0),
            1..=4 => {
                let n = (slot - 1) as usize;
                (98.0 + (n % 2) as f32 * 18.0, 18.0 + (n / 2) as f32 * 18.0)
            }
            5..=8 => (8.0, 8.0 + (slot - 5) as f32 * 18.0),
            9..=35 => {
                let n = (slot - 9) as usize;
                (8.0 + (n % 9) as f32 * 18.0, 84.0 + (n / 9) as f32 * 18.0)
            }
            36..=44 => (8.0 + (slot - 36) as f32 * 18.0, 142.0),
            45 => (77.0, 62.0),
            _ => return None,
        };
        Some(CreativeRect {
            x: self.panel.x + (x - 9.0) * s,
            y: self.panel.y + (y - 9.0) * s,
            w: 18.0 * s,
            h: 18.0 * s,
        })
    }
}

impl HudState {
    pub fn inventory_projection(inv: &crate::inventory::InventoryState) -> (Vec<Option<crate::inventory::Stack>>, usize, Option<WindowPanel>, std::sync::Arc<component_core::registry_context::RegistryContext>) {
        let hotbar = (0..9).map(|index| inv.hotbar(index)).collect();
        let panel = inv.window.as_ref().map(|window| WindowPanel {
            title: window.title.clone(), menu_type: window.menu_type,
            container_slots: window.container_slots(), slots: window.slots.clone(),
            carried: window.carried.clone(), selected_recipe: window.selected_recipe,
            furnace_data: window.furnace_data,
            brewing_data: window.brewing_data,
            enchanting_data: window.enchanting_data,
        });
        (hotbar, inv.selected, panel, inv.registry_context.clone())
    }
}

impl Default for HudState {
    fn default() -> Self {
        HudState {
            selected_slot: 0,
            health: 20.0,
            max_health: 20.0,
            armor: 0.0,
            hunger: 20.0,
            max_hunger: 20.0,
            air: 300.0,
            max_air: 300.0,
            show_survival_stats: true,
            experience: None,
            show_f3: false,
            f3_lines: Vec::new(),
            chat_lines: Vec::new(),
            chat_suggestions: Vec::new(),
            chat_scroll: 0,
            chat_open: false,
            chat_input: String::new(),
            paused: false,
            pause_quit_confirm: false,
            menu_page: 0,
            menu_index: 0,
            statistics: crate::statistics::StatisticsView::default(),
            statistics_available: false,
            statistics_request_pending: false,
            key_capture: None,
            controls_page: 0,
            screen_manager: super::screens::ScreenManager::default(),
            servers: super::servers::ServerList::default(),
            server_runtime: super::servers::ServerListRuntime::default(),
            selected_server: None,
            delete_confirmation: None,
            world_delete_confirmation: None,
            delete_local_world_request: None,
            backup_local_world_request: None,
            recover_local_world_request: None,
            server_scroll: 0,
            server_feedback: String::new(),
            local_worlds: Vec::new(),
            local_world_scroll: 0,
            selected_local_world: None,
            local_world_feedback: String::new(),
            reload_local_worlds: false,
            create_world_settings: crate::local_worlds::WorldSettings::default(),
            create_world_request: None,
            start_local_world_request: None,
            local_shutdown_attempt: None,
            local_shutdown_status: String::new(),
            local_shutdown_error: String::new(),
            local_shutdown_retry_request: false,
            local_shutdown_force_request: false,
            local_shutdown_force_confirmation: false,
            local_shutdown_force_pending: false,
            fov_degrees: 70.0,
            client_options: super::options::ClientOptions::default(),
            registry_context: Default::default(),
            hotbar: vec![None; 9],
            window: None,
            creative: CreativeUiState::default(),
            cursor: (0.0, 0.0),
            target_block: None,
            mining_fraction: 0.0,
            animation_tick: 0,
            attack_cooldown_ticks: 0,
            use_cooldown_ticks: 0,
            use_cooldown_group: String::new(),
            dead: false,
            death_message: String::new(),
            respawn_request: false,
            title_request: false,
        }
    }
}

/// Legacy resource-missing fallback only. The normal text path uses the local
/// 26.3 bitmap/unihex cache with distinct case and Unicode glyph advances.
const GLYPHS: &[(char, [u8; 7])] = &[
    (' ', [0, 0, 0, 0, 0, 0, 0]),
    ('A', [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
    ('B', [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E]),
    ('C', [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E]),
    ('D', [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C]),
    ('E', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F]),
    ('F', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10]),
    ('G', [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F]),
    ('H', [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
    ('I', [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('J', [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C]),
    ('K', [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11]),
    ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F]),
    ('M', [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11]),
    ('N', [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11]),
    ('O', [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
    ('P', [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10]),
    ('Q', [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D]),
    ('R', [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11]),
    ('S', [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E]),
    ('T', [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
    ('U', [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
    ('V', [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04]),
    ('W', [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11]),
    ('X', [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11]),
    ('Y', [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04]),
    ('Z', [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F]),
    ('0', [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E]),
    ('1', [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('2', [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
    ('3', [0x1F, 0x02, 0x04, 0x06, 0x01, 0x11, 0x0E]),
    ('4', [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02]),
    ('5', [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E]),
    ('6', [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E]),
    ('7', [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08]),
    ('8', [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E]),
    ('9', [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C]),
    (':', [0, 0x04, 0x04, 0, 0x04, 0x04, 0]),
    ('.', [0, 0, 0, 0, 0, 0x04, 0x04]),
    (',', [0, 0, 0, 0, 0x04, 0x04, 0x08]),
    ('-', [0, 0, 0, 0x1F, 0, 0, 0]),
    ('/', [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10]),
    ('(', [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02]),
    (')', [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08]),
    ('+', [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0]),
    ('%', [0x11, 0x12, 0x02, 0x04, 0x08, 0x09, 0x11]),
    ('?', [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04]),
    ('!', [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04]),
    ('=', [0, 0, 0x1F, 0, 0x1F, 0, 0]),
    ('_', [0, 0, 0, 0, 0, 0, 0x1F]),
    ('#', [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0]),
    ('>', [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08]),
    ('[', [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E]),
    (']', [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E]),
];

pub fn glyph_for(c: char) -> [u8; 7] {
    let up = c.to_ascii_uppercase();
    GLYPHS.iter().find(|(g, _)| *g == up).map_or([0u8; 7], |(_, b)| *b)
}

/// Width of one character at `scale` pixels per font pixel.
pub fn text_width(text: &str, scale: f32) -> f32 {
    if let Some(font) = super::font::global() {
        return font.width(text) * scale;
    }
    text.lines().map(|line| line.chars().count()).max().unwrap_or(0) as f32 * 6.0 * scale
}

fn fit_text(text: &str, max_width: f32, scale: f32) -> String {
    if text_width(text, scale) <= max_width { return text.to_owned(); }
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push('…');
        if text_width(&candidate, scale) > max_width { break; }
        out.push(ch);
    }
    out.push('…');
    out
}

fn push_text(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    x: f32,
    y: f32,
    text: &str,
    scale: f32,
    color: [f32; 4],
    width: u32,
    height: u32,
) {
    let font = super::font::global();
    let atlas = super::font_atlas::global();
    let (mut ox, mut oy) = (x, y);
    for c in text.chars() {
        if c == '\n' { ox = x; oy += 9.0 * scale; continue; }
        if c == '\r' { continue; }
        if let Some(glyph) = font.and_then(|font| font.glyph(c)) {
            let pixel = glyph.pixel_scale * scale;
            if let Some(atlas) = atlas {
                if let Some(rect) = atlas.glyph(c) {
                    let (uv0,uv1) = atlas.uv(rect);
                    let py = oy + glyph.top * scale;
                    push_textured_quad(out,ox,py,ox+glyph.width as f32*pixel,
                        py+glyph.rows.len() as f32*pixel,color,width,height,uv0,uv1);
                }
                ox += glyph.advance * scale;
                continue;
            }
            for (row, bits) in glyph.rows.iter().enumerate() {
                let mut col = 0;
                while col < glyph.width {
                    if bits & (1u32 << col) == 0 { col += 1; continue; }
                    let start = col;
                    while col < glyph.width && bits & (1u32 << col) != 0 { col += 1; }
                    let py = oy + glyph.top * scale + row as f32 * pixel;
                    push_quad(out, ox + start as f32 * pixel, py,
                              ox + col as f32 * pixel, py + pixel, color, width, height);
                }
            }
            ox += glyph.advance * scale;
            continue;
        }
        let mut bits = glyph_for(c);
        // Missing Unicode must remain visible instead of becoming blank text.
        if c != ' ' && bits == [0; 7] { bits = [31, 17, 17, 17, 17, 17, 31]; }
        for (row, byte) in bits.iter().enumerate() {
            for col in 0..5 {
                if byte & (1 << (4 - col)) != 0 {
                    let px = ox + col as f32 * scale;
                    let py = oy + row as f32 * scale;
                    push_quad(out, px, py, px + scale, py + scale, color, width, height);
                }
            }
        }
        ox += 6.0 * scale;
    }
}

fn push_bar(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    x: f32,
    y: f32,
    cells: usize,
    value: f32,
    max: f32,
    fill: [f32; 4],
    width: u32,
    height: u32,
) {
    const CELL: f32 = 18.0;
    const GAP: f32 = 2.0;
    const THICK: f32 = 7.0;
    let filled = if max > 0.0 { (value / max * cells as f32).clamp(0.0, cells as f32) } else { 0.0 };
    for i in 0..cells {
        let x0 = x + i as f32 * (CELL + GAP);
        push_quad(out, x0 - 1.0, y - 1.0, x0 + CELL + 1.0, y + THICK + 1.0,
                  [0.0, 0.0, 0.0, 0.65], width, height);
        if (i as f32) < filled {
            let f = if i as f32 + 1.0 <= filled { 1.0 } else { filled - i as f32 };
            push_quad(out, x0, y, x0 + CELL * f, y + THICK, fill, width, height);
        }
    }
}

/// Backwards-compatible E54 entry point (crosshair + hotbar only). The full
/// C4-2 overlay is `build_hud_ex`; keeping this one pure preserves the E54
/// vertex-count / NDC pins.
pub fn build_hud(width: u32, height: u32, selected_slot: usize) -> (Vec<HudVertex>, Vec<u32>) {
    build_base(width, height, selected_slot)
}

/// Full C4-2 overlay: base HUD + health/hunger/air bars + in-frame F3 text
/// + chat + pause/options/server-list menus.
pub fn build_hud_ex(width: u32, height: u32, state: &HudState) -> (Vec<HudVertex>, Vec<u32>) {
    if state.paused && state.menu_page == 4 {
        return build_statistics_screen(width, height, state);
    }
    if state.creative.open {
        return build_creative_inventory(width, height, state);
    }
    let hud_visible = !state.client_options.hud_hidden;
    let mut out = build_base_with_visibility(width, height, state.selected_slot, hud_visible);
    let (w, h) = (width, height);
    let white = [1.0, 1.0, 1.0, 0.95];
    let cx = w as f32 / 2.0;
    let bar_w = 9.0 * SLOT_PX + 8.0 * SLOT_GAP_PX;

    // Death screen: a darkened full-screen overlay with the death context and
    // the permitted RESPAWN / TITLE actions.
    if state.dead {
        push_quad(&mut out, 0.0, 0.0, w as f32, h as f32, [0.0, 0.0, 0.0, 0.72], w, h);
        let panel_w = 340.0;
        let panel_x = cx - panel_w / 2.0;
        let panel_y = h as f32 / 2.0 - 110.0;
        push_quad(&mut out, panel_x, panel_y, panel_x + panel_w, panel_y + 220.0,
                  [0.10, 0.10, 0.12, 0.95], w, h);
        push_text(&mut out, panel_x + 20.0, panel_y + 24.0, "YOU DIED", 3.0, white, w, h);
        let message = if state.death_message.is_empty() { "YOU DIED".to_owned() } else { state.death_message.clone() };
        push_text(&mut out, panel_x + 20.0, panel_y + 70.0, &message, 2.0, white, w, h);
        // RESPAWN (0) and TITLE (1) buttons, matching the death widget ids.
        for (index, label) in [(0usize, "RESPAWN"), (1usize, "TITLE")] {
            let bx = panel_x + 30.0 + index as f32 * 140.0;
            let by = panel_y + 150.0;
            push_quad(&mut out, bx, by, bx + 120.0, by + 34.0, [0.35, 0.35, 0.40, 1.0], w, h);
            push_text(&mut out, bx + 14.0, by + 10.0, label, 2.0, white, w, h);
        }
    }

    if state.show_survival_stats && !state.client_options.hud_hidden {
        // Health / hunger bars above the hotbar (vanilla order: left/right).
        let bars_y = h as f32 - HOTBAR_BOTTOM_OFFSET_PX - 20.0;
        let left_x = cx - bar_w / 2.0;
        let right_x = cx + bar_w / 2.0 - 10.0 * 20.0;
        if state.armor > 0.0 {
            push_bar(&mut out, left_x, bars_y - 11.0, 10, state.armor.min(20.0), 20.0,
                     [0.72, 0.76, 0.82, 0.95], w, h);
        }
        push_bar(&mut out, left_x, bars_y, 10, state.health, state.max_health,
                 [0.86, 0.12, 0.16, 0.95], w, h);
        push_bar(&mut out, right_x, bars_y, 10, state.hunger, state.max_hunger,
                 [0.82, 0.62, 0.18, 0.95], w, h);
        if state.air < state.max_air {
            push_bar(&mut out, right_x, bars_y - 12.0, 10, state.air, state.max_air,
                     [0.30, 0.62, 0.92, 0.95], w, h);
        }
        push_text(&mut out, left_x, bars_y - 14.0,
                  &format!("HEALTH {:.0}/{:.0}", state.health, state.max_health),
                  1.5, white, w, h);
        if state.window.is_none() {
            if let Some(experience) = state.experience {
            draw_experience_bar(&mut out, w, h, experience, state.client_options.gui_scale);
            }
        }
    }

    // E69: break progress under the crosshair (vanilla draws crack stages on
    // the block; the opaque block pipeline cannot blend, so the progress is a
    // HUD bar — documented boundary).
    if hud_visible && state.mining_fraction > 0.0 {
        let bw = 96.0;
        let bx = cx - bw / 2.0;
        let by = h as f32 / 2.0 + 18.0;
        push_quad(&mut out, bx - 1.0, by - 1.0, bx + bw + 1.0, by + 9.0,
                  [0.0, 0.0, 0.0, 0.7], w, h);
        let fill = [0.95, 0.85, 0.25, 0.95];
        push_quad(&mut out, bx, by, bx + bw * state.mining_fraction, by + 8.0, fill, w, h);
    }

    // Held-item / action feedback: local attack cooldown and the server's
    // item/use cooldown, both drawn as in-frame progress bars.
    let mut feedback_y = h as f32 / 2.0 + 40.0;
    if hud_visible {
        for (fraction, label) in [
            (state.attack_cooldown_ticks as f32 / 20.0, "ATTACK"),
            (state.use_cooldown_ticks as f32 / 20.0, &state.use_cooldown_group),
        ] {
            if fraction > 0.0 {
                let bw = 96.0;
                let bx = cx - bw / 2.0;
                push_quad(&mut out, bx - 1.0, feedback_y - 1.0, bx + bw + 1.0, feedback_y + 8.0,
                          [0.0, 0.0, 0.0, 0.7], w, h);
                push_quad(&mut out, bx, feedback_y, bx + bw * fraction.clamp(0.0, 1.0), feedback_y + 7.0,
                          [0.95, 0.72, 0.22, 0.95], w, h);
                push_text(&mut out, bx - 42.0, feedback_y + 1.0, label, 1.5, white, w, h);
                feedback_y += 14.0;
            }
        }
    }

    // E68: hotbar items (colour swatch + stack count) and the open window.
    if !state.client_options.hud_hidden {
        draw_hotbar_items(&mut out, width, height, state);
    }
    if let Some(panel) = state.window.as_ref() {
        draw_window(&mut out, width, height, panel, state.cursor, &state.registry_context, state.animation_tick);
    }

    // F3 debug overlay (in-frame, replacing the old window-title version).
    if state.show_f3 {
        let lines = &state.f3_lines;
        push_quad(&mut out, 4.0, 4.0, 380.0, 12.0 + lines.len() as f32 * 14.0,
                  [0.0, 0.0, 0.0, 0.55], w, h);
        for (i, line) in lines.iter().enumerate() {
            push_text(&mut out, 8.0, 8.0 + i as f32 * 14.0, line, 1.5, white, w, h);
        }
    }

    // Chat history (bottom-left) + the open input line.
    let chat_base = h as f32 - HOTBAR_BOTTOM_OFFSET_PX - 44.0;
    for (i, line) in state.chat_lines.iter().rev().skip(state.chat_scroll).take(if hud_visible { 8 } else { 0 }).enumerate() {
        let y = chat_base - (i + 1) as f32 * 14.0;
        push_quad(&mut out, 4.0, y - 2.0, 4.0 + text_width(line, 1.5) + 8.0, y + 12.0,
                  [0.0, 0.0, 0.0, 0.5], w, h);
        push_text(&mut out, 8.0, y, line, 1.5, white, w, h);
    }
    if state.chat_open {
        for (i, suggestion) in state.chat_suggestions.iter().take(5).enumerate() {
            let y = h as f32 - 32.0 - (i as f32 + 1.0) * 14.0;
            push_quad(&mut out, 4.0, y - 2.0, 4.0 + text_width(suggestion, 1.5) + 8.0, y + 12.0,
                      [0.0, 0.0, 0.0, 0.72], w, h);
            push_text(&mut out, 8.0, y, suggestion, 1.5, white, w, h);
        }
        push_quad(&mut out, 4.0, h as f32 - 26.0, w as f32 - 4.0, h as f32 - 4.0,
                  [0.0, 0.0, 0.0, 0.75], w, h);
        let shown = format!("> {}_", state.chat_input);
        push_text(&mut out, 8.0, h as f32 - 22.0, &shown, 2.0, white, w, h);
        let submit = (w as f32 - 84.0, h as f32 - 24.0, w as f32 - 8.0, h as f32 - 8.0);
        let cancel = (w as f32 - 164.0, h as f32 - 24.0, w as f32 - 92.0, h as f32 - 8.0);
        push_quad(&mut out, submit.0, submit.1, submit.2, submit.3, [0.18, 0.28, 0.18, 0.95], w, h);
        push_quad(&mut out, cancel.0, cancel.1, cancel.2, cancel.3, [0.28, 0.18, 0.18, 0.95], w, h);
        push_text(&mut out, submit.0 + 6.0, submit.1 + 3.0, "SUBMIT", 1.5, white, w, h);
        push_text(&mut out, cancel.0 + 6.0, cancel.1 + 3.0, "CANCEL", 1.5, white, w, h);
    }

    // Pause menu + options / server list pages. The death screen replaces the
    // pause menu while the local player is dead.
    if state.paused && !state.dead {
        push_quad(&mut out, 0.0, 0.0, w as f32, h as f32, [0.0, 0.0, 0.0, 0.62], w, h);
        let wide_panel = matches!(state.menu_page, 2 | 6 | 9);
        let panel_x = cx - if wide_panel { 280.0 } else { 170.0 };
        let panel_width = if wide_panel { 560.0 } else { 340.0 };
        let panel_height = if state.menu_page == 1 { 580.0 }
            else if matches!(state.menu_page, 3 | 7) { 420.0 }
            else if state.menu_page == 9 { 360.0 }
            else if wide_panel { 470.0 } else { 280.0 };
        let panel_y = h as f32 / 2.0 - panel_height / 2.0;
        push_quad(&mut out, panel_x, panel_y, panel_x + panel_width, panel_y + panel_height,
                  [0.12, 0.12, 0.14, 0.92], w, h);
        let title = if state.pause_quit_confirm && state.menu_page == 0 {
            "QUIT GAME?"
        } else {
        match state.menu_page {
            1 => "OPTIONS",
            2 => "SERVER LIST",
            3 => "CONTROLS",
            5 => "MINECRAFT",
            6 => "SINGLEPLAYER",
            7 => "CREATE NEW WORLD",
            9 => "WORLD SAVE RECOVERY",
            _ => "GAME MENU",
        }};
        let quit_confirm = state.pause_quit_confirm && state.menu_page == 0;
        if state.menu_page == 3 {
            let page_count = (7 + super::options::ACTION_BINDING_COUNT).div_ceil(6);
            push_text(&mut out, panel_x + 20.0, panel_y + 18.0,
                &format!("{title}  {}/{}", state.controls_page + 1, page_count), 3.0, white, w, h);
        } else {
            push_text(&mut out, panel_x + 20.0, panel_y + 18.0, title, 3.0, white, w, h);
        }
        let items: Vec<String> = if quit_confirm {
            QUIT_CONFIRM_ITEMS.iter().map(|item| (*item).into()).collect()
        } else {
        match state.menu_page {
            5 => TITLE_MENU_ITEMS.iter().map(|item| (*item).into()).collect(),
            6 => super::screens::local_world_list_widgets(w, h, state.local_worlds.len(), state.local_world_scroll)
                .into_iter().map(|widget| match widget.id {
                    0 => "CREATE NEW WORLD".into(),
                    1 => if state.selected_local_world.is_some() { "PLAY SELECTED WORLD".into() } else { "SELECT A WORLD".into() },
                    2 => "BACK".into(),
                    3 => if state.world_delete_confirmation.is_some() { "CONFIRM DELETE".into() } else { "DELETE".into() },
                    4 => "BACKUP".into(),
                    5 => "RECOVER".into(),
                    row_id => state.local_worlds.get(row_id.saturating_sub(1000)).map(LocalWorldRow::display_name).unwrap_or_default(),
                }).collect(),
            9 => {
                if state.local_shutdown_force_pending {
                    vec!["STOPPING WITHOUT SAVING...".into(), String::new()]
                } else if state.local_shutdown_force_confirmation {
                    vec!["CONFIRM FORCE EXIT WITHOUT SAVING".into(), "CANCEL FORCE EXIT".into()]
                } else {
                    vec!["RETRY SAVE".into(), "FORCE EXIT WITHOUT SAVING".into()]
                }
            }
            7 => {
                let name = state.screen_manager.text_value(0).unwrap_or("");
                let seed = state.screen_manager.text_value(1).unwrap_or("");
                vec![
                    format!("WORLD NAME  {}", if name.is_empty() { "<ENTER NAME>" } else { name }),
                    format!("SEED  {}", if seed.is_empty() { "<OPTIONAL>" } else { seed }),
                    format!("GAME MODE  {}  (CLICK TO CHANGE)", state.create_world_settings.game_mode.property().to_uppercase()),
                    format!("DIFFICULTY  {}  (CLICK TO CHANGE)", state.create_world_settings.difficulty.property().to_uppercase()),
                    format!("WORLD TYPE  {}  (CLICK TO CHANGE)", state.create_world_settings.world_preset.property().to_uppercase()),
                    "CREATE WORLD".into(),
                    "BACK".into(),
                ]
            }
            1 => vec![
                format!("FIELD OF VIEW {:.0}", state.fov_degrees),
                format!("RENDER DISTANCE {} CHUNKS", state.client_options.render_distance),
                format!("SIMULATION DISTANCE {} CHUNKS", state.client_options.simulation_distance),
                format!("VSYNC {}", if state.client_options.vsync { "ON" } else { "OFF" }),
                format!("GUI SCALE {}", if state.client_options.gui_scale == 0 { "AUTO".into() } else { state.client_options.gui_scale.to_string() }),
                format!("SENSITIVITY {:.0}%", state.client_options.sensitivity * 100.0),
                format!("MASTER VOLUME {:.0}%", state.client_options.master_volume * 100.0),
                format!("INVERT X {}", if state.client_options.invert_x { "ON" } else { "OFF" }),
                format!("INVERT Y {}", if state.client_options.invert_y { "ON" } else { "OFF" }),
                format!("CHAT TIMESTAMPS {}", if state.client_options.chat_timestamps { "ON" } else { "OFF" }),
                "CONTROLS".into(),
                "BACK".into(),
            ],
            3 => {
                let total = 7 + super::options::ACTION_BINDING_COUNT;
                let first = state.controls_page.saturating_mul(6).min(total.saturating_sub(1));
                (0..6).map(|row| {
                    let index = first + row;
                    if index >= total { return String::new(); }
                    let name = if index < 7 { super::options::MOVEMENT_ACTION_NAMES[index].to_owned() }
                        else { super::options::ACTION_NAMES[index - 7].to_owned() };
                    let binding = super::options::binding_display_name(state.client_options.binding_at(index));
                    let conflict = if state.client_options.binding_conflicts(index) { " [CONFLICT]" } else { "" };
                    let capturing = if state.key_capture == Some(index) {
                        if index < 7 { "  PRESS KEY" } else { "  PRESS KEY/BUTTON" }
                    } else { "" };
                    format!("{name}: {binding}{conflict}{capturing}")
                }).chain([
                    format!("PREVIOUS PAGE  {}/{}", state.controls_page + 1, total.div_ceil(6)),
                    format!("NEXT PAGE  {}/{}", state.controls_page + 1, total.div_ceil(6)),
                    "RESET DEFAULTS".into(), "BACK".into(),
                ]).collect()
            }
            2 => {
                let name = state.screen_manager.text_value(0).unwrap_or("");
                let address = state.screen_manager.text_value(1).unwrap_or("");
                super::screens::server_list_widgets_scrolled(w, h, state.servers.servers.len(), state.server_scroll).into_iter().map(|widget| match widget.id {
                    0 => format!("NAME  {}", if name.is_empty() { "<TYPE SERVER NAME>" } else { name }),
                    1 => format!("ADDRESS  {}", if address.is_empty() { "<TYPE HOST[:PORT]>" } else { address }),
                    2 => if state.selected_server.is_some() { "SAVE EDIT".into() } else { "ADD SERVER".into() },
                    3 => if state.selected_server.is_some() && state.delete_confirmation == state.selected_server { "CONFIRM REMOVE".into() } else { "REMOVE".into() },
                    4 => if state.delete_confirmation.is_some() { "CANCEL".into() } else { "REFRESH ALL".into() },
                    5 => "CONNECT".into(),
                    6 => "MOVE UP".into(),
                    7 => "MOVE DOWN".into(),
                    8 => "DISCONNECT".into(),
                    9 => "CANCEL REMOVE".into(),
                    10 => "BACK".into(),
                    row_id => {
                        let index = row_id.saturating_sub(1000);
                        state.servers.servers.get(index).map(|entry| {
                            let status = super::servers::server_row_status_text(state.server_runtime.ping(index));
                            format!("{}  |  {}  |  {}", entry.name, entry.address, status)
                        }).unwrap_or_default()
                    },
                }).collect()
            }
            _ => MENU_ITEMS.iter().map(|s| s.to_string()).collect(),
        }};
        let widgets = if quit_confirm {
            super::screens::quit_confirm_widgets(w, h)
        } else if state.menu_page == 2 {
            super::screens::server_list_widgets_scrolled(w, h, state.servers.servers.len(), state.server_scroll)
        } else if state.menu_page == 6 {
            super::screens::local_world_list_widgets(w, h, state.local_worlds.len(), state.local_world_scroll)
        } else if state.menu_page == 9 {
            super::screens::local_shutdown_recovery_widgets(
                w, h, state.local_shutdown_force_confirmation, state.local_shutdown_force_pending,
            )
        } else if state.menu_page == 7 {
            super::screens::create_world_widgets(w, h)
        } else {
            super::screens::pause_menu_widgets_scrolled(w, h, state.menu_page, &state.client_options, state.controls_page)
        };
        for (i, item) in items.iter().enumerate() {
            let bounds = widgets.get(i).map(|widget| widget.bounds)
                .unwrap_or(super::screens::Rect { x: panel_x + 12.0, y: panel_y + 64.0 + i as f32 * 34.0, width: 316.0, height: 28.0 });
            let y = bounds.y + 6.0;
            if widgets.get(i).is_some_and(|widget| widget.id == state.menu_index) || (widgets.get(i).is_none() && i == state.menu_index.min(items.len() - 1)) {
                push_quad(&mut out, bounds.x, bounds.y, bounds.x + bounds.width, bounds.y + bounds.height,
                          [0.35, 0.35, 0.42, 0.85], w, h);
            }
            let text_scale = if wide_panel { 1.5 } else { 2.0 };
            let text_x = if wide_panel { bounds.x + 8.0 } else { panel_x + 20.0 };
            let shown = if matches!(state.menu_page, 3 | 6 | 7) { fit_text(item, bounds.width - 16.0, text_scale) } else { item.clone() };
            push_text(&mut out, text_x, y, &shown, text_scale, white, w, h);
            if state.menu_page == 1 && matches!(i, 0 | 5 | 6) {
                let track_left = bounds.x + 204.0;
                let track_right = bounds.x + bounds.width - 12.0;
                let track_y = bounds.y + bounds.height / 2.0;
                push_quad(&mut out, track_left, track_y - 2.0, track_right, track_y + 2.0, [0.72, 0.72, 0.76, 0.95], w, h);
                let (value, min, max) = match i {
                    0 => (state.fov_degrees, 30.0, 110.0),
                    5 => (state.client_options.sensitivity * 100.0, 0.0, 100.0),
                    _ => (state.client_options.master_volume * 100.0, 0.0, 100.0),
                };
                let t = ((value.clamp(min, max) - min) / (max - min)).clamp(0.0, 1.0);
                let knob = track_left + (track_right - track_left) * t;
                push_quad(&mut out, knob - 4.0, track_y - 6.0, knob + 4.0, track_y + 6.0, [0.95, 0.72, 0.22, 1.0], w, h);
            }
        }
        if wide_panel {
            let local_status = if state.menu_page == 9 {
                if state.local_shutdown_status.is_empty() {
                    state.local_shutdown_error.clone()
                } else if state.local_shutdown_error.is_empty() {
                    state.local_shutdown_status.clone()
                } else {
                    format!("{}: {}", state.local_shutdown_status, state.local_shutdown_error)
                }
            } else {
                state.local_world_feedback.clone()
            };
            let feedback = if matches!(state.menu_page, 6 | 9) { local_status } else { state.server_feedback.clone() };
            let default_status = if state.menu_page == 6 { "SELECT A WORLD OR CREATE ONE" }
                else if state.menu_page == 9 { "RETRY THE SAVE OR CONFIRM FORCE EXIT" }
                else { "SELECT A SERVER OR ENTER DETAILS" };
            let status = if feedback.is_empty() { default_status.to_owned() } else { feedback };
            let status = if state.menu_page == 9 { fit_text(&status, panel_width - 24.0, 1.25) } else { status };
            push_text(&mut out, panel_x + 12.0, panel_y + panel_height - 34.0, &status, 1.25, [0.95, 0.82, 0.55, 0.95], w, h);
            let help = if state.menu_page == 9 {
                if state.local_shutdown_force_confirmation { "ENTER CONFIRM  ESC CANCEL" }
                else { "ENTER SELECT  FORCE EXIT REQUIRES CONFIRMATION" }
            } else { "TAB FIELDS  ARROWS SELECT  ENTER ACTIVATE  ESC BACK" };
            push_text(&mut out, panel_x + 12.0, panel_y + panel_height - 58.0,
                      help, 1.0, [0.75, 0.75, 0.75, 0.9], w, h);
        } else {
            if state.menu_page == 7 && !state.local_world_feedback.is_empty() {
                push_text(&mut out, panel_x + 12.0, panel_y + 386.0,
                    &fit_text(&state.local_world_feedback, panel_width - 24.0, 1.0), 1.0, [0.95, 0.55, 0.45, 0.95], w, h);
            }
            let help = if state.menu_page == 3 {
                if state.key_capture.is_some() { "ESC: UNBIND" } else { "ENTER: BIND  ESC: BACK" }
            } else if state.menu_page == 7 { "TYPE IN FIELDS  CLICK TO CHANGE OPTIONS  ESC BACK" } else { "UP DOWN ENTER  ESC BACK" };
            let help_y = if state.menu_page == 3 { panel_y + 392.0 }
                else if state.menu_page == 1 { panel_y + panel_height - 16.0 }
                else { panel_y + 252.0 };
            push_text(&mut out, panel_x + 20.0, help_y,
                      help, if state.menu_page == 3 { 1.0 } else { 1.5 }, [0.75, 0.75, 0.75, 0.9], w, h);
        }
    }
    out
}

fn build_statistics_screen(w: u32, h: u32, state: &HudState) -> (Vec<HudVertex>, Vec<u32>) {
    use crate::statistics::{translated, ITEM_COLUMN_KEYS};
    let view = &state.statistics;
    let layout = super::screens::statistics_layout(w, h, view.tab);
    let p = layout.panel;
    let white = [1.0, 1.0, 1.0, 1.0];
    let mut out = (Vec::new(), Vec::new());
    push_quad(&mut out, 0.0, 0.0, w as f32, h as f32, [0.0, 0.0, 0.0, 0.8], w, h);
    push_quad(&mut out, p.x, p.y, p.x + p.width, p.y + p.height, [0.12, 0.12, 0.14, 0.96], w, h);
    let title = translated("gui.stats");
    push_text(&mut out, w as f32 * 0.5 - text_width(&title, 2.0) * 0.5, p.y + 10.0, &title, 2.0, white, w, h);
    for (id, key) in ["stat.generalButton", "stat.itemsButton", "stat.mobsButton"].iter().enumerate() {
        let r = layout.tabs[id];
        let selected = view.tab == id;
        push_quad(&mut out, r.x, r.y, r.x + r.width, r.y + r.height,
            if selected { [0.35, 0.35, 0.42, 1.0] } else { [0.20, 0.20, 0.24, 1.0] }, w, h);
        let label = fit_text(&translated(key), r.width - 8.0, 1.5);
        push_text(&mut out, r.x + 6.0, r.y + 7.0, &label, 1.5, white, w, h);
    }
    let done = layout.done;
    push_quad(&mut out, done.x, done.y, done.x + done.width, done.y + done.height, [0.30, 0.30, 0.36, 1.0], w, h);
    push_text(&mut out, done.x + 10.0, done.y + 7.0, &translated("gui.done"), 1.5, white, w, h);
    let mut tooltip: Option<String> = None;
    if view.tab == 1 && !view.loading {
        for (column, key) in ITEM_COLUMN_KEYS.iter().enumerate() {
            let r = layout.columns[column];
            let title = translated(key);
            let marked = if view.sort_column == Some(column) {
                format!("{} {}", if view.sort_order < 0 { "v" } else { "^" }, title)
            } else { title.clone() };
            push_text(&mut out, r.x + 3.0, r.y + 7.0, &fit_text(&marked, r.width - 6.0, 1.0), 1.0, white, w, h);
            if r.contains(state.cursor) { tooltip = Some(title); }
        }
    }
    let rows = view.rows();
    let scroll = view.scroll.min(rows.len().saturating_sub(layout.visible_rows));
    if view.loading || !view.available || rows.is_empty() {
        let text = if view.loading { translated("multiplayer.downloadingStats") }
            else if !view.available { "Statistics are unavailable for this connection".to_owned() }
            else { translated("gui.stats.none_found") };
        push_text(&mut out, p.x + 16.0, layout.rows_y + 12.0, &fit_text(&text, p.width - 32.0, 1.5), 1.5, white, w, h);
    }
    for (visible, row) in rows.iter().skip(scroll).take(layout.visible_rows).enumerate() {
        let y = layout.rows_y + visible as f32 * layout.row_height;
        if visible % 2 == 0 {
            push_quad(&mut out, p.x + 2.0, y, p.x + p.width - 8.0, y + layout.row_height, [0.20, 0.20, 0.23, 0.6], w, h);
        }
        if let Some(item) = row.item {
            draw_item(&mut out, (p.x + 4.0, y + 3.0, 20.0, 20.0), &crate::inventory::Stack::of(item, 1), &state.registry_context, state.animation_tick, w, h);
        }
        let label_width = if view.tab == 1 { p.width * 0.25 - 32.0 } else { p.width * 0.6 - 20.0 };
        let label_x = p.x + if row.item.is_some() { 28.0 } else { 8.0 };
        push_text(&mut out, label_x, y + 7.0, &fit_text(&row.label, label_width, 1.25), 1.25, white, w, h);
        if view.tab == 1 {
            for (column, value) in row.values.iter().enumerate() {
                let r = layout.columns[column];
                let shown = fit_text(value, r.width - 8.0, 1.0);
                push_text(&mut out, r.x + r.width - 6.0 - text_width(&shown, 1.0), y + 8.0, &shown, 1.0, white, w, h);
            }
        } else if view.tab == 2 {
            let killed = format!("{}: {}", translated("stat_type.minecraft.killed"), row.values[0]);
            let killed_by = format!("{}: {}", translated("stat_type.minecraft.killed_by"), row.values[1]);
            push_text(&mut out, p.x + p.width * 0.60, y + 3.0, &fit_text(&killed, p.width * 0.39 - 8.0, 1.0), 1.0, white, w, h);
            push_text(&mut out, p.x + p.width * 0.60, y + 21.0, &fit_text(&killed_by, p.width * 0.39 - 8.0, 1.0), 1.0, white, w, h);
        } else {
            let value = &row.values[0];
            push_text(&mut out, p.x + p.width - 16.0 - text_width(value, 1.25), y + 7.0, value, 1.25, white, w, h);
        }
        if state.cursor.0 >= p.x && state.cursor.0 <= p.x + p.width && state.cursor.1 >= y && state.cursor.1 < y + layout.row_height {
            tooltip = Some(format!("{}: {}", row.label, row.values.join(" / ")));
        }
    }
    if rows.len() > layout.visible_rows {
        let track = layout.visible_rows as f32 * layout.row_height;
        let thumb = (track * layout.visible_rows as f32 / rows.len() as f32).max(12.0);
        let y = layout.rows_y + (track - thumb) * scroll as f32 / (rows.len() - layout.visible_rows) as f32;
        push_quad(&mut out, p.x + p.width - 6.0, y, p.x + p.width - 2.0, y + thumb, [0.65, 0.65, 0.69, 1.0], w, h);
    }
    if let Some(text) = tooltip {
        let text = fit_text(&text, (w as f32 - 32.0).max(32.0), 1.0);
        let width = text_width(&text, 1.0) + 12.0;
        let x = (state.cursor.0 + 12.0).min(w as f32 - width - 4.0).max(0.0);
        let y = (state.cursor.1 + 14.0).min(h as f32 - 24.0).max(0.0);
        push_quad(&mut out, x, y, x + width, y + 22.0, [0.06, 0.02, 0.12, 0.98], w, h);
        push_text(&mut out, x + 6.0, y + 6.0, &text, 1.0, white, w, h);
    }
    out
}

fn draw_experience_bar(out: &mut (Vec<HudVertex>, Vec<u32>), w: u32, h: u32,
                       experience: crate::game::ExperienceState, requested_scale: u8) {
    let mut max_scale = 1u32;
    while w / (max_scale + 1) >= 320 && h / (max_scale + 1) >= 240 { max_scale += 1; }
    let scale = if requested_scale == 0 { max_scale } else { u32::from(requested_scale).clamp(1, max_scale) } as f32;
    let gui_w = w.div_ceil(scale as u32);
    let gui_h = h.div_ceil(scale as u32);
    let x = ((gui_w.saturating_sub(182)) / 2) as f32 * scale;
    let y = gui_h.saturating_sub(29) as f32 * scale;
    let _ = draw_gui_sprite(out, "hud/experience_bar_background",
        (x, y, x + 182.0 * scale, y + 5.0 * scale), Some((182, 5)), w, h);
    let progress = experience.progress.clamp(0.0, 1.0);
    let progress_width = (progress * 183.0) as u32;
    if progress_width > 0 {
        let _ = draw_gui_sprite(out, "hud/experience_bar_progress",
            (x, y, x + progress_width as f32 * scale, y + 5.0 * scale),
            Some((progress_width.min(182), 5)), w, h);
    }
    if experience.level > 0 {
        let arg = experience.level.to_string();
        let Some(label) = crate::lang::translate_with_args("gui.experience.level", &[arg]) else { return; };
        let text_w = text_width(&label, scale);
        let text_x = (gui_w as f32 * scale - text_w) / 2.0;
        let text_y = gui_h.saturating_sub(35) as f32 * scale;
        for (dx, dy) in [(scale, 0.0), (-scale, 0.0), (0.0, scale), (0.0, -scale)] {
            push_text(out, text_x + dx, text_y + dy, &label, scale, [0.0, 0.0, 0.0, 1.0], w, h);
        }
        push_text(out, text_x, text_y, &label, scale, [0.50, 1.0, 0.13, 1.0], w, h);
    }
}

// ── E68: inventory + container window drawing ──────────────────────────────

/// Draw actual generated layers in model order, or the explicit missing sprite.
fn draw_item(out:&mut(Vec<HudVertex>,Vec<u32>),rect:(f32,f32,f32,f32),stack:&crate::inventory::Stack,registry:&component_core::registry_context::RegistryContext,tick:u64,w:u32,h:u32){
    let icons=super::item_icons::global();
    let (sprites,colors)=icons.stack_icon_in_context_at_tick(stack,Some(registry),tick);
    for (sprite,argb) in sprites.iter().zip(colors){
        let(uv0,uv1)=icons.uv(*sprite);
        let color=[((argb>>16)&255)as f32/255.0,((argb>>8)&255)as f32/255.0,(argb&255)as f32/255.0,(argb>>24)as f32/255.0];
        push_textured_quad(out,rect.0,rect.1,rect.2,rect.3,color,w,h,uv0,uv1);
    }
}

fn draw_window_item_count(out: &mut (Vec<HudVertex>, Vec<u32>), x: f32, y: f32,
                          label: &str, scale: f32, w: u32, h: u32) {
    push_text(out, x + scale, y + scale, label, scale,
              [63.0 / 255.0, 63.0 / 255.0, 63.0 / 255.0, 1.0], w, h);
    push_text(out, x, y, label, scale, [1.0; 4], w, h);
}

fn draw_gui_sprite(out: &mut (Vec<HudVertex>, Vec<u32>), key: &str,
                   dest: (f32, f32, f32, f32), crop: Option<(u32, u32)>, w: u32, h: u32) -> bool {
    let crop = crop.map(|(width, height)| (0, 0, width, height));
    draw_gui_sprite_crop(out, key, dest, crop, w, h)
}

fn draw_gui_sprite_crop(out: &mut (Vec<HudVertex>, Vec<u32>), key: &str,
                        dest: (f32, f32, f32, f32),
                        crop: Option<(u32, u32, u32, u32)>, w: u32, h: u32) -> bool {
    let icons = super::item_icons::global();
    let Some(mut sprite) = icons.gui_sprite(key) else { return false };
    if let Some((crop_x, crop_y, crop_w, crop_h)) = crop {
        if crop_w == 0 || crop_h == 0 || crop_x.checked_add(crop_w).is_none_or(|right| right > sprite.width)
            || crop_y.checked_add(crop_h).is_none_or(|bottom| bottom > sprite.height) { return false; }
        sprite.x += crop_x;
        sprite.y += crop_y;
        sprite.width = crop_w;
        sprite.height = crop_h;
    }
    let (uv0, uv1) = icons.uv(sprite);
    push_textured_quad(out, dest.0, dest.1, dest.2, dest.3, [1.0; 4], w, h, uv0, uv1);
    true
}

fn draw_window_stack(out: &mut (Vec<HudVertex>, Vec<u32>), rect: (f32, f32, f32, f32),
                     stack: Option<&crate::inventory::Stack>, hover: bool, scale: f32,
                     registry: &component_core::registry_context::RegistryContext,
                     tick: u64, w: u32, h: u32) {
    if let Some(stack) = stack.filter(|stack| stack.count > 0) {
        let icon = (rect.0 + scale, rect.1 + scale, rect.2 - scale, rect.3 - scale);
        draw_item(out, icon, stack, registry, tick, w, h);
        draw_durability_bar(out, icon, stack, w, h);
        if stack.count > 1 {
            let label = stack.count.to_string();
            let text_scale = scale;
            let tw = text_width(&label, text_scale);
            draw_window_item_count(out, icon.2 + scale - tw, icon.1 + 9.0 * scale,
                                   &label, text_scale, w, h);
        }
    }
    if hover {
        let edge = scale.max(1.0);
        let color = [1.0, 1.0, 1.0, 0.85];
        push_quad(out, rect.0, rect.1, rect.2, rect.1 + edge, color, w, h);
        push_quad(out, rect.0, rect.3 - edge, rect.2, rect.3, color, w, h);
        push_quad(out, rect.0, rect.1, rect.0 + edge, rect.3, color, w, h);
        push_quad(out, rect.2 - edge, rect.1, rect.2, rect.3, color, w, h);
    }
}

fn draw_window_slot_highlight(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    rect: (f32, f32, f32, f32),
    scale: f32,
    sprite: &str,
    w: u32,
    h: u32,
) {
    let x = rect.0 - 3.0 * scale;
    let y = rect.1 - 3.0 * scale;
    let _ = draw_gui_sprite(out, sprite,
        (x, y, x + 24.0 * scale, y + 24.0 * scale), Some((24, 24)), w, h);
}

fn draw_durability_bar(out: &mut (Vec<HudVertex>, Vec<u32>), rect: (f32, f32, f32, f32), stack: &crate::inventory::Stack, w: u32, h: u32) {
    let Some(bar) = stack.durability_bar() else { return; };
    let sx = (rect.2 - rect.0) / 16.0;
    let sy = (rect.3 - rect.1) / 16.0;
    let x = rect.0 + 2.0 * sx;
    let y = rect.1 + 13.0 * sy;
    push_quad(out, x, y, x + 13.0 * sx, y + 2.0 * sy, [0.0, 0.0, 0.0, 1.0], w, h);
    if bar.width != 0 {
        let color = [((bar.color_rgb >> 16) & 255) as f32 / 255.0, ((bar.color_rgb >> 8) & 255) as f32 / 255.0, (bar.color_rgb & 255) as f32 / 255.0, 1.0];
        push_quad(out, x, y, x + bar.width as f32 * sx, y + sy, color, w, h);
    }
}

/// One slot: background, item layers, count, durability and highlight.
fn draw_slot(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    rect: (f32, f32, f32, f32),
    stack: Option<&crate::inventory::Stack>,
    bg: [f32; 4],
    highlight: bool,
    registry: &component_core::registry_context::RegistryContext,
    w: u32,
    h: u32,
    tick: u64,
) {
    let (x0, y0, x1, y1) = rect;
    push_quad(out, x0, y0, x1, y1, bg, w, h);
    if let Some(stack) = stack {
        let count = stack.count;
        if count > 0 {
            let pad = 6.0;
            let icon = (x0+pad,y0+pad,x1-pad,y1-pad);
            draw_item(out,icon,stack,registry,tick,w,h);
            draw_durability_bar(out, icon, stack, w, h);
            if count > 1 {
                let label = format!("{}", count);
                let tw = text_width(&label, 1.5);
                push_quad(out, x1 - tw - 4.0, y1 - 14.0, x1 - 1.0, y1 - 1.0,
                          [0.0, 0.0, 0.0, 0.6], w, h);
                push_text(out, x1 - tw - 3.0, y1 - 13.0, &label, 1.5,
                          [1.0, 1.0, 1.0, 0.98], w, h);
            }
        }
    }
    if highlight {
        let t = 2.0;
        let c = [1.0, 1.0, 1.0, 0.85];
        push_quad(out, x0, y0, x1, y0 + t, c, w, h);
        push_quad(out, x0, y1 - t, x1, y1, c, w, h);
        push_quad(out, x0, y0, x0 + t, y1, c, w, h);
        push_quad(out, x1 - t, y0, x1, y1, c, w, h);
    }
}

/// `Mth.hsvToRgb(h, 1, 1)` for the durability bar hue sweep.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let h = (h.fract() * 6.0).max(0.0);
    let i = h.floor();
    let f = h - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i as i32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

fn draw_hotbar_items(out: &mut (Vec<HudVertex>, Vec<u32>), w: u32, h: u32, state: &HudState) {
    let slot_pitch = SLOT_PX + SLOT_GAP_PX;
    let bar_w = HOTBAR_SLOTS as f32 * SLOT_PX + (HOTBAR_SLOTS as f32 - 1.0) * SLOT_GAP_PX;
    let bar_x = w as f32 / 2.0 - bar_w / 2.0;
    let bar_y = h as f32 - HOTBAR_BOTTOM_OFFSET_PX;
    for i in 0..HOTBAR_SLOTS {
        let stack = state.hotbar.get(i).and_then(Option::as_ref);
        if stack.is_none() {
            continue;
        }
        let x = bar_x + i as f32 * slot_pitch;
        draw_slot(out, (x, bar_y, x + SLOT_PX, bar_y + SLOT_PX), stack,
                  [0.0, 0.0, 0.0, 0.0], false, &state.registry_context, w, h, state.animation_tick);
    }
}

fn draw_window(
    out: &mut (Vec<HudVertex>, Vec<u32>),
    w: u32,
    h: u32,
    panel: &WindowPanel,
    cursor: (f32, f32),
    registry: &component_core::registry_context::RegistryContext,
    tick: u64,
) {
    let layout = crate::inventory::WindowLayout::for_menu(panel.menu_type, panel.container_slots, (w, h));
    let p = layout.panel;
    push_in_game_backdrop(out, w, h);
    let native_generic = crate::inventory::WindowLayout::is_native_generic_menu(
        panel.menu_type,
        panel.container_slots,
    );
    let native_core = matches!(panel.menu_type, 11 | 12 | 14);
    if native_generic {
        let scale = p.w / 176.0;
        let rows = panel.menu_type + 1;
        let upper_h = 18 * rows + 17;
        let _ = draw_gui_sprite_crop(out, "container/generic_54",
            (p.x, p.y, p.x + 176.0 * scale, p.y + upper_h as f32 * scale),
            Some((0, 0, 176, upper_h)), w, h);
        let lower_y = p.y + upper_h as f32 * scale;
        let _ = draw_gui_sprite_crop(out, "container/generic_54",
            (p.x, lower_y, p.x + 176.0 * scale, lower_y + 96.0 * scale),
            Some((0, 126, 176, 96)), w, h);
        let label_color = [64.0 / 255.0, 64.0 / 255.0, 64.0 / 255.0, 1.0];
        push_text(out, p.x + 8.0 * scale, p.y + 6.0 * scale, &panel.title, scale,
                  label_color, w, h);
        let inventory_label = crate::lang::translate("container.inventory").unwrap_or("Inventory");
        push_text(out, p.x + 8.0 * scale, p.y + (20 + 18 * rows) as f32 * scale,
                  inventory_label, scale, label_color, w, h);
    } else if native_core {
        let key = match panel.menu_type {
            crate::inventory::BREWING_MENU_TYPE => "container/brewing_stand",
            12 => "container/crafting_table",
            _ => "container/furnace",
        };
        if !draw_gui_sprite(out, key, (p.x, p.y, p.x + p.w, p.y + p.h), Some((176, 166)), w, h) {
            push_quad(out, p.x, p.y, p.x + p.w, p.y + p.h, [0.16, 0.16, 0.18, 0.95], w, h);
        }
        let scale = p.w / 176.0;
        let title_x = if panel.menu_type == 12 {
            p.x + 29.0 * scale
        } else {
            p.x + (176.0 * scale - text_width(&panel.title, scale)) / 2.0
        };
        push_text(out, title_x, p.y + 6.0 * scale, &panel.title, scale,
                  [0.25, 0.25, 0.25, 1.0], w, h);
        push_text(out, p.x + 8.0 * scale, p.y + 72.0 * scale, "Inventory", scale,
                  [0.25, 0.25, 0.25, 1.0], w, h);
        if panel.menu_type == crate::inventory::BREWING_MENU_TYPE {
            if let (Some(remaining), Some(total)) = (panel.brewing_data[0], panel.brewing_data[2]) {
                let total = total.max(0) as f32;
                let progress = if total > 0.0 {
                    ((total - remaining.max(0) as f32) / total).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let width = progress.mul_add(9.0, 0.0).ceil() as u32;
                if width > 0 {
                    let x = p.x + 97.0 * scale;
                    let y = p.y + 16.0 * scale;
                    let _ = draw_gui_sprite_crop(out, "container/brewing_stand/brew_progress",
                        (x, y, x + width as f32 * scale, y + 28.0 * scale),
                        Some((0, 0, width, 28)), w, h);
                }
            }
        }
        if panel.menu_type == 14 {
            if let (Some(lit_value), Some(duration_value)) = (panel.furnace_data[0], panel.furnace_data[1]) {
                let lit = lit_value.max(0) as f32;
                let duration = duration_value.max(0) as f32;
                let lit_progress = (lit / if duration > 0.0 { duration } else { 200.0 }).clamp(0.0, 1.0);
                if lit > 0.0 {
                    let flame_height = ((lit_progress * 13.0).ceil() as u32 + 1).min(14);
                    let flame_y = 14 - flame_height;
                    let x = p.x + 56.0 * scale;
                    let y = p.y + (36.0 + flame_y as f32) * scale;
                    let _ = draw_gui_sprite_crop(out, "container/furnace/lit_progress",
                        (x, y, x + 14.0 * scale, y + flame_height as f32 * scale),
                        Some((0, flame_y, 14, flame_height)), w, h);
                }
            }
            if let (Some(cooking_value), Some(total_value)) = (panel.furnace_data[2], panel.furnace_data[3]) {
                let cooking = cooking_value.max(0) as f32;
                let total = total_value.max(0) as f32;
                let burn_width = if total > 0.0 && cooking > 0.0 {
                    (cooking / total).clamp(0.0, 1.0).mul_add(24.0, 0.0).ceil() as u32
                } else { 0 };
                if burn_width > 0 {
                    let x = p.x + 79.0 * scale;
                    let y = p.y + 34.0 * scale;
                    let _ = draw_gui_sprite(out, "container/furnace/burn_progress",
                        (x, y, x + burn_width as f32 * scale, y + 16.0 * scale),
                        Some((burn_width.min(24), 16)), w, h);
                }
            }
        }
    } else {
        push_quad(out, p.x, p.y, p.x + p.w, p.y + p.h, [0.16, 0.16, 0.18, 0.95], w, h);
        push_text(out, layout.title.x + 2.0, layout.title.y, &panel.title, 2.0,
                  [1.0, 1.0, 1.0, 0.96], w, h);
    }
    if panel.menu_type == 24 {
        if let Some((previous, next)) = layout.recipe_buttons {
            for (rect, label) in [(previous, "PREV"), (next, "NEXT")] {
                let hovered = rect.contains(cursor.0, cursor.1);
                let shade = if hovered { 0.34 } else { 0.24 };
                push_quad(out, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h,
                          [shade, shade, shade + 0.03, 0.98], w, h);
                push_text(out, rect.x + 4.0, rect.y + rect.h * 0.38, label, 1.25,
                          [1.0, 1.0, 1.0, 0.98], w, h);
            }
            let selected = match panel.selected_recipe {
                Some(index) if index >= 0 => format!("RECIPE {}", index + 1),
                _ => "RECIPE --".to_string(),
            };
            push_text(out, previous.x, previous.y + previous.h + 4.0, &selected, 1.25,
                      [0.92, 0.92, 0.95, 0.96], w, h);
        }
    }
    if panel.menu_type == crate::inventory::ENCHANTMENT_MENU_TYPE {
        if let Some(buttons) = layout.enchant_buttons {
            let lapis = panel.slots.get(1).and_then(Option::as_ref).map(|stack| stack.count).unwrap_or(0);
            for (index, rect) in buttons.iter().enumerate() {
                let cost = panel.enchanting_data[index].unwrap_or(0).max(0);
                let hovered = rect.contains(cursor.0, cursor.1);
                let enabled = cost > 0 && lapis >= index as u32 + 1;
                let shade = match (enabled, hovered) {
                    (true, true) => [0.34, 0.30, 0.52, 0.98],
                    (true, false) => [0.24, 0.21, 0.40, 0.98],
                    (false, _) => [0.18, 0.18, 0.19, 0.98],
                };
                push_quad(out, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h, shade, w, h);
                let label = if cost > 0 {
                    format!("{}  [{}]", index + 1, cost)
                } else {
                    format!("{}  --", index + 1)
                };
                push_text(out, rect.x + rect.w - text_width(&label, 1.25) - 4.0,
                          rect.y + rect.h * 0.36, &label, 1.25,
                          [1.0, 1.0, 1.0, if cost > 0 { 0.98 } else { 0.45 }], w, h);
            }
        }
    }
    let hover = layout.slot_at(cursor.0, cursor.1);
    let scale = if native_core || native_generic { p.w / 176.0 } else { 1.0 };
    if native_generic {
        if let Some((_, rect)) = layout.slots.iter().find(|(slot, _)| hover == Some(*slot)) {
            draw_window_slot_highlight(
                out,
                (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h),
                scale,
                "container/slot_highlight_back",
                w,
                h,
            );
        }
    }
    for (slot, r) in &layout.slots {
        let stack = panel.slots.get(*slot as usize).and_then(Option::as_ref);
        if native_core || native_generic {
            draw_window_stack(out, (r.x, r.y, r.x + r.w, r.y + r.h), stack,
                              hover == Some(*slot) && !native_generic, scale, registry, tick, w, h);
        } else {
            draw_slot(out, (r.x, r.y, r.x + r.w, r.y + r.h), stack,
                      [0.07, 0.07, 0.08, 0.85], hover == Some(*slot), registry, w, h, tick);
        }
        // Separator row between the container grid and the player inventory.
        if !native_core && !native_generic && *slot as usize == panel.container_slots - 1 {
            push_quad(out, p.x + 10.0, r.y + r.h + 5.0, p.x + p.w - 10.0, r.y + r.h + 7.0,
                      [0.35, 0.35, 0.38, 0.9], w, h);
        }
    }
    if native_generic {
        if let Some((_, rect)) = layout.slots.iter().find(|(slot, _)| hover == Some(*slot)) {
            draw_window_slot_highlight(
                out,
                (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h),
                scale,
                "container/slot_highlight_front",
                w,
                h,
            );
        }
    }
    if let Some(stack) = panel.carried.as_ref() {
        let count = stack.count;
        let s = if native_core || native_generic { scale * 16.0 } else { 32.0 };
        let (cx, cy) = cursor;
        let icon = (cx-s/2.0,cy-s/2.0,cx+s/2.0,cy+s/2.0);
        draw_item(out,icon,stack,registry,tick,w,h);
        draw_durability_bar(out, icon, stack, w, h);
        if count > 1 {
            if native_generic {
                let label = count.to_string();
                let text_w = text_width(&label, scale);
                draw_window_item_count(out, icon.2 + scale - text_w, icon.1 + 9.0 * scale,
                                       &label, scale, w, h);
            } else {
                push_text(out, cx + s / 2.0 - 8.0, cy + s / 2.0 - 12.0, &format!("{}", count),
                          1.5, [1.0, 1.0, 1.0, 0.98], w, h);
            }
        }
    }
    if !native_core && !native_generic {
        push_text(out, p.x + 10.0, p.y + p.h + 4.0,
                  "LEFT PICK  RIGHT ONE  SHIFT MOVE  ESC CLOSE", 1.5,
                  [0.85, 0.85, 0.9, 0.9], w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_world_rows_display_the_saved_preset() {
        assert_eq!(menu_item_count(7, false), 7);
        assert_eq!(menu_item_count(0, true), 2);
        let mut row = LocalWorldRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "Preset World".into(),
            world_preset: crate::local_worlds::LocalWorldPreset::Normal,
        };
        assert_eq!(row.display_name(), "Preset World  |  DEFAULT");
        row.world_preset = crate::local_worlds::LocalWorldPreset::Flat;
        assert_eq!(row.display_name(), "Preset World  |  FLAT");
    }

    #[test]
    fn creative_layout_uses_vanilla_logical_slots_and_auto_scale() {
        let at_1024 = CreativeLayout::for_viewport(1024, 768, 0);
        assert_eq!(at_1024.scale, 3);
        assert_eq!(at_1024.grid_slot(0).w, 54.0);
        assert_eq!(at_1024.grid_slot(8).x - at_1024.grid_slot(7).x, 54.0);
        assert_eq!(at_1024.grid_slot(9).y - at_1024.grid_slot(0).y, 54.0);
        assert_eq!(at_1024.panel, CreativeRect { x: 219.0, y: 180.0, w: 585.0, h: 408.0 });
        assert_eq!(at_1024.grid_slot(0), CreativeRect { x: 243.0, y: 231.0, w: 54.0, h: 54.0 });
        assert_eq!((at_1024.grid_slot(0).x + 3.0, at_1024.grid_slot(0).y + 3.0), (246.0, 234.0));
        assert_eq!(at_1024.search_field, CreativeRect { x: 465.0, y: 198.0, w: 240.0, h: 27.0 });
        assert_eq!(at_1024.hotbar_slot(0), CreativeRect { x: 243.0, y: 513.0, w: 54.0, h: 54.0 });
        assert_eq!((at_1024.hotbar_slot(0).x + 3.0, at_1024.hotbar_slot(0).y + 3.0), (246.0, 516.0));

        let at_854 = CreativeLayout::for_viewport(854, 480, 0);
        assert_eq!(at_854.scale, 2);
        assert_eq!(at_854.grid_slot(0).w, 36.0);
        assert_eq!(at_854.hotbar_slot(0).w, 36.0);
        assert_eq!(at_854.panel, CreativeRect { x: 232.0, y: 104.0, w: 390.0, h: 272.0 });
    }

    #[test]
    fn creative_tabs_use_native_rows_columns_and_right_alignment() {
        let layout = CreativeLayout::for_viewport(1024, 768, 0);
        let first = layout.tab_rect("TOP", 0, false);
        let last_left = layout.tab_rect("TOP", 6, false);
        let last_right = layout.tab_rect("TOP", 6, true);
        let bottom = layout.tab_rect("BOTTOM", 0, false);
        assert!((last_left.x - first.x - 6.0 * 27.0 * 3.0).abs() < 0.01);
        assert!((last_right.x - (layout.panel.x + 169.0 * 3.0)).abs() < 0.01);
        assert_eq!(bottom.y, layout.panel.y + layout.panel.h);
        assert_eq!(layout.tab_art_rect("TOP", 0, false).y, layout.panel.y - 28.0 * 3.0);
        assert_eq!(layout.tab_hover_rect("TOP", 0, false).x, first.x + 6.0);
        assert_eq!(first.w, 78.0);
        assert_eq!(first.h, 96.0);
        assert_eq!(layout.tab_hover_rect("TOP", 0, false).w, 69.0);
    }

    /// Evidence pin: WGSL compiles to SPIR-V (CPU, no device needed).
    #[test]
    fn e250_texture_batches_keep_painter_order_and_coalesce_adjacent_sources(){
        let font=HudVertex{pos:[0.0;2],color:[1.0;4],tex:[0.0;3]};let item=HudVertex{tex:[0.0,0.0,-1.0],..font};let vertices=[font,font,font,item,item,item];
        let indices=[0,1,2,0,2,1,3,4,5,0,1,2];
        assert_eq!(texture_batches(&vertices,&indices).unwrap(),vec![TextureBatch{item:false,first:0,count:6},TextureBatch{item:true,first:6,count:3},TextureBatch{item:false,first:9,count:3}]);
        assert!(texture_batches(&vertices,&[]).unwrap().is_empty());
    }
    #[test]
    fn e250_texture_batches_reject_mixed_or_invalid_triangles(){
        let font=HudVertex{pos:[0.0;2],color:[1.0;4],tex:[0.0;3]};let item=HudVertex{tex:[0.0,0.0,-1.0],..font};
        assert!(texture_batches(&[font,item],&[0,0,1]).is_err());assert!(texture_batches(&[font],&[0,0,2]).is_err());assert!(texture_batches(&[font],&[0]).is_err());
    }

    #[test]
    fn e250_item_slots_use_texture_coordinates_instead_of_solid_swatch(){
        let mut state=HudState::default();state.hotbar=vec![Some(crate::inventory::Stack::of(1050,1))];
        let(vertices,_)=build_hud_ex(1024,768,&state);
        assert!(vertices.iter().any(|vertex|vertex.tex[2]<0.0),"item slot contains no item texture draw");
    }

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

    /// Vertex layout includes UV/layer at24, shared by Rust and Vulkan attributes.
    #[test]
    fn hud_vertex_layout_is_36_bytes() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<HudVertex>(), 36);
        assert_eq!(offset_of!(HudVertex, pos), 0);
        assert_eq!(offset_of!(HudVertex, color), 8);
        assert_eq!(offset_of!(HudVertex, tex), 24);
    }

    /// Geometry: crosshair = 2 quads, hotbar = 1 backdrop + 9 slots = 12
    /// quads total → 56 vertices, 84 indices. 像素行 0（顶部）必须映到
    /// **NDC y=+1** —— 这个渲染目标 NDC +Y 在图像顶部（E123 实测）。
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
        assert_eq!(v[0].pos, [-1.0, 1.0], "pixel (0,0) must be NDC top-left");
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
        // 逆映射：像素 = (1 - ndc) * 0.5 * full（顶部是 +1）。
        let back_px_x = |ndc: f32, full: u32| (ndc + 1.0) * 0.5 * full as f32;
        let back_px_y = |ndc: f32, full: u32| (1.0 - ndc) * 0.5 * full as f32;
        let x0 = back_px_x(slot0[0].pos[0], w);
        let y0 = back_px_y(slot0[0].pos[1], h);
        let x1 = back_px_x(slot0[2].pos[0], w);
        let y1 = back_px_y(slot0[2].pos[1], h);
        assert!(((x1 - x0) - SLOT_PX).abs() < 0.01, "slot width {x1}-{x0}");
        assert!(((y1 - y0).abs() - SLOT_PX).abs() < 0.01, "slot height {y1}-{y0}");
        // 快捷栏贴着窗口底部：整条至少有一半落在下半屏。
        assert!(y0.max(y1) > h as f32 * 0.5, "hotbar must sit near the bottom");
        // 槽位纵向从 (h - offset) 到 (h - offset + SLOT_PX)。
        let expect_bottom = h as f32 - HOTBAR_BOTTOM_OFFSET_PX + SLOT_PX;
        assert!((y0.max(y1) - expect_bottom).abs() < 0.01,
                "hotbar bottom edge {} vs {}", y0.max(y1), expect_bottom);
    }

    // ---- C4-2 (E61) ------------------------------------------------------
    #[test]
    fn glyphs_are_5x7_and_lowercase_maps_to_uppercase() {
        assert_eq!(glyph_for('A'), glyph_for('a'));
        assert_eq!(glyph_for('A')[3], 0x1F);
        assert_eq!(glyph_for(' '), [0u8; 7]);
        assert_eq!(text_width("abcd", 2.0), 48.0);
        // unknown chars are blank but still advance the cursor
        assert_eq!(glyph_for('@'), [0u8; 7]);
    }

    #[test]
    fn text_geometry_preserves_the_source_glyph_pixel_area() {
        let mut out = (Vec::new(), Vec::new());
        let area = if let Some(glyph) = super::super::font::global().and_then(|font| font.glyph('I')) {
            glyph.rows.iter().map(|row| row.count_ones()).sum::<u32>() as f32
                * glyph.pixel_scale * glyph.pixel_scale * 4.0
        } else {
            glyph_for('I').iter().map(|row| row.count_ones()).sum::<u32>() as f32 * 4.0
        };
        push_text(&mut out, 0.0, 0.0, "I", 2.0, [1.0; 4], 800, 600);
        let actual: f32 = out.0.chunks_exact(4).map(|quad| {
            let area = ((quad[2].pos[0] - quad[0].pos[0]) * 400.0
                * (quad[2].pos[1] - quad[0].pos[1]) * 300.0).abs();
            let Some(atlas) = super::super::font_atlas::global() else { return area; };
            let w = ((quad[2].tex[0]-quad[0].tex[0])*atlas.side as f32).round() as u32;
            let h = ((quad[2].tex[1]-quad[0].tex[1])*atlas.side as f32).round() as u32;
            if w == 0 || h == 0 { return area; }
            let mut ink = 0;
            for y in 0..h { for x in 0..w {
                let uv = [quad[0].tex[0]+(x as f32+0.5)/atlas.side as f32,
                          quad[0].tex[1]+(y as f32+0.5)/atlas.side as f32,quad[0].tex[2]];
                ink += (atlas.sample(uv) != 0) as u32;
            }}
            area * ink as f32 / (w*h) as f32
        }).sum();
        assert!((actual - area).abs() < 0.01, "glyph pixel area {actual} != {area}");
        assert_eq!(out.1.len(), out.0.len() / 4 * 6);
    }

    #[test]
    fn game_mode_hud_stats_are_present_only_when_enabled() {
        let mut creative = HudState::default();
        creative.show_survival_stats = false;
        let hidden = build_hud_ex(1024, 768, &creative);
        let base = build_base(1024, 768, 0);
        assert_eq!(hidden.0.len(), base.0.len());

        let survival = build_hud_ex(1024, 768, &HudState::default());
        assert!(survival.0.len() > base.0.len(), "health/hunger bars and text are drawn");
    }

    #[test]
    fn hidden_hud_suppresses_crosshair_hotbar_survival_bars_and_chat_history_but_keeps_debug() {
        let mut hidden = HudState { show_f3: true, f3_lines: vec!["DEBUG".into()], ..HudState::default() };
        hidden.client_options.hud_hidden = true;
        let hidden_geometry = build_hud_ex(1024, 768, &hidden);
        assert!(!hidden_geometry.0.is_empty(), "the debug overlay remains outside the hidden HUD layer");

        hidden.show_f3 = false;
        hidden.f3_lines.clear();
        hidden.chat_lines = vec!["HISTORY".into()];
        let hidden_geometry = build_hud_ex(1024, 768, &hidden);
        assert!(hidden_geometry.0.is_empty(), "crosshair, hotbar, survival bars, and chat history are hidden");

        hidden.chat_open = true;
        hidden.chat_input = "still an open screen".into();
        assert!(!build_hud_ex(1024, 768, &hidden).0.is_empty(), "an open chat screen remains visible");
    }

    #[test]
    fn full_hud_superset_of_base_and_grows_with_state() {
        let base = build_hud(1024, 768, 0);
        let plain = build_hud_ex(1024, 768, &HudState::default());
        assert!(plain.0.len() > base.0.len(), "health/hunger bars add quads");
        let mut s = HudState::default();
        s.show_f3 = true;
        s.f3_lines = vec!["XYZ 8.50 / 62.00 / 8.50".into(), "CHUNKS 25".into()];
        s.chat_open = true;
        s.chat_input = "HI".into();
        s.paused = true;
        let full = build_hud_ex(1024, 768, &s);
        assert!(full.0.len() > plain.0.len(), "F3/chat/menu add quads");
        assert_eq!(full.1.len(), full.0.len() / 4 * 6);
    }

    #[test]
    fn damage_and_menu_pages_change_geometry() {
        let mut s = HudState::default();
        s.health = 10.0;
        let half = build_hud_ex(1024, 768, &s);
        s.health = 20.0;
        let full = build_hud_ex(1024, 768, &s);
        assert_ne!(half.0.len(), full.0.len());
        let mut s2 = HudState::default();
        s2.paused = true;
        s2.menu_page = 1;
        let opts = build_hud_ex(1024, 768, &s2);
        s2.menu_page = 2;
        let list = build_hud_ex(1024, 768, &s2);
        assert_ne!(opts.0.len(), list.0.len());
        let mut pause = HudState::default();
        pause.paused = true;
        let normal = build_hud_ex(1024, 768, &pause);
        pause.pause_quit_confirm = true;
        let confirm = build_hud_ex(1024, 768, &pause);
        assert_ne!(normal.0.len(), confirm.0.len());
    }

    #[test]
    fn attack_and_use_cooldown_feedback_add_drawn_geometry() {
        let base = build_hud_ex(1024, 768, &HudState::default());
        let mut s = HudState::default();
        s.attack_cooldown_ticks = 12;
        let attack = build_hud_ex(1024, 768, &s);
        assert!(attack.0.len() > base.0.len(), "attack cooldown bar must draw");
        s.use_cooldown_ticks = 8;
        s.use_cooldown_group = "minecraft:ender_pearl".into();
        let both = build_hud_ex(1024, 768, &s);
        assert!(both.0.len() > attack.0.len(), "use cooldown bar must draw");
        assert_eq!(both.1.len(), both.0.len() / 4 * 6);
    }

    #[test]
    fn death_screen_adds_overlay_geometry_and_suppresses_the_pause_menu() {
        let alive = build_hud_ex(1024, 768, &HudState::default());
        let mut s = HudState::default();
        s.dead = true;
        s.death_message = "Steve was slain".into();
        let dead = build_hud_ex(1024, 768, &s);
        assert!(dead.0.len() > alive.0.len(), "the death overlay must draw");
        assert_eq!(dead.1.len(), dead.0.len() / 4 * 6);
        // The death screen replaces the pause menu, so a paused+dead state draws
        // the overlay rather than the pause panel.
        s.paused = true;
        let dead_paused = build_hud_ex(1024, 768, &s);
        assert_eq!(dead_paused.0.len(), dead.0.len(), "dead state suppresses the pause menu");
    }

    #[test]
    fn f3_overlay_grows_with_the_diagnostic_line_count() {
        let mut s = HudState::default();
        s.show_f3 = true;
        s.f3_lines = vec!["LINE A".into()];
        let one = build_hud_ex(1024, 768, &s);
        s.f3_lines = (0..9).map(|i| format!("LINE {i}")).collect();
        let nine = build_hud_ex(1024, 768, &s);
        assert!(nine.0.len() > one.0.len(), "more F3 lines draw more overlay geometry");
        assert_eq!(nine.1.len(), nine.0.len() / 4 * 6);
    }

    #[test]
    fn menu_hitboxes_match_drawn_rows_and_reject_outside_clicks() {
        let (w, h) = (800, 600);
        assert_eq!(menu_item_at(w, h, 0, false, (400.0, 230.0)), Some(0));
        assert_eq!(menu_item_at(w, h, 1, false, (400.0, 196.0)), Some(1));
        assert_eq!(menu_item_at(w, h, 2, false, (400.0, 298.0)), Some(2));
        assert_eq!(menu_item_at(w, h, 0, false, (100.0, 230.0)), None);
        assert_eq!(menu_item_at(w, h, 0, true, (400.0, 230.0)), Some(0));
        assert_eq!(menu_item_at(w, h, 0, true, (400.0, 264.0)), Some(1));
        let world_type = crate::renderer::screens::create_world_widgets(w, h).into_iter()
            .find(|widget| widget.id == crate::renderer::screens::CREATE_WORLD_WORLD_TYPE_WIDGET_ID).unwrap();
        assert_eq!(menu_item_at(w, h, 7, false, (world_type.bounds.x + 1.0, world_type.bounds.y + 1.0)), Some(crate::renderer::screens::CREATE_WORLD_WORLD_TYPE_WIDGET_ID));
    }

    #[test]
    fn fov_control_clamps_and_steps_in_five_degree_increments() {
        assert_eq!(adjust_fov(70.0, 1), 75.0);
        assert_eq!(adjust_fov(70.0, -1), 65.0);
        assert_eq!(adjust_fov(110.0, 1), 110.0);
        assert_eq!(adjust_fov(30.0, -1), 30.0);
    }
}

fn build_creative_inventory(width: u32, height: u32, state: &HudState) -> (Vec<HudVertex>, Vec<u32>) {
    let mut out = (Vec::new(), Vec::new());
    let layout = CreativeLayout::for_screen(width, height, state.client_options.gui_scale,
                                            state.creative.selected_tab == "minecraft:inventory");
    let s = layout.scale as f32;
    push_in_game_backdrop(&mut out, width, height);
    let panel = layout.panel;
    let Ok(catalog) = crate::creative_catalog::official() else {
        push_quad(&mut out, panel.x, panel.y, panel.x + panel.w, panel.y + panel.h,
                  [0.77, 0.77, 0.77, 1.0], width, height);
        push_text(&mut out, panel.x + 8.0 * s, panel.y + 24.0 * s,
                  "CREATIVE CATALOG UNAVAILABLE", s, [0.55, 0.05, 0.05, 1.0], width, height);
        return out;
    };
    let tab = catalog.all_tabs.iter().find(|tab| tab.key == state.creative.selected_tab)
        .or_else(|| catalog.all_tabs.iter().find(|tab| tab.key == "minecraft:search"));
    let Some(tab) = tab else { return out };

    // Vanilla extracts every unselected tab before the panel background, then
    // draws only the selected tab again over the panel's overlapping edge.
    for &index in &catalog.visible_tabs {
        let Some(candidate) = catalog.all_tabs.get(index) else { continue };
        if candidate.key != tab.key {
            draw_creative_tab_button(&mut out, &layout, candidate, false, state, width, height);
        }
    }
    let panel_key = match state.creative.selected_tab.as_str() {
        "minecraft:inventory" => "container/creative_inventory/tab_inventory",
        "minecraft:search" => "container/creative_inventory/tab_item_search",
        _ => "container/creative_inventory/tab_items",
    };
    if !draw_gui_sprite(&mut out, panel_key,
        (panel.x, panel.y, panel.x + panel.w, panel.y + panel.h), Some((195, 136)), width, height)
    {
        // Explicit resource-missing fallback. Normal 26.3 GUI assets are supplied
        // by the verified runtime GUI atlas; this branch remains diagnostic.
        push_quad(&mut out, panel.x - s, panel.y - s, panel.x + panel.w + s, panel.y + panel.h + s,
                  [0.08, 0.08, 0.09, 1.0], width, height);
        push_quad(&mut out, panel.x, panel.y, panel.x + panel.w, panel.y + panel.h,
                  [0.77, 0.77, 0.77, 1.0], width, height);
    }

    let hovered_tab = catalog.visible_tabs.iter().filter_map(|&index| catalog.all_tabs.get(index))
        .find(|candidate| layout.tab_hover_rect(&candidate.row, candidate.column, candidate.aligned_right)
            .contains(state.cursor.0, state.cursor.1));
    draw_creative_tab_button(&mut out, &layout, tab, true, state, width, height);

    if tab.show_title {
        push_text(&mut out, panel.x + 8.0 * s, panel.y + 6.0 * s, &tab.display_name, s,
                  [0.20, 0.20, 0.20, 1.0], width, height);
    }
    if tab.key == "minecraft:search" {
        let search = layout.search_field;
        let text = if state.creative.search.is_empty() { "" } else { &state.creative.search };
        push_text(&mut out, search.x, search.y, text, s,
                  [1.0, 1.0, 1.0, 1.0], width, height);
        if state.creative.search_focused && state.animation_tick % 20 < 10 {
            let caret_x = search.x + text_width(text, s).min(search.w - s);
            push_quad(&mut out, caret_x, search.y + s, caret_x + s, search.y + search.h,
                      [1.0, 1.0, 1.0, 1.0], width, height);
        }
    }

    if tab.key == "minecraft:inventory" {
        draw_creative_player_inventory(&mut out, width, height, &layout, state);
    } else {
        let entries: Vec<&crate::creative_catalog::CreativeStack> = if tab.key == "minecraft:search" {
            catalog.search_items(&state.creative.search)
        } else {
            tab.entries.iter().collect()
        };
        let total_rows = entries.len().div_ceil(9);
        let max_scroll = total_rows.saturating_sub(5);
        let first = state.creative.scroll_row.min(max_scroll) * 9;
        let hovered_grid = (0..45).find(|&i| layout.grid_slot(i).contains(state.cursor.0, state.cursor.1));
        for i in 0..45 {
            let rect = layout.grid_slot(i);
            let entry = entries.get(first + i).copied();
            draw_creative_slot(&mut out, rect, entry, hovered_grid == Some(i),
                               &state.registry_context, state.animation_tick, s, width, height);
        }
        draw_creative_scrollbar(&mut out, &layout, state.creative.scroll_row.min(max_scroll), max_scroll, width, height);
        draw_creative_hotbar(&mut out, width, height, &layout, state);
        if let Some(index) = hovered_grid {
            if let Some(entry) = entries.get(first + index) {
                let mut lines = vec![entry.display_name.clone()];
                for source_key in entry.search_tab_keys.iter().filter(|_| tab.key == "minecraft:search") {
                    if source_key == "minecraft:search" { continue; }
                    if let Some(source_tab) = catalog.all_tabs.iter().find(|candidate| candidate.key == *source_key) {
                        lines.push(source_tab.display_name.clone());
                    }
                }
                if !entry.unsupported_component_ids.is_empty() {
                    lines.push("Unavailable: unsupported component data".to_string());
                }
                let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                draw_creative_tooltip(&mut out, width, height, state.cursor, &line_refs, s);
            }
        }
    }

    if let Some(feedback) = state.creative.feedback.as_deref() {
        push_text(&mut out, panel.x + 8.0 * s, panel.y + panel.h - 9.0 * s, feedback, s,
                  [0.45, 0.05, 0.05, 1.0], width, height);
    }
    if let Some(candidate) = hovered_tab {
        draw_creative_tooltip(&mut out, width, height, state.cursor,
                              &[candidate.display_name.as_str()], s);
    }
    if let Some(carried) = state.creative.carried.as_ref() {
        let x = (state.cursor.0 + 10.0 * s).min(width as f32 - 18.0 * s);
        let y = (state.cursor.1 + 10.0 * s).min(height as f32 - 18.0 * s);
        draw_catalog_icon(&mut out, (x, y, x + 16.0 * s, y + 16.0 * s), carried,
                          &state.registry_context, state.animation_tick, width, height);
        if carried.count > 1 {
            push_text(&mut out, x + 8.0 * s, y + 9.0 * s, &carried.count.to_string(), s,
                      [1.0, 1.0, 1.0, 1.0], width, height);
        }
    } else if let Some(carried) = state.window.as_ref().and_then(|panel| panel.carried.as_ref()) {
        let x = (state.cursor.0 + 10.0 * s).min(width as f32 - 18.0 * s);
        let y = (state.cursor.1 + 10.0 * s).min(height as f32 - 18.0 * s);
        draw_item(&mut out, (x, y, x + 16.0 * s, y + 16.0 * s), carried,
                  &state.registry_context, state.animation_tick, width, height);
        if carried.count > 1 {
            push_text(&mut out, x + 8.0 * s, y + 9.0 * s, &carried.count.to_string(), s,
                      [1.0, 1.0, 1.0, 1.0], width, height);
        }
    }
    out
}

fn draw_creative_tab_button(out: &mut (Vec<HudVertex>, Vec<u32>), layout: &CreativeLayout,
                            tab: &crate::creative_catalog::CreativeTab, selected: bool,
                            state: &HudState, w: u32, h: u32) {
    let rect = layout.tab_art_rect(&tab.row, tab.column, tab.aligned_right);
    let row = tab.row.to_ascii_lowercase();
    let state_key = if selected { "selected" } else { "unselected" };
    let key = format!("container/creative_inventory/tab_{row}_{state_key}_{}", tab.column + 1);
    let hovered = layout.tab_hover_rect(&tab.row, tab.column, tab.aligned_right)
        .contains(state.cursor.0, state.cursor.1);
    if !draw_gui_sprite(out, &key, (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h), None, w, h) {
        let shade = if selected { [0.77, 0.77, 0.77, 1.0] }
                    else if hovered { [0.84, 0.84, 0.84, 1.0] }
                    else { [0.62, 0.62, 0.62, 1.0] };
        push_quad(out, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h, shade, w, h);
    }
    let scale = layout.scale as f32;
    let icon_x = rect.x + 5.0 * scale;
    let icon_y = rect.y + if tab.row.eq_ignore_ascii_case("top") { 9.0 } else { 7.0 } * scale;
    draw_catalog_icon(out, (icon_x, icon_y, icon_x + 16.0 * scale, icon_y + 16.0 * scale),
                      &tab.icon, &state.registry_context, state.animation_tick, w, h);
}

fn draw_creative_hotbar(out: &mut (Vec<HudVertex>, Vec<u32>), w: u32, h: u32,
                        layout: &CreativeLayout, state: &HudState) {
    for index in 0..9 {
        let rect = layout.hotbar_slot(index);
        let stack = state.window.as_ref().and_then(|panel| panel.slots.get(36 + index)).and_then(Option::as_ref);
        draw_scaled_stack_slot(out, rect, stack, index == state.selected_slot || rect.contains(state.cursor.0, state.cursor.1),
                               &state.registry_context, state.animation_tick, layout.scale as f32, w, h);
    }
}

fn draw_creative_player_inventory(out: &mut (Vec<HudVertex>, Vec<u32>), w: u32, h: u32,
                                  layout: &CreativeLayout, state: &HudState) {
    let Some(panel) = state.window.as_ref() else { return };
    for slot in 0..=45i16 {
        let Some(rect) = layout.inventory_slot(slot) else { continue };
        let stack = panel.slots.get(slot as usize).and_then(Option::as_ref);
        draw_scaled_stack_slot(out, rect, stack, rect.contains(state.cursor.0, state.cursor.1),
                               &state.registry_context, state.animation_tick, layout.scale as f32, w, h);
    }
}

fn draw_creative_slot(out: &mut (Vec<HudVertex>, Vec<u32>), rect: CreativeRect,
                      entry: Option<&crate::creative_catalog::CreativeStack>, highlight: bool,
                      registry: &component_core::registry_context::RegistryContext, tick: u64,
                      scale: f32, w: u32, h: u32) {
    draw_slot_bevel(out, rect, highlight, scale, w, h);
    let Some(entry) = entry else { return };
    let inset = scale;
    draw_catalog_icon(out, (rect.x + inset, rect.y + inset, rect.x + rect.w - inset, rect.y + rect.h - inset),
                      entry, registry, tick, w, h);
    if entry.count > 1 {
        push_text(out, rect.x + rect.w - 7.0 * scale, rect.y + rect.h - 8.0 * scale,
                  &entry.count.to_string(), scale, [1.0, 1.0, 1.0, 1.0], w, h);
    }
    if entry.decoded.is_none() {
        push_quad(out, rect.x + rect.w - 4.0 * scale, rect.y,
                  rect.x + rect.w, rect.y + 4.0 * scale, [0.68, 0.16, 0.12, 0.9], w, h);
    }
}

fn draw_scaled_stack_slot(out: &mut (Vec<HudVertex>, Vec<u32>), rect: CreativeRect,
                          stack: Option<&crate::inventory::Stack>, highlight: bool,
                          registry: &component_core::registry_context::RegistryContext,
                          tick: u64, scale: f32, w: u32, h: u32) {
    draw_slot_bevel(out, rect, highlight, scale, w, h);
    let Some(stack) = stack.filter(|stack| stack.count > 0) else { return };
    let icon = (rect.x + scale, rect.y + scale, rect.x + rect.w - scale, rect.y + rect.h - scale);
    draw_item(out, icon, stack, registry, tick, w, h);
    draw_durability_bar(out, icon, stack, w, h);
    if stack.count > 1 {
        let label = stack.count.to_string();
        let tw = text_width(&label, scale);
        push_text(out, rect.x + rect.w - tw - scale, rect.y + rect.h - 8.0 * scale,
                  &label, scale, [1.0, 1.0, 1.0, 1.0], w, h);
    }
}

fn draw_slot_bevel(out: &mut (Vec<HudVertex>, Vec<u32>), rect: CreativeRect,
                   highlight: bool, scale: f32, w: u32, h: u32) {
    if !highlight { return; }
    let border = scale.max(1.0);
    push_quad(out, rect.x, rect.y, rect.x + rect.w, rect.y + border, [1.0, 1.0, 1.0, 0.75], w, h);
    push_quad(out, rect.x, rect.y, rect.x + border, rect.y + rect.h, [1.0, 1.0, 1.0, 0.75], w, h);
    push_quad(out, rect.x, rect.y + rect.h - border, rect.x + rect.w, rect.y + rect.h, [1.0, 1.0, 1.0, 0.75], w, h);
    push_quad(out, rect.x + rect.w - border, rect.y, rect.x + rect.w, rect.y + rect.h, [1.0, 1.0, 1.0, 0.75], w, h);
}

fn draw_catalog_icon(out: &mut (Vec<HudVertex>, Vec<u32>), rect: (f32, f32, f32, f32),
                     entry: &crate::creative_catalog::CreativeStack,
                     registry: &component_core::registry_context::RegistryContext,
                     tick: u64, w: u32, h: u32) {
    if let Some(stack) = entry.decoded.as_ref() {
        draw_item(out, rect, stack, registry, tick, w, h);
        return;
    }
    // Opaque entries are visible with their registry item's base icon, but this
    // path is display-only. The original stack bytes remain non-pickable.
    let icons = super::item_icons::global();
    for sprite in icons.icon_at_tick(entry.item_id, tick) {
        let (uv0, uv1) = icons.uv(*sprite);
        push_textured_quad(out, rect.0, rect.1, rect.2, rect.3, [1.0; 4], w, h, uv0, uv1);
    }
}

fn draw_creative_scrollbar(out: &mut (Vec<HudVertex>, Vec<u32>), layout: &CreativeLayout,
                           scroll: usize, max_scroll: usize, w: u32, h: u32) {
    let track = layout.scrollbar;
    let scale = layout.scale as f32;
    let thumb_h = 15.0 * scale;
    let range = (track.h - thumb_h).max(0.0);
    let thumb_y = track.y + if max_scroll == 0 { 0.0 } else { range * scroll as f32 / max_scroll as f32 };
    let key = if max_scroll == 0 { "container/creative_inventory/scroller_disabled" }
              else { "container/creative_inventory/scroller" };
    if !draw_gui_sprite(out, key, (track.x, thumb_y, track.x + track.w, thumb_y + thumb_h), None, w, h) {
        push_quad(out, track.x + 2.0, thumb_y + 2.0, track.x + track.w - 2.0,
                  thumb_y + thumb_h - 2.0, [0.42, 0.42, 0.42, 1.0], w, h);
    }
}

fn draw_creative_tooltip(out: &mut (Vec<HudVertex>, Vec<u32>), w: u32, h: u32,
                         cursor: (f32, f32), lines: &[&str], scale: f32) {
    if lines.is_empty() { return; }
    let text_w = lines.iter().map(|line| text_width(line, scale)).fold(0.0, f32::max);
    let box_w = text_w + 8.0 * scale;
    let box_h = lines.len() as f32 * 10.0 * scale + 4.0 * scale;
    let x = (cursor.0 + 12.0 * scale).min((w as f32 - box_w - 2.0).max(2.0));
    let y = (cursor.1 + 12.0 * scale).min((h as f32 - box_h - 2.0).max(2.0));
    push_quad(out, x, y, x + box_w, y + box_h, [0.05, 0.02, 0.12, 0.98], w, h);
    for (index, line) in lines.iter().enumerate() {
        let color = if index == 0 { [1.0, 1.0, 1.0, 1.0] } else { [1.0 / 3.0, 1.0 / 3.0, 1.0, 1.0] };
        push_text(out, x + 4.0 * scale, y + 2.0 * scale + index as f32 * 10.0 * scale,
                  line, scale, color, w, h);
    }
}

#[cfg(test)]
mod brewing_projection_tests {
    use super::*;

    #[test]
    fn brewing_properties_reach_the_hud_panel() {
        let mut inv = crate::inventory::InventoryState::default();
        inv.open_window(7, crate::inventory::BREWING_MENU_TYPE, "Brewing Stand".into());
        inv.apply_data(7, 0, 300);
        inv.apply_data(7, 1, 19);
        inv.apply_data(7, 2, 400);
        inv.apply_data(7, 3, 20);
        let (_, _, panel, _) = HudState::inventory_projection(&inv);
        let panel = panel.unwrap();
        assert_eq!(panel.menu_type, crate::inventory::BREWING_MENU_TYPE);
        assert_eq!(panel.brewing_data, [Some(300), Some(19), Some(400), Some(20)]);
    }
}

#[cfg(test)]
mod e255_rich_stack_tests {
    use super::*;
    use crate::inventory::{InventoryState,Stack,PLAYER_HOTBAR_FIRST};
    fn native_stack(name:&str)->Stack {
        let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/data/native_damage_bars_26_3.json")).unwrap();
        let row=fixture["items"].as_array().unwrap().iter().find(|row|row["name"]==name).unwrap();
        let text=row["patch"].as_str().unwrap();let bytes:Vec<u8>=(0..text.len()).step_by(2).map(|i|u8::from_str_radix(&text[i..i+2],16).unwrap()).collect();
        let patch=component_core::Cursor::new(&bytes,0).patch().unwrap();
        Stack{item:row["item"].as_u64().unwrap()as u32,count:1,damage:row["raw_damage"].as_u64().unwrap()as u32,patch:std::sync::Arc::new(patch)}
    }
    #[test]
    fn e255_hotbar_menu_and_cursor_keep_the_owned_component_patch() {
        let stack=native_stack("custom_unbreakable");let patch=stack.patch.clone();
        let mut inv=InventoryState::default();inv.player[PLAYER_HOTBAR_FIRST]=Some(stack.clone());inv.open_window(1,0,"Native patch".into());
        let window=inv.window.as_mut().unwrap();window.slots[0]=Some(stack.clone());window.carried=Some(stack);
        let(hotbar,_,panel,_)=HudState::inventory_projection(&inv);let panel=panel.unwrap();
        for projected in [hotbar[0].as_ref().unwrap(),panel.slots[0].as_ref().unwrap(),panel.carried.as_ref().unwrap()] {
            assert!(std::sync::Arc::ptr_eq(&patch,&projected.patch));assert_eq!(projected.max_damage(),100);assert_eq!(projected.durability_bar(),None);
        }
    }
    #[test]
    fn e255_zero_width_bar_has_only_background_and_uses_icon_relative_position() {
        let stack=native_stack("extra_diamond_sword_max100_damage150");let mut out=(Vec::new(),Vec::new());
        draw_durability_bar(&mut out,(100.0,200.0,132.0,232.0),&stack,800,600);
        assert_eq!(out.0.len(),4);assert_eq!(out.1.len(),6);assert!(out.0.iter().all(|vertex|vertex.color==[0.0,0.0,0.0,1.0]));
        let mut expected=(Vec::new(),Vec::new());push_quad(&mut expected,104.0,226.0,130.0,230.0,[0.0,0.0,0.0,1.0],800,600);
        assert_eq!(out.0.iter().map(|v|v.pos).collect::<Vec<_>>(),expected.0.iter().map(|v|v.pos).collect::<Vec<_>>());
    }
    #[test]
    fn e255_slot_draw_does_not_recreate_an_unbreakable_stack_without_its_patch() {
        let stack=native_stack("custom_unbreakable");let mut out=(Vec::new(),Vec::new());
        draw_slot(&mut out,(0.0,0.0,40.0,40.0),Some(&stack),[0.0;4],false,&Default::default(),800,600,0);
        assert!(!out.0.iter().any(|vertex|vertex.color==[0.0,0.0,0.0,1.0]));
        let stack=native_stack("extra_stone_max100_damage75");let mut out=(Vec::new(),Vec::new());
        draw_slot(&mut out,(0.0,0.0,40.0,40.0),Some(&stack),[0.0;4],false,&Default::default(),800,600,0);
        assert_eq!(out.0.iter().filter(|vertex|vertex.color==[0.0,0.0,0.0,1.0]).count(),4);
    }
}
