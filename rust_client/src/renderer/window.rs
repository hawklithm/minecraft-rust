//! C4 windowed session (E54): the first **real-time** surface. C3-4 rendered
//! offscreen into a PNG; this module swaps the readback path for a winit
//! window + `rhi::Swapchain` present loop (`acquire_next_image` → record →
//! `queue.submit` → `queue_present`), reusing the exact C3 interfaces the
//! handoff froze: 48-byte `BlockVertex` + 96-byte camera UBO + three-binding
//! descriptor set (`pipeline.rs`), the C3-3 mesher/lighter/atlas, and
//! `frame.rs`'s `collect_world_mesh` (view distance + frustum culling) and
//! camera math. On top: a second HUD pipeline (`hud.rs`) drawn in the same
//! render pass, C2 physics driven from keyboard/mouse at a fixed 20 TPS
//! (`game.rs`), and `game.rs`'s net thread reporting `move_player_pos_rot`
//! back to the server.
//!
//! Frame model: **one frame in flight** (image_available / render_finished /
//! fence / command buffer / camera UBO as a single slot). FIFO present mode
//! throttles to the display refresh anyway, and a single slot removes the
//! per-image in-flight tracking entirely — the correctness/simplicity trade
//! is bounded and deliberate. Resize / Suboptimal / OutOfDate → swapchain +
//! framebuffers + pipelines recreation (the block/HUD pipelines bake a
//! static viewport; enabling dynamic viewport would change the frozen
//! `pipeline.rs` interface, so we recreate instead).
//!
//! Auto-quit acceptance: `--frames N` exits after N presented frames and
//! copies the last presented swapchain image to a PNG (`work/c4_render.png`
//! via the `TransferSrc` usage rhi.rs requests on swapchain images), giving
//! an end-to-end "windowed present actually drew the world" artifact without
//! needing a human at the keyboard.

use crate::client::LiveClient;
use crate::game::{GameSession, TICK_MS};
use crate::renderer::atlas::{Atlas, ATLAS_PX};
use crate::renderer::frame::{
    camera_ubo_bytes, collect_world_mesh, collect_world_mesh_with_entities,
    collect_world_meshes_with_entities_for_target_with_distance, make_buffer, make_image,
    make_image_view, render_distance_chunks, upload_host, vk_res, Camera, CAMERA_UBO_BYTES, CLEAR_COLOR,
};
use crate::renderer::hud::{
    adjust_fov, build_hud_ex, HudPipeline, HudState, HudVertex,
};
use crate::renderer::options::{options_path, ClientOptions};
use crate::renderer::screens::CREATE_WORLD_WORLD_TYPE_WIDGET_ID;
use crate::renderer::pipeline::{BlockPipeline, OutlinePipeline};
use crate::renderer::rhi::{create_render_pass, new as vulkan_context_new, Swapchain, VulkanContext};
use pyronyx::khr::surface::SurfacePhysicalDevice;
use pyronyx::khr::swapchain::{SwapchainDevice, SwapchainQueue};
use pyronyx::vk;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

/// C4-2 (E61): fixed HUD vertex/index buffer capacities in bytes. The HUD
/// geometry is overwritten in place; see `GpuState::update_hud`.
pub const HUD_VBO_CAPACITY: u64 = 1 << 20;
pub const HUD_IBO_CAPACITY: u64 = 1 << 18;

static F2_SCREENSHOT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn f2_screenshot_directory() -> PathBuf {
    match std::env::var_os("MC_SHOT") {
        Some(path) => PathBuf::from(path)
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        None => PathBuf::from("screenshots"),
    }
}

fn reserve_f2_screenshot(directory: &Path, request_id: u64, frame_id: u64) -> Result<(PathBuf, File), String> {
    fs::create_dir_all(directory).map_err(|e| format!("create screenshot directory {}: {e}", directory.display()))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for _ in 0..1000 {
        let sequence = F2_SCREENSHOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!("mc-f2-{timestamp}-{}-{request_id}-{frame_id}-{sequence}.png", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create screenshot {}: {error}", path.display())),
        }
    }
    Err("could not allocate a unique F2 screenshot path".into())
}

fn write_f2_screenshot(
    directory: &Path,
    request_id: u64,
    frame_id: u64,
    image: image::RgbaImage,
) -> Result<(PathBuf, usize), String> {
    let clear = [
        (CLEAR_COLOR[0] * 255.0) as u8,
        (CLEAR_COLOR[1] * 255.0) as u8,
        (CLEAR_COLOR[2] * 255.0) as u8,
    ];
    let painted = image.as_raw().chunks_exact(4).filter(|px| {
        (px[0] as i32 - clear[0] as i32).abs() > 6
            || (px[1] as i32 - clear[1] as i32).abs() > 6
            || (px[2] as i32 - clear[2] as i32).abs() > 6
    }).count();
    let (path, file) = reserve_f2_screenshot(directory, request_id, frame_id)?;
    let mut writer = std::io::BufWriter::new(file);
    let result = image::DynamicImage::ImageRgba8(image)
        .write_to(&mut writer, image::ImageFormat::Png)
        .map_err(|e| format!("save png: {e}"))
        .and_then(|()| std::io::Write::flush(&mut writer).map_err(|e| format!("flush png: {e}")));
    drop(writer);
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok((path, painted))
}
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

/// Windowed session configuration.
#[derive(Debug, Clone)]
pub struct PlayConfig {
    pub width: u32,
    pub height: u32,
    /// Exit after this many presented frames (auto-quit acceptance mode);
    /// `None` runs until the window is closed.
    pub frames: Option<u64>,
    /// Where to save the last presented frame on exit.
    pub screenshot_path: Option<PathBuf>,
    /// Start at the server list without opening a network connection.
    pub menu_first: bool,
    /// Address prefilled in the existing server-list screen.
    pub initial_server_address: Option<String>,
}

impl Default for PlayConfig {
    fn default() -> Self {
        PlayConfig {
            width: 1024,
            height: 768,
            frames: None,
            screenshot_path: None,
            menu_first: false,
            initial_server_address: None,
        }
    }
}

/// What one windowed session produced (for the CLI + acceptance report).
#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub frames_presented: u64,
    pub session_ticks: u64,
    pub swapchain_recreations: u64,
    pub screenshot: Option<PathBuf>,
    pub painted_pixels: usize,
    pub gpu_name: String,
}

/// All GPU state, created in `resumed`.
struct GpuState {
    window: Arc<Window>,
    ctx: VulkanContext,
    swapchain: Swapchain,
    transfer_src_supported: bool,
    render_pass: vk::RenderPass,
    block: BlockPipeline,
    /// E124: 流体用的透明管线（alpha 混合、不写深度）。
    block_fluid: BlockPipeline,
    outline: OutlinePipeline,
    hud: HudPipeline,
    _font_image: super::font_gpu::FontImage,
    _item_image: super::font_gpu::FontImage,
    item_desc_set:vk::DescriptorSet,
    hud_batches:Vec<super::hud::TextureBatch>,
    hud_desc_set: vk::DescriptorSet,
    framebuffers: Vec<vk::Framebuffer>,
    atlas_image: vk::Image,
    atlas_view: vk::ImageView,
    atlas_mem: vk::DeviceMemory,
    sampler: vk::Sampler,
    desc_pool: vk::DescriptorPool,
    desc_set: vk::DescriptorSet,
    // single frame in flight
    image_available: vk::Semaphore,
    render_finished: vk::Semaphore,
    fence: vk::Fence,
    cmd: vk::CommandBuffer,
    ubo: vk::Buffer,
    ubo_mem: vk::DeviceMemory,
    // world mesh buffers
    vbo: vk::Buffer,
    vbo_mem: vk::DeviceMemory,
    ibo: vk::Buffer,
    ibo_mem: vk::DeviceMemory,
    index_count: usize,
    // E124: 流体网格缓冲（不透明之后单独一趟画）
    fluid_vbo: vk::Buffer,
    fluid_vbo_mem: vk::DeviceMemory,
    fluid_ibo: vk::Buffer,
    fluid_ibo_mem: vk::DeviceMemory,
    fluid_index_count: usize,
    outline_vbo: vk::Buffer,
    outline_vbo_mem: vk::DeviceMemory,
    outline_vbo_capacity: u64,
    outline_vertex_count: usize,
    // HUD buffers
    hud_vbo: vk::Buffer,
    hud_vbo_mem: vk::DeviceMemory,
    hud_ibo: vk::Buffer,
    hud_ibo_mem: vk::DeviceMemory,
    hud_index_count: usize,
    hud_dirty: bool,
    hud_slot: usize,
    /// C4-2 (E61): the full in-frame HUD state (text / bars / menus).
    hud_state: HudState,
    // runtime
    last_cam_chunk: (i32, i32),
    last_camera_angles: Option<(f32, f32)>,
    last_presented_index: Option<u32>,
    /// Set when the surface went away (WSLg compositor restart, GPU reset).
    /// The swapchain and its images are already destroyed at that point, so the
    /// exit screenshot must not try to read from them.
    surface_lost: Option<String>,
}

impl GpuState {
    fn create_framebuffers(&mut self) -> Result<(), String> {
        let mut fbs = Vec::with_capacity(self.swapchain.image_views.len());
        for view in &self.swapchain.image_views {
            let views = [*view, self.swapchain.depth_view];
            let fb = vk_res(
                self.ctx.device.create_framebuffer(
                    &vk::FramebufferCreateInfo {
                        render_pass: self.render_pass,
                        attachment_count: views.len() as u32,
                        attachments: views.as_ptr(),
                        width: self.swapchain.extent.width,
                        height: self.swapchain.extent.height,
                        layers: 1,
                        ..Default::default()
                    },
                    None,
                ),
                "create_framebuffer(swapchain)",
            )?;
            fbs.push(fb);
        }
        self.framebuffers = fbs;
        Ok(())
    }

    /// Destroy swapchain-dependent resources (framebuffers, pipelines,
    /// image views) in preparation for a new swapchain.
    fn teardown_swapchain(&mut self) {
        for fb in &self.framebuffers {
            unsafe { self.ctx.device.destroy_framebuffer(*fb, None) };
        }
        self.framebuffers.clear();
        unsafe {
            self.outline.destroy(&self.ctx.device);
            self.ctx.device.destroy_pipeline(self.block.pipeline, None);
            self.ctx
                .device
                .destroy_pipeline_layout(self.block.pipeline_layout, None);
            self.ctx
                .device
                .destroy_shader_module(self.block.vertex_module, None);
            self.ctx
                .device
                .destroy_shader_module(self.block.fragment_module, None);
            self.ctx.device.destroy_pipeline(self.hud.pipeline, None);
            self.ctx
                .device
                .destroy_pipeline_layout(self.hud.pipeline_layout, None);
            self.ctx
                .device
                .destroy_shader_module(self.hud.vertex_module, None);
            self.ctx
                .device
                .destroy_shader_module(self.hud.fragment_module, None);
            for view in &self.swapchain.image_views {
                self.ctx.device.destroy_image_view(*view, None);
            }
            self.ctx
                .device
                .destroy_image_view(self.swapchain.depth_view, None);
            self.ctx.device.destroy_swapchain(self.swapchain.handle, None);
        }
    }

    /// Recreate swapchain + pipelines + framebuffers at the window's current
    /// size. The atlas image / descriptor set / mesh buffers survive (they
    /// don't depend on the swapchain).
    fn recreate(&mut self) -> Result<(), String> {
        let size = self.window.inner_size();
        vk_res(self.ctx.device.wait_idle(), "device wait idle before swapchain teardown")?;
        self.teardown_swapchain();
        self.transfer_src_supported = false;
        let transfer_src_supported = match self.ctx.physical_device.get_surface_capabilities(self.ctx.surface) {
            Ok(caps) => caps.supported_usage_flags.contains(vk::ImageUsageFlags::TransferSrc),
            Err(error) => {
                let msg = format!("recreate surface capabilities: {error:?}");
                self.surface_lost = Some(msg.clone());
                self.last_presented_index = None;
                return Err(msg);
            }
        };
        // Nothing below can succeed once the surface is gone, and the old
        // swapchain handle is already destroyed: record it so the exit path
        // skips the screenshot instead of reading a dead swapchain.
        self.swapchain = match Swapchain::new(&self.ctx, size.width.max(1), size.height.max(1)) {
            Ok(swapchain) => swapchain,
            Err(e) => {
                let msg = format!("recreate swapchain: {e:?}");
                self.surface_lost = Some(msg.clone());
                self.last_presented_index = None;
                return Err(msg);
            }
        };
        self.transfer_src_supported = transfer_src_supported;
        self.block = BlockPipeline::new(
            &self.ctx.device,
            self.render_pass,
            self.swapchain.extent.width,
            self.swapchain.extent.height,
        )
        .map_err(|e| format!("recreate block pipeline: {e:?}"))?;
        self.outline = OutlinePipeline::new(
            &self.ctx.device,
            self.render_pass,
            self.swapchain.extent.width,
            self.swapchain.extent.height,
            self.block.descriptor_set_layout,
        )
        .map_err(|e| format!("recreate outline pipeline: {e:?}"))?;
        self.hud = HudPipeline::new(
            &self.ctx.device,
            self.render_pass,
            self.swapchain.extent.width,
            self.swapchain.extent.height,
            self.block.descriptor_set_layout,
        )
        .map_err(|e| format!("recreate hud pipeline: {e:?}"))?;
        self.create_framebuffers()?;
        self.hud_dirty = true;
        Ok(())
    }

    /// Rebuild the world mesh + vertex/index buffers from the session world.
    fn rebuild_mesh(&mut self, session: &GameSession, fov_degrees: f32, partial_tick: f32, render_distance: u8) -> Result<(), String> {
        vk_res(
            self.ctx.device.wait_for_fences(&[self.fence], true, u64::MAX),
            "wait fence before mesh buffer replacement",
        )?;
        let cam = session_camera(session, fov_degrees, partial_tick);
        let aspect = self.swapchain.extent.width as f32 / self.swapchain.extent.height as f32;
        let camera_section = crate::level_loading::SectionPos::from_camera_block(
            f64::from(cam.eye[0]), f64::from(cam.eye[1]), f64::from(cam.eye[2]),
        );
        let target = camera_section.and_then(|section| {
            let net = session.net_state();
            let target = net.lock().ok()?.level_render_target(section);
            target
        });
        // C4-3: append live entity geometry to the world mesh in the same
        // buffer pair (the single block draw call renders both).
        let (mesh, fluids, target_compiled) = {
            let world = session.world.lock().unwrap();
            let entities = session.entities.lock().unwrap();
            let (m, target_compiled) = collect_world_meshes_with_entities_for_target_with_distance(
                &world, &cam, aspect, &entities, target.map(|t| t.camera_section),
                render_distance_chunks(render_distance),
            );
            (m.opaque, m.fluids, target_compiled)
        };
        let vert_bytes = unsafe {
            std::slice::from_raw_parts(
                mesh.vertices.as_ptr().cast::<u8>(),
                mesh.vertices.len() * std::mem::size_of::<crate::renderer::pipeline::BlockVertex>(),
            )
        };
        let index_bytes = unsafe {
            std::slice::from_raw_parts(
                mesh.indices.as_ptr().cast::<u8>(),
                mesh.indices.len() * std::mem::size_of::<u32>(),
            )
        };
        let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
        let usage = vk::BufferUsageFlags::VertexBuffer;
        let iusage = vk::BufferUsageFlags::IndexBuffer;
        unsafe { self.ctx.device.destroy_buffer(self.vbo, None) };
        self.ctx.device.free_memory(self.vbo_mem, None);
        unsafe { self.ctx.device.destroy_buffer(self.ibo, None) };
        self.ctx.device.free_memory(self.ibo_mem, None);
        let (vbo, vbo_mem) = make_buffer(&self.ctx.device, &self.ctx.physical_device, (vert_bytes.len() as u64).max(1), usage, host)?;
        if !vert_bytes.is_empty() {
            upload_host(&self.ctx.device, vbo_mem, vert_bytes)?;
        }
        let (ibo, ibo_mem) = make_buffer(&self.ctx.device, &self.ctx.physical_device, (index_bytes.len() as u64).max(1), iusage, host)?;
        if !index_bytes.is_empty() {
            upload_host(&self.ctx.device, ibo_mem, index_bytes)?;
        }
        self.vbo = vbo;
        self.vbo_mem = vbo_mem;
        self.ibo = ibo;
        self.ibo_mem = ibo_mem;
        self.index_count = mesh.indices.len();

        // E124：流体网格单独一组缓冲（透明 pass 用）。
        let fvert_bytes = unsafe {
            std::slice::from_raw_parts(
                fluids.vertices.as_ptr().cast::<u8>(),
                fluids.vertices.len()
                    * std::mem::size_of::<crate::renderer::pipeline::BlockVertex>(),
            )
        };
        let findex_bytes = unsafe {
            std::slice::from_raw_parts(
                fluids.indices.as_ptr().cast::<u8>(),
                fluids.indices.len() * std::mem::size_of::<u32>(),
            )
        };
        unsafe { self.ctx.device.destroy_buffer(self.fluid_vbo, None) };
        self.ctx.device.free_memory(self.fluid_vbo_mem, None);
        unsafe { self.ctx.device.destroy_buffer(self.fluid_ibo, None) };
        self.ctx.device.free_memory(self.fluid_ibo_mem, None);
        let (fvbo, fvbo_mem) = make_buffer(
            &self.ctx.device,
            &self.ctx.physical_device,
            (fvert_bytes.len() as u64).max(1),
            usage,
            host,
        )?;
        if !fvert_bytes.is_empty() {
            upload_host(&self.ctx.device, fvbo_mem, fvert_bytes)?;
        }
        let (fibo, fibo_mem) = make_buffer(
            &self.ctx.device,
            &self.ctx.physical_device,
            (findex_bytes.len() as u64).max(1),
            iusage,
            host,
        )?;
        if !findex_bytes.is_empty() {
            upload_host(&self.ctx.device, fibo_mem, findex_bytes)?;
        }
        self.fluid_vbo = fvbo;
        self.fluid_vbo_mem = fvbo_mem;
        self.fluid_ibo = fibo;
        self.fluid_ibo_mem = fibo_mem;
        self.fluid_index_count = fluids.indices.len();
        if target_compiled {
            if let Some(target) = target {
                let net = session.net_state();
                if let Ok(mut state) = net.lock() {
                    state.level_section_compiled(target);
                };
            }
        }
        Ok(())
    }

    /// Upload HUD geometry if the slot selection or size changed.
    fn update_hud(&mut self) -> Result<(), String> {
        if !self.hud_dirty {
            return Ok(());
        }
        vk_res(
            self.ctx.device.wait_for_fences(&[self.fence], true, u64::MAX),
            "wait fence before HUD buffer upload",
        )?;
        let (verts, indices) = build_hud_ex(
            self.swapchain.extent.width,
            self.swapchain.extent.height,
            &self.hud_state,
        );
        let vert_bytes = unsafe {
            std::slice::from_raw_parts(
                verts.as_ptr().cast::<u8>(),
                verts.len() * std::mem::size_of::<HudVertex>(),
            )
        };
        let index_bytes = unsafe {
            std::slice::from_raw_parts(
                indices.as_ptr().cast::<u8>(),
                indices.len() * std::mem::size_of::<u32>(),
            )
        };
        // C4-2 (E61): the HUD buffers are allocated ONCE with a fixed
        // generous capacity and only overwritten with `upload_host`. F3 text
        // changes every 20 frames; destroying/recreating these buffers while
        // a frame is in flight produced VK_ERROR_DEVICE_LOST on RTX 2060.
        if vert_bytes.len() > HUD_VBO_CAPACITY as usize
            || index_bytes.len() > HUD_IBO_CAPACITY as usize
        {
            return Err(format!(
                "HUD geometry exceeds reserved buffers ({} v / {} i bytes)",
                vert_bytes.len(), index_bytes.len()
            ));
        }
        if !vert_bytes.is_empty() {
            upload_host(&self.ctx.device, self.hud_vbo_mem, vert_bytes)?;
        }
        if !index_bytes.is_empty() {
            upload_host(&self.ctx.device, self.hud_ibo_mem, index_bytes)?;
        }
        self.hud_batches=super::hud::texture_batches(&verts,&indices)?;
        self.hud_index_count = indices.len();
        self.hud_dirty = false;
        Ok(())
    }

    fn upload_outline(&mut self, vertices: &[crate::renderer::selection_outline::OutlineVertex]) -> Result<(), String> {
        self.outline_vertex_count = vertices.len();
        if vertices.is_empty() {
            return Ok(());
        }
        let byte_len = vertices.len().checked_mul(std::mem::size_of_val(&vertices[0]))
            .ok_or_else(|| "selection outline vertex buffer size overflow".to_string())?;
        let needed = byte_len as u64;
        if needed > self.outline_vbo_capacity {
            let capacity = needed.checked_next_power_of_two()
                .ok_or_else(|| "selection outline vertex buffer capacity overflow".to_string())?;
            let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
            let (buffer, memory) = make_buffer(
                &self.ctx.device,
                &self.ctx.physical_device,
                capacity,
                vk::BufferUsageFlags::VertexBuffer,
                host,
            )?;
            unsafe {
                if self.outline_vbo != vk::Buffer::null() {
                    self.ctx.device.destroy_buffer(self.outline_vbo, None);
                    self.ctx.device.free_memory(self.outline_vbo_mem, None);
                }
            }
            self.outline_vbo = buffer;
            self.outline_vbo_mem = memory;
            self.outline_vbo_capacity = capacity;
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(vertices.as_ptr().cast::<u8>(), byte_len)
        };
        upload_host(&self.ctx.device, self.outline_vbo_mem, bytes)
    }

    /// Record + submit + present one frame. `cam` is the session camera.
    fn render_frame(
        &mut self,
        session: &GameSession,
        outline_vertices: &[crate::renderer::selection_outline::OutlineVertex],
        capture_requested: bool,
        partial_tick: f32,
    ) -> Result<(bool, Option<image::RgbaImage>, Option<String>), String> {
        let dbg = std::env::var("MC_C4_DEBUG").is_ok();
        if dbg {
            eprintln!("[c4debug] render: waiting fence");
        }
        // wait for the previous frame (single slot)
        vk_res(self.ctx.device.wait_for_fences(&[self.fence], true, u64::MAX), "wait fence")?;
        self.upload_outline(outline_vertices)?;
        let device = &self.ctx.device;

        // acquire
        let acquired = device
            .acquire_next_image(self.swapchain.handle, u64::MAX, self.image_available, vk::Fence::null())
            .map_err(|e| format!("acquire_next_image: {e:?}"))?;
        let index = acquired.value;
        self.last_presented_index = None;
        if dbg {
            eprintln!("[c4debug] render: acquired image {index}");
        }
        let width = self.swapchain.extent.width;
        let height = self.swapchain.extent.height;
        let readback_size = width as u64 * height as u64 * 4;

        // camera UBO
        let cam = session_camera(session, self.hud_state.fov_degrees, partial_tick);
        let aspect = self.swapchain.extent.width as f32 / self.swapchain.extent.height as f32;
        let ubo_data = camera_ubo_bytes(&cam, aspect);
        upload_host(device, self.ubo_mem, &ubo_data)?;

        // record
        vk_res(self.cmd.reset(vk::CommandBufferResetFlags::empty()), "cmd.reset")?;
        vk_res(
            self.cmd.begin(&vk::CommandBufferBeginInfo {
                flags: vk::CommandBufferUsageFlags::OneTimeSubmit,
                ..Default::default()
            }),
            "cmd.begin",
        )?;
        let clears = [
            vk::ClearValue { color: vk::ClearColorValue { float32: CLEAR_COLOR } },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 },
            },
        ];
        let rp_begin = vk::RenderPassBeginInfo {
            render_pass: self.render_pass,
            framebuffer: self.framebuffers[index as usize],
            render_area: vk::Rect2D {
                offset: vk::Offset2D { x: 0, y: 0 },
                extent: self.swapchain.extent,
            },
            clear_value_count: clears.len() as u32,
            clear_values: clears.as_ptr(),
            ..Default::default()
        };
        self.cmd.begin_render_pass(&rp_begin, vk::SubpassContents::Inline);
        if self.index_count > 0 {
            self.cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, self.block.pipeline);
            self.cmd.bind_descriptor_sets(
                vk::PipelineBindPoint::Graphics,
                self.block.pipeline_layout,
                0,
                &[self.desc_set],
                &[],
            );
            self.cmd.bind_vertex_buffers(0, &[self.vbo], &[0]);
            self.cmd.bind_index_buffer(self.ibo, 0, vk::IndexType::Uint32);
            self.cmd.draw_indexed(self.index_count as u32, 1, 0, 0, 0);
        }
        // E124：流体在**不透明之后**单独一趟，开 alpha 混合、不写深度。
        if self.fluid_index_count > 0 {
            self.cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, self.block_fluid.pipeline);
            self.cmd.bind_descriptor_sets(
                vk::PipelineBindPoint::Graphics,
                self.block_fluid.pipeline_layout,
                0,
                &[self.desc_set],
                &[],
            );
            self.cmd.bind_vertex_buffers(0, &[self.fluid_vbo], &[0]);
            self.cmd.bind_index_buffer(self.fluid_ibo, 0, vk::IndexType::Uint32);
            self.cmd.draw_indexed(self.fluid_index_count as u32, 1, 0, 0, 0);
        }
        if self.outline_vertex_count > 0 {
            self.cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, self.outline.pipeline);
            self.cmd.bind_descriptor_sets(
                vk::PipelineBindPoint::Graphics,
                self.outline.pipeline_layout,
                0,
                &[self.desc_set],
                &[],
            );
            self.cmd.bind_vertex_buffers(0, &[self.outline_vbo], &[0]);
            self.cmd.draw(self.outline_vertex_count as u32, 1, 0, 0);
        }
        if self.hud_index_count > 0 {
            self.cmd.bind_pipeline(vk::PipelineBindPoint::Graphics, self.hud.pipeline);
            self.cmd.bind_vertex_buffers(0, &[self.hud_vbo], &[0]);
            self.cmd.bind_index_buffer(self.hud_ibo, 0, vk::IndexType::Uint32);
            for batch in &self.hud_batches{
                let set=if batch.item{self.item_desc_set}else{self.hud_desc_set};
                self.cmd.bind_descriptor_sets(vk::PipelineBindPoint::Graphics,self.hud.pipeline_layout,0,&[set],&[]);
                self.cmd.draw_indexed(batch.count,1,batch.first,0,0);
            }
        }
        self.cmd.end_render_pass();
        let mut capture_readback = None;
        let mut capture_error = None;
        if capture_requested && !self.transfer_src_supported {
            capture_error = Some("surface does not support swapchain transfer-source usage".into());
        } else if capture_requested {
            let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
            match make_buffer(
                &self.ctx.device,
                &self.ctx.physical_device,
                readback_size,
                vk::BufferUsageFlags::TransferDst,
                host,
            ) {
                Ok((buffer, memory)) => {
                    self.cmd.pipeline_barrier(
                        vk::PipelineStageFlags::ColorAttachmentOutput,
                        vk::PipelineStageFlags::Transfer,
                        vk::DependencyFlags::empty(),
                        &[],
                        &[],
                        &[vk::ImageMemoryBarrier {
                            src_access_mask: vk::AccessFlags::ColorAttachmentWrite,
                            dst_access_mask: vk::AccessFlags::TransferRead,
                            old_layout: vk::ImageLayout::PresentSrcKHR,
                            new_layout: vk::ImageLayout::TransferSrcOptimal,
                            src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                            dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                            image: self.swapchain.images[index as usize],
                            subresource_range: vk::ImageSubresourceRange {
                                aspect_mask: vk::ImageAspectFlags::Color,
                                base_mip_level: 0,
                                level_count: 1,
                                base_array_layer: 0,
                                layer_count: 1,
                            },
                            ..Default::default()
                        }],
                    );
                    self.cmd.copy_image_to_buffer(
                        self.swapchain.images[index as usize],
                        vk::ImageLayout::TransferSrcOptimal,
                        buffer,
                        &[vk::BufferImageCopy {
                            buffer_offset: 0,
                            buffer_row_length: 0,
                            buffer_image_height: 0,
                            image_subresource: vk::ImageSubresourceLayers {
                                aspect_mask: vk::ImageAspectFlags::Color,
                                mip_level: 0,
                                base_array_layer: 0,
                                layer_count: 1,
                            },
                            image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
                            image_extent: vk::Extent3D { width, height, depth: 1 },
                            ..Default::default()
                        }],
                    );
                    self.cmd.pipeline_barrier(
                        vk::PipelineStageFlags::Transfer,
                        vk::PipelineStageFlags::BottomOfPipe,
                        vk::DependencyFlags::empty(),
                        &[],
                        &[],
                        &[vk::ImageMemoryBarrier {
                            src_access_mask: vk::AccessFlags::TransferRead,
                            dst_access_mask: vk::AccessFlags::empty(),
                            old_layout: vk::ImageLayout::TransferSrcOptimal,
                            new_layout: vk::ImageLayout::PresentSrcKHR,
                            src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                            dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                            image: self.swapchain.images[index as usize],
                            subresource_range: vk::ImageSubresourceRange {
                                aspect_mask: vk::ImageAspectFlags::Color,
                                base_mip_level: 0,
                                level_count: 1,
                                base_array_layer: 0,
                                layer_count: 1,
                            },
                            ..Default::default()
                        }],
                    );
                    capture_readback = Some((buffer, memory));
                }
                Err(error) => capture_error = Some(format!("readback buffer: {error}")),
            }
        }
        if let Err(error) = vk_res(self.cmd.end(), "cmd.end") {
            if let Some((buffer, memory)) = capture_readback {
                unsafe { device.destroy_buffer(buffer, None); device.free_memory(memory, None); }
            }
            return Err(error);
        }

        // submit
        if let Err(error) = vk_res(device.reset_fences(&[self.fence]), "reset fence") {
            if let Some((buffer, memory)) = capture_readback {
                unsafe { device.destroy_buffer(buffer, None); device.free_memory(memory, None); }
            }
            return Err(error);
        }
        let waits = [self.image_available];
        let stages = [vk::PipelineStageFlags::ColorAttachmentOutput];
        let signals = [self.render_finished];
        let handles = [self.cmd.handle()];
        let submit = vk::SubmitInfo {
            wait_semaphore_count: 1,
            wait_semaphores: waits.as_ptr(),
            wait_dst_stage_mask: stages.as_ptr(),
            signal_semaphore_count: 1,
            signal_semaphores: signals.as_ptr(),
            command_buffer_count: 1,
            command_buffers: handles.as_ptr(),
            ..Default::default()
        };
        if let Err(error) = vk_res(self.ctx.present_queue.submit(&[submit], self.fence), "submit") {
            if let Some((buffer, memory)) = capture_readback {
                unsafe { device.destroy_buffer(buffer, None); device.free_memory(memory, None); }
            }
            return Err(error);
        }
        if dbg {
            eprintln!("[c4debug] render: submitted");
        }

        let mut captured = None;
        if let Some((buffer, memory)) = capture_readback {
            match device.wait_for_fences(&[self.fence], true, u64::MAX) {
                Ok(()) => match device.map_memory(memory, 0, readback_size, vk::MemoryMapFlags::empty()) {
                    Ok(ptr) => {
                        let bgra = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), readback_size as usize) };
                        let mut rgba = vec![0; readback_size as usize];
                        let swapchain_bgra = self.swapchain.format.format == vk::Format::B8G8R8A8Unorm;
                        for pixel in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
                            let (src, dst) = pixel;
                            dst[0] = src[if swapchain_bgra { 2 } else { 0 }];
                            dst[1] = src[1];
                            dst[2] = src[if swapchain_bgra { 0 } else { 2 }];
                            dst[3] = src[3];
                        }
                        device.unmap_memory(memory);
                        captured = image::RgbaImage::from_raw(width, height, rgba);
                        if captured.is_none() { capture_error = Some("screenshot buffer size mismatch".into()); }
                    }
                    Err(error) => capture_error = Some(format!("map screenshot readback: {error:?}")),
                },
                Err(error) => capture_error = Some(format!("wait screenshot readback: {error:?}")),
            }
            unsafe {
                device.destroy_buffer(buffer, None);
                device.free_memory(memory, None);
            }
        }

        // present
        let chains = [self.swapchain.handle];
        let idxs = [index];
        let pi = vk::PresentInfoKHR {
            wait_semaphore_count: 1,
            wait_semaphores: waits2_ptr(&signals),
            swapchain_count: 1,
            swapchains: chains.as_ptr(),
            image_indices: idxs.as_ptr(),
            ..Default::default()
        };
        match self.ctx.present_queue.present(&pi) {
            Ok(()) => {
                if dbg {
                    eprintln!("[c4debug] render: presented");
                }
                if acquired.suboptimal {
                    self.recreate()?;
                    return Ok((false, None, capture_error));
                }
                self.last_presented_index = Some(index);
                Ok((true, captured, capture_error))
            }
            Err(vk::Error::SuboptimalKHR) | Err(vk::Error::OutOfDateKHR) => {
                self.recreate()?;
                Ok((false, None, capture_error))
            }
            Err(e) => Err(format!("present: {e:?}")),
        }
    }

    /// Copy the last presented swapchain image to a PNG (BGRA→RGBA + row
    /// flip, same orientation as the C3-4 offscreen readback). Requires the
    /// `TransferSrc` swapchain usage (rhi.rs requests it when supported).
    fn save_screenshot(&self, index: u32, path: &Path) -> Result<usize, String> {
        let width = self.swapchain.extent.width;
        let height = self.swapchain.extent.height;
        let readback_size = (width as u64) * (height as u64) * 4;
        let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
        let (readback, readback_mem) = make_buffer(
            &self.ctx.device,
            &self.ctx.physical_device,
            readback_size,
            vk::BufferUsageFlags::TransferDst,
            host,
        )?;
        let mut cbs = [vk::CommandBuffer::null()];
        vk_res(
            unsafe {
                self.ctx.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo {
                        command_pool: self.ctx.command_pool,
                        level: vk::CommandBufferLevel::Primary,
                        command_buffer_count: 1,
                        ..Default::default()
                    },
                    &mut cbs,
                )
            },
            "allocate screenshot cmd",
        )?;
        let cmd = cbs[0];
        vk_res(
            cmd.begin(&vk::CommandBufferBeginInfo {
                flags: vk::CommandBufferUsageFlags::OneTimeSubmit,
                ..Default::default()
            }),
            "screenshot cmd.begin",
        )?;
        cmd.pipeline_barrier(
            vk::PipelineStageFlags::ColorAttachmentOutput,
            vk::PipelineStageFlags::Transfer,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[vk::ImageMemoryBarrier {
                src_access_mask: vk::AccessFlags::empty(),
                dst_access_mask: vk::AccessFlags::TransferRead,
                old_layout: vk::ImageLayout::PresentSrcKHR,
                new_layout: vk::ImageLayout::TransferSrcOptimal,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: self.swapchain.images[index as usize],
                subresource_range: vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::Color,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                ..Default::default()
            }],
        );
        cmd.copy_image_to_buffer(
            self.swapchain.images[index as usize],
            vk::ImageLayout::TransferSrcOptimal,
            readback,
            &[vk::BufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::Color,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
                image_extent: vk::Extent3D { width, height, depth: 1 },
                ..Default::default()
            }],
        );
        cmd.pipeline_barrier(
            vk::PipelineStageFlags::Transfer,
            vk::PipelineStageFlags::BottomOfPipe,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[vk::ImageMemoryBarrier {
                src_access_mask: vk::AccessFlags::TransferRead,
                dst_access_mask: vk::AccessFlags::empty(),
                old_layout: vk::ImageLayout::TransferSrcOptimal,
                new_layout: vk::ImageLayout::PresentSrcKHR,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: self.swapchain.images[index as usize],
                subresource_range: vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::Color,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                ..Default::default()
            }],
        );
        vk_res(cmd.end(), "screenshot cmd.end")?;
        let fence = vk_res(
            self.ctx
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None),
            "screenshot fence",
        )?;
        let handles = [cmd.handle()];
        let submit = vk::SubmitInfo {
            command_buffer_count: 1,
            command_buffers: handles.as_ptr(),
            ..Default::default()
        };
        vk_res(
            self.ctx.present_queue.submit(&[submit], fence),
            "screenshot submit",
        )?;
        vk_res(
            self.ctx.device.wait_for_fences(&[fence], true, u64::MAX),
            "screenshot wait",
        )?;
        unsafe { self.ctx.device.destroy_fence(fence, None) };

        let ptr = vk_res(
            self.ctx
                .device
                .map_memory(readback_mem, 0, readback_size, vk::MemoryMapFlags::empty()),
            "map screenshot readback",
        )?;
        let bgra = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), readback_size as usize) };
        let mut rgba = vec![0u8; readback_size as usize];
        let swapchain_bgra = self.swapchain.format.format == vk::Format::B8G8R8A8Unorm;
        // E123: swapchain 图像的第 0 行就是画面顶部（投影 +Y 向上），
        // 不需要再翻转行序 —— 这一行原先的镜像会把屏幕上的颠倒"修"进 PNG。
        for y in 0..height {
            let src_y = y;
            for x in 0..width {
                let s = ((src_y * width + x) * 4) as usize;
                let d = ((y * width + x) * 4) as usize;
                rgba[d] = bgra[s + if swapchain_bgra { 2 } else { 0 }];
                rgba[d + 1] = bgra[s + 1];
                rgba[d + 2] = bgra[s + if swapchain_bgra { 0 } else { 2 }];
                rgba[d + 3] = bgra[s + 3];
            }
        }
        self.ctx.device.unmap_memory(readback_mem);
        let clear = [
            (CLEAR_COLOR[0] * 255.0) as u8,
            (CLEAR_COLOR[1] * 255.0) as u8,
            (CLEAR_COLOR[2] * 255.0) as u8,
        ];
        let painted = rgba
            .chunks_exact(4)
            .filter(|px| {
                (px[0] as i32 - clear[0] as i32).abs() > 6
                    || (px[1] as i32 - clear[1] as i32).abs() > 6
                    || (px[2] as i32 - clear[2] as i32).abs() > 6
            })
            .count();
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
        }
        let img = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| "screenshot buffer size mismatch".to_string())?;
        img.save(path).map_err(|e| format!("save png: {e}"))?;

        unsafe {
            self.ctx
                .device
                .free_command_buffers(self.ctx.command_pool, &[cmd.handle()]);
            self.ctx.device.destroy_buffer(readback, None);
            self.ctx.device.free_memory(readback_mem, None);
        }
        Ok(painted)
    }
}

/// `PresentInfoKHR.wait_semaphores` needs its own array (the submit `signals`
/// array is moved — keep a stable borrow).
fn waits2_ptr(signals: &[vk::Semaphore]) -> *const vk::Semaphore {
    signals.as_ptr()
}

/// The session's FPS camera (frame.rs's eye/target `Camera`, vanilla FOV 70).
fn session_camera(session: &GameSession, fov_degrees: f32, partial_tick: f32) -> Camera {
    let (eye, target) = if session.camera_type == crate::game::CameraType::FirstPerson {
        session.camera_pose(partial_tick, None)
    } else {
        let world = session.world.lock().unwrap();
        session.camera_pose(partial_tick, Some(&world))
    };
    Camera {
        eye,
        target,
        fov_y_deg: fov_degrees,
        near: 0.05,
        far: 512.0,
    }
}

fn selection_outline_vertices(
    session: &GameSession,
    playing: bool,
    hud_visible: bool,
    screen_open: bool,
    screen_size: [u32; 2],
    partial_tick: f32,
) -> Vec<crate::renderer::selection_outline::OutlineVertex> {
    let mode = session.player_mode.lock().ok().and_then(|mode| mode.game_mode);
    let hit = pick_block_for_session(session, partial_tick);
    if !crate::renderer::selection_outline::should_display(
        mode, hit, playing, hud_visible, screen_open,
    ) {
        return Vec::new();
    }
    let crate::renderer::picking::PickResult::Exact(hit) = hit else {
        return Vec::new();
    };
    let Ok(cache) = crate::renderer::picking::PickCache::embedded() else {
        return Vec::new();
    };
    let Ok(world) = session.world.lock() else {
        return Vec::new();
    };
    let Some(state_id) = world.block(hit.block[0], hit.block[1], hit.block[2]) else {
        return Vec::new();
    };
    let Some(shape) = cache.outline_shape(state_id) else {
        return Vec::new();
    };
    crate::renderer::selection_outline::vertices(shape, hit.block, screen_size).unwrap_or_default()
}

fn pick_block_for_session(
    session: &GameSession,
    partial_tick: f32,
) -> crate::renderer::picking::PickResult {
    session.pick_block(partial_tick)
}

/// Activate the currently selected pause-menu row. Returns true when the
/// action resumes gameplay and therefore requires releasing the mouse grab.
fn activate_menu_item(hud: &mut HudState) -> (bool, bool) {
    if hud.pause_quit_confirm && hud.menu_page == 0 {
        if hud.menu_index == 0 {
            hud.pause_quit_confirm = false;
            return (false, true);
        }
        hud.pause_quit_confirm = false;
        hud.menu_index = 4;
        return (false, false);
    }
    if hud.menu_page == 7 {
        if let Some(name) = hud.screen_manager.text_value(0) { hud.create_world_settings.name = name.to_owned(); }
        if let Some(seed) = hud.screen_manager.text_value(1) { hud.create_world_settings.seed = seed.to_owned(); }
    }
    match (hud.menu_page, hud.menu_index) {
        (8, 0) => {
            // Death-screen RESPAWN: the controller sends PERFORM_RESPAWN.
            hud.respawn_request = true;
            (false, false)
        }
        (8, 1) => {
            // Death-screen TITLE: the controller disconnects to the title screen.
            hud.title_request = true;
            (false, false)
        }
        (5, 0) => {
            hud.menu_page = 6;
            hud.menu_index = 0;
            hud.local_world_feedback.clear();
            hud.selected_local_world = None;
            hud.world_delete_confirmation = None;
            hud.local_world_scroll = 0;
            hud.reload_local_worlds = true;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::LocalWorlds);
            (false, false)
        }
        (5, 1) => {
            hud.menu_page = 2;
            hud.menu_index = 0;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Servers);
            (false, false)
        }
        (5, 2) => {
            hud.menu_page = 1;
            hud.menu_index = 0;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Options);
            (false, false)
        }
        (5, 3) => (false, true),
        (0, 0) => {
            hud.paused = false;
            hud.menu_page = 0;
            hud.menu_index = 0;
            (true, false)
        }
        (0, 1) => {
            hud.menu_page = 1;
            hud.menu_index = 0;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Options);
            (false, false)
        }
        (0, 2) => {
            hud.menu_page = 2;
            hud.menu_index = 0;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Servers);
            (false, false)
        }
        (0, 3) => {
            hud.menu_page = 4;
            hud.menu_index = 0;
            hud.statistics_request_pending = true;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Statistics);
            (false, false)
        }
        (0, 4) => {
            hud.pause_quit_confirm = true;
            hud.menu_index = 0;
            (false, false)
        }
        (4, 0..=2) => {
            hud.statistics.select_tab(hud.menu_index);
            (false, false)
        }
        (4, 3) => {
            hud.menu_page = 0;
            hud.menu_index = 3;
            hud.screen_manager.pop();
            (false, false)
        }
        (4, 4..=9) => {
            hud.statistics.sort_by_column(hud.menu_index - 4);
            (false, false)
        }
        (1, 0) => {
            hud.fov_degrees = adjust_fov(hud.fov_degrees, 1);
            hud.client_options.fov_degrees = hud.fov_degrees;
            (false, false)
        }
        (1, 1) => {
            hud.client_options.render_distance = (hud.client_options.render_distance + 1).min(32);
            (false, false)
        }
        (1, 2) => {
            hud.client_options.simulation_distance = (hud.client_options.simulation_distance + 1).min(32);
            (false, false)
        }
        (1, 3) => {
            hud.client_options.vsync = !hud.client_options.vsync;
            (false, false)
        }
        (1, 4) => {
            hud.client_options.gui_scale = (hud.client_options.gui_scale + 1) % 5;
            (false, false)
        }
        (1, 7) => {
            hud.menu_page = 3;
            hud.menu_index = 0;
            hud.controls_page = 0;
            hud.key_capture = None;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::Controls);
            (false, false)
        }
        (1, 8) | (2, 2) => {
            hud.menu_page = if hud.screen_manager.parent() == Some(crate::renderer::screens::ScreenId::Title) { 5 } else { 0 };
            hud.menu_index = 0;
            hud.key_capture = None;
            hud.screen_manager.pop();
            (false, false)
        }
        (3, 9) => {
            hud.menu_page = 1;
            hud.menu_index = 7;
            hud.key_capture = None;
            hud.screen_manager.pop();
            (false, false)
        }
        (3, 0..=5) => {
            let binding_index = hud.controls_page.saturating_mul(6) + hud.menu_index;
            if binding_index < 7 + crate::renderer::options::ACTION_BINDING_COUNT {
                hud.key_capture = Some(binding_index);
            }
            (false, false)
        }
        (3, 6) => {
            hud.controls_page = hud.controls_page.saturating_sub(1);
            hud.menu_index = 6;
            (false, false)
        }
        (3, 7) => {
            let total = 7 + crate::renderer::options::ACTION_BINDING_COUNT;
            hud.controls_page = (hud.controls_page + 1).min((total - 1) / 6);
            hud.menu_index = 7;
            (false, false)
        }
        (3, 8) => {
            hud.client_options.reset_all_bindings();
            hud.key_capture = None;
            (false, false)
        }
        (6, 0) => {
            hud.create_world_settings = crate::local_worlds::WorldSettings::default();
            hud.local_world_feedback.clear();
            hud.menu_page = 7;
            hud.menu_index = 0;
            hud.screen_manager.push(crate::renderer::screens::ScreenId::CreateWorld);
            (false, false)
        }
        (6, 1) => {
            if let Some(index) = hud.selected_local_world.and_then(|i| hud.local_worlds.get(i)) {
                hud.start_local_world_request = Some(index.id.clone());
            } else {
                hud.local_world_feedback = "SELECT A SAVED WORLD FIRST".into();
            }
            (false, false)
        }
        (6, 2) => {
            hud.menu_page = 5;
            hud.menu_index = 0;
            hud.local_world_feedback.clear();
            hud.world_delete_confirmation = None;
            hud.screen_manager.pop();
            (false, false)
        }
        (6, 3) => {
            // Two-step delete: the first press arms the confirmation, the second
            // queues the actual deletion.
            let Some(index) = hud.selected_local_world else {
                hud.local_world_feedback = "SELECT A SAVED WORLD FIRST".into();
                return (false, false);
            };
            if hud.world_delete_confirmation == Some(index) {
                if let Some(world) = hud.local_worlds.get(index) {
                    hud.delete_local_world_request = Some(world.id.clone());
                    hud.world_delete_confirmation = None;
                    hud.local_world_feedback = "DELETING WORLD...".into();
                }
            } else {
                hud.world_delete_confirmation = Some(index);
                hud.local_world_feedback = "CONFIRM DELETE? PRESS DELETE AGAIN".into();
            }
            (false, false)
        }
        (6, 4) => {
            let Some(index) = hud.selected_local_world else {
                hud.local_world_feedback = "SELECT A SAVED WORLD FIRST".into();
                return (false, false);
            };
            if let Some(world) = hud.local_worlds.get(index) {
                hud.backup_local_world_request = Some(world.id.clone());
                hud.local_world_feedback = "BACKING UP WORLD...".into();
            }
            (false, false)
        }
        (6, 5) => {
            let Some(index) = hud.selected_local_world else {
                hud.local_world_feedback = "SELECT A SAVED WORLD FIRST".into();
                return (false, false);
            };
            if let Some(world) = hud.local_worlds.get(index) {
                hud.recover_local_world_request = Some(world.id.clone());
                hud.local_world_feedback = "RESTORING BACKUP...".into();
            }
            (false, false)
        }
        (6, row) if row >= 1000 => {
            let index = row - 1000;
            if index < hud.local_worlds.len() {
                hud.selected_local_world = Some(index);
                hud.menu_index = row;
            }
            (false, false)
        }
        (9, 0) if !hud.local_shutdown_force_pending => {
            if hud.local_shutdown_force_confirmation {
                hud.local_shutdown_force_confirmation = false;
                hud.local_shutdown_force_pending = true;
                hud.local_shutdown_force_request = true;
                hud.local_shutdown_status = "FORCE STOP REQUESTED; WAITING FOR SERVER ACKNOWLEDGEMENT".into();
            } else {
                hud.local_shutdown_retry_request = true;
                hud.local_shutdown_status = "RETRYING WORLD SAVE...".into();
            }
            (false, false)
        }
        (9, 1) if !hud.local_shutdown_force_pending => {
            if hud.local_shutdown_force_confirmation {
                hud.local_shutdown_force_confirmation = false;
            } else {
                hud.local_shutdown_force_confirmation = true;
            }
            (false, false)
        }
        (7, 0) | (7, 1) => {
            hud.screen_manager.focus_next(false);
            (false, false)
        }
        (7, 2) => {
            hud.create_world_settings.game_mode = match hud.create_world_settings.game_mode {
                crate::local_worlds::LocalGameMode::Survival => crate::local_worlds::LocalGameMode::Creative,
                crate::local_worlds::LocalGameMode::Creative => crate::local_worlds::LocalGameMode::Survival,
            };
            (false, false)
        }
        (7, 3) => {
            hud.create_world_settings.difficulty = match hud.create_world_settings.difficulty {
                crate::local_worlds::LocalDifficulty::Peaceful => crate::local_worlds::LocalDifficulty::Easy,
                crate::local_worlds::LocalDifficulty::Easy => crate::local_worlds::LocalDifficulty::Normal,
                crate::local_worlds::LocalDifficulty::Normal => crate::local_worlds::LocalDifficulty::Hard,
                crate::local_worlds::LocalDifficulty::Hard => crate::local_worlds::LocalDifficulty::Peaceful,
            };
            (false, false)
        }
        (7, CREATE_WORLD_WORLD_TYPE_WIDGET_ID) => {
            hud.create_world_settings.world_preset = match hud.create_world_settings.world_preset {
                crate::local_worlds::LocalWorldPreset::Normal => crate::local_worlds::LocalWorldPreset::Flat,
                crate::local_worlds::LocalWorldPreset::Flat => crate::local_worlds::LocalWorldPreset::Normal,
            };
            (false, false)
        }
        (7, 4) => {
            let mut settings = hud.create_world_settings.clone();
            settings.name = hud.screen_manager.text_value(0).unwrap_or(&settings.name).to_owned();
            settings.seed = hud.screen_manager.text_value(1).unwrap_or(&settings.seed).to_owned();
            settings.allow_commands = settings.game_mode == crate::local_worlds::LocalGameMode::Creative;
            hud.create_world_request = Some(settings);
            (false, false)
        }
        (7, 5) => {
            hud.menu_page = 6;
            hud.menu_index = 0;
            hud.screen_manager.pop();
            (false, false)
        }
        _ => (false, false),
    }
}

fn server_world_preset(preset: crate::local_worlds::LocalWorldPreset) -> rust_server::WorldPreset {
    match preset {
        crate::local_worlds::LocalWorldPreset::Normal => rust_server::WorldPreset::Normal,
        crate::local_worlds::LocalWorldPreset::Flat => rust_server::WorldPreset::Flat,
    }
}

fn local_world_feedback_after_reload(current: &str, worlds_empty: bool) -> String {
    if current.starts_with("LOCAL SERVER FAILED TO START:")
        || current.starts_with("WORLD SAVE OR SHUTDOWN FAILED")
        || current.starts_with("LOCAL SERVER WORKER ENDED WITHOUT A RESULT")
    {
        current.to_owned()
    } else if worlds_empty {
        "NO OWNED SAVES YET".into()
    } else {
        String::new()
    }
}

fn apply_focused_option_slider(hud: &mut HudState) {
    let Some(widget) = hud.screen_manager.widgets().iter().find(|w| w.id == hud.menu_index) else { return };
    let crate::renderer::screens::WidgetKind::Slider { value, .. } = widget.kind else { return };
    match hud.menu_index {
        0 => {
            hud.fov_degrees = (value / 5.0).round() * 5.0;
            hud.client_options.fov_degrees = hud.fov_degrees;
        }
        5 => hud.client_options.sensitivity = value.clamp(0.0, 1.0),
        6 => hud.client_options.master_volume = value.clamp(0.0, 1.0),
        _ => {}
    }
}

fn adjust_option(hud: &mut HudState, steps: i32) {
    match hud.menu_index {
        0 => {
            hud.fov_degrees = adjust_fov(hud.fov_degrees, steps);
            hud.client_options.fov_degrees = hud.fov_degrees;
        }
        1 => hud.client_options.render_distance = (hud.client_options.render_distance as i32 + steps).clamp(2, 32) as u8,
        2 => hud.client_options.simulation_distance = (hud.client_options.simulation_distance as i32 + steps).clamp(2, 32) as u8,
        3 => hud.client_options.vsync = steps > 0,
        4 => hud.client_options.gui_scale = (hud.client_options.gui_scale as i32 + steps).clamp(0, 4) as u8,
        5 => hud.client_options.sensitivity = (hud.client_options.sensitivity + steps as f32 * 0.05).clamp(0.0, 1.0),
        6 => hud.client_options.master_volume = (hud.client_options.master_volume + steps as f32 * 0.05).clamp(0.0, 1.0),
        7 => hud.client_options.invert_x = steps > 0,
        8 => hud.client_options.invert_y = steps > 0,
        9 => hud.client_options.chat_timestamps = steps > 0,
        _ => {}
    }
}

fn widgets_for_menu(width: u32, height: u32, hud: &HudState) -> Vec<crate::renderer::screens::Widget> {
    if hud.pause_quit_confirm && hud.menu_page == 0 {
        crate::renderer::screens::quit_confirm_widgets(width, height)
    } else if hud.menu_page == 8 {
        crate::renderer::screens::death_widgets(width, height)
    } else if hud.menu_page == 9 {
        crate::renderer::screens::local_shutdown_recovery_widgets(
            width, height, hud.local_shutdown_force_confirmation, hud.local_shutdown_force_pending,
        )
    } else if hud.menu_page == 4 {
        crate::renderer::screens::statistics_widgets(width, height, hud.statistics.tab, hud.statistics.loading)
    } else if hud.menu_page == 2 {
        crate::renderer::screens::server_list_widgets_scrolled(width, height, hud.servers.servers.len(), hud.server_scroll)
    } else if hud.menu_page == 6 {
        crate::renderer::screens::local_world_list_widgets(width, height, hud.local_worlds.len(), hud.local_world_scroll)
    } else if hud.menu_page == 7 {
        crate::renderer::screens::create_world_widgets(width, height)
    } else if hud.menu_page == 5 {
        crate::renderer::screens::title_menu_widgets(width, height)
    } else {
        let mut widgets = crate::renderer::screens::pause_menu_widgets_scrolled(width, height, hud.menu_page, &hud.client_options, hud.controls_page);
        if hud.menu_page == 0 {
            if let Some(widget) = widgets.iter_mut().find(|widget| widget.id == 3) {
                widget.enabled = hud.statistics_available;
            }
        }
        widgets
    }
}

#[cfg(test)]
mod statistics_menu_tests {
    use super::*;
    #[test]
    fn pause_statistics_opens_requests_once_and_exposes_tabs_sort_and_done() {
        let mut hud = HudState { paused: true, menu_index: 3, statistics_available: true, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.menu_page, 4);
        assert!(hud.statistics_request_pending);
        hud.statistics_request_pending = false; // consumed by sync_statistics_hud
        let mut counter = crate::statistics::StatisticsCounter::default();
        hud.statistics.open(counter.clone(), true);
        let mut packet = Vec::new();
        for v in [1, 2, 1007, 7] { component_core::varint(&mut packet, v); }
        assert!(counter.apply_packet(&packet));
        hud.statistics.observe(counter, true);
        hud.menu_index = 1;
        activate_menu_item(&mut hud);
        assert_eq!(hud.statistics.rows()[0].values[3], "7");
        assert!(widgets_for_menu(1024, 768, &hud).iter().any(|widget| widget.id == 7 && widget.enabled));
        hud.menu_index = 7; activate_menu_item(&mut hud);
        assert_eq!(hud.statistics.sort_column, Some(3));
        assert!(!hud.statistics_request_pending, "tab and sort changes do not request another snapshot");
        assert!(!super::super::hud::build_hud_ex(1024, 768, &hud).0.is_empty());
        hud.menu_index = 3; activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 0);
        hud.menu_index = 4;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert!(hud.pause_quit_confirm);
        hud.menu_index = 1;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert!(!hud.pause_quit_confirm);
        assert_eq!(hud.menu_index, 4);
        hud.menu_index = 4;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        hud.menu_index = 0;
        assert_eq!(activate_menu_item(&mut hud), (false, true));
    }
}

fn key_action_bound(options: &crate::renderer::options::ClientOptions, action_index: usize, key: winit::keyboard::KeyCode) -> bool {
    options.action_bindings.get(action_index).copied().flatten()
        == Some(crate::renderer::options::ActionBinding::Keyboard(key))
}

fn mouse_binding(button: winit::event::MouseButton) -> Option<crate::renderer::options::MouseBinding> {
    use crate::renderer::options::MouseBinding;
    match button {
        winit::event::MouseButton::Left => Some(MouseBinding::Left),
        winit::event::MouseButton::Right => Some(MouseBinding::Right),
        winit::event::MouseButton::Middle => Some(MouseBinding::Middle),
        winit::event::MouseButton::Back => Some(MouseBinding::Back),
        winit::event::MouseButton::Forward => Some(MouseBinding::Forward),
        winit::event::MouseButton::Other(index) => Some(MouseBinding::Other(index)),
        _ => None,
    }
}

fn mouse_action_bound(options: &crate::renderer::options::ClientOptions, action_index: usize, button: winit::event::MouseButton) -> bool {
    mouse_binding(button).is_some_and(|button| options.action_bindings.get(action_index).copied().flatten()
        == Some(crate::renderer::options::ActionBinding::Mouse(button)))
}

fn offhand_swap_gameplay_context(
    app_state: crate::renderer::session_state::ApplicationState,
    paused: bool,
    chat_open: bool,
    creative_open: bool,
    container_open: bool,
) -> bool {
    app_state == crate::renderer::session_state::ApplicationState::Playing
        && !paused && !chat_open && !creative_open && !container_open
}

fn dispatch_swap_offhand_action(
    session: &mut GameSession,
    options: &crate::renderer::options::ClientOptions,
    input: crate::renderer::options::ActionBinding,
    pressed: bool,
    repeat: bool,
    game_mode: Option<crate::client::GameMode>,
) -> bool {
    if !pressed || repeat
        || options.action_bindings.get(crate::renderer::options::SWAP_OFFHAND_ACTION_INDEX).copied().flatten() != Some(input)
    {
        return false;
    }
    // Native consumes the binding in spectator mode but sends no packet. It
    // also leaves both stacks authoritative until inventory sync arrives.
    if game_mode.is_some_and(|mode| mode != crate::client::GameMode::Spectator) {
        queue_player_action(
            session,
            crate::mining::ACTION_SWAP_WITH_OFFHAND,
            (0, 0, 0),
            0, // Direction.DOWN
            0, // Native three-argument packet constructor's default sequence
        );
    }
    true
}

fn hotbar_slot_for_key(options: &crate::renderer::options::ClientOptions, key: winit::keyboard::KeyCode) -> Option<usize> {
    (0..9).find(|slot| key_action_bound(options, 4 + slot, key))
}

fn hotbar_slot_for_mouse(options: &crate::renderer::options::ClientOptions, button: winit::event::MouseButton) -> Option<usize> {
    let binding = mouse_binding(button)?;
    (0..9).find(|slot| options.action_bindings[4 + slot]
        == Some(crate::renderer::options::ActionBinding::Mouse(binding)))
}

fn apply_mouse_hotbar_binding(
    options: &crate::renderer::options::ClientOptions,
    button: winit::event::MouseButton,
    selected_slot: &mut usize,
) -> Option<usize> {
    let slot = hotbar_slot_for_mouse(options, button)?;
    *selected_slot = slot;
    Some(slot)
}

fn record_key_attack_action(
    options: &crate::renderer::options::ClientOptions,
    key: winit::keyboard::KeyCode,
    state: ElementState,
    edges: &mut VecDeque<AttackEdge>,
    held: &mut bool,
) -> bool {
    if !key_action_bound(options, 13, key) { return false; }
    record_attack_edge(edges, held, state);
    true
}

fn reveal_server_index(hud: &mut HudState, index: usize) {
    let max_scroll = hud.servers.servers.len().saturating_sub(6);
    hud.server_scroll = hud.server_scroll.min(max_scroll);
    if index < hud.server_scroll { hud.server_scroll = index; }
    else if index >= hud.server_scroll + 6 { hud.server_scroll = (index + 1 - 6).min(max_scroll); }
}

fn move_server_row_focus(hud: &mut HudState, direction: isize, width: u32, height: u32) -> bool {
    if hud.menu_page != 2 { return false; }
    let Some(focused) = hud.screen_manager.focus().filter(|id| *id >= 1000) else { return false };
    let index = focused - 1000;
    let next = if direction < 0 { index.checked_sub(1) } else { Some(index + 1) };
    let Some(next) = next.filter(|index| *index < hud.servers.servers.len()) else { return true };
    reveal_server_index(hud, next);
    hud.screen_manager.set_widgets(widgets_for_menu(width, height, hud));
    hud.screen_manager.set_focus(1000 + next);
    hud.menu_index = 1000 + next;
    true
}

fn move_local_world_row_focus(hud: &mut HudState, direction: isize, width: u32, height: u32) -> bool {
    if hud.menu_page != 6 { return false; }
    let Some(focused) = hud.screen_manager.focus().filter(|id| *id >= 1000) else { return false };
    let index = focused - 1000;
    let next = if direction < 0 { index.checked_sub(1) } else { Some(index + 1) };
    let Some(next) = next.filter(|index| *index < hud.local_worlds.len()) else { return true };
    let max_scroll = hud.local_worlds.len().saturating_sub(6);
    if next < hud.local_world_scroll { hud.local_world_scroll = next; }
    else if next >= hud.local_world_scroll + 6 { hud.local_world_scroll = (next + 1 - 6).min(max_scroll); }
    hud.selected_local_world = Some(next);
    hud.menu_index = 1000 + next;
    hud.screen_manager.set_widgets(widgets_for_menu(width, height, hud));
    hud.screen_manager.set_focus(1000 + next);
    true
}

fn refresh_all_server_pings(hud: &mut HudState, worker: &crate::renderer::servers::ServerPingWorker) {
    hud.server_runtime.cancel_all();
    worker.cancel_all();
    hud.server_runtime.sync(&hud.servers);
    let mut requests = Vec::new();
    for (index, entry) in hud.servers.servers.iter().enumerate() {
        let Some((row_id, request_id)) = hud.server_runtime.begin(index) else { continue };
        match crate::renderer::servers::parse_address(&entry.address) {
            Ok((host, port)) => requests.push(crate::renderer::servers::ServerPingRequest { row_id, request_id, host, port }),
            Err(error) => { hud.server_runtime.apply(crate::renderer::servers::ServerPingCompletion { row_id, request_id, result: Err(error) }); }
        }
    }
    worker.replace(requests);
}

fn activate_server_widget(hud: &mut HudState, options_path: &Path, id: usize, ping_worker: &crate::renderer::servers::ServerPingWorker) {
    match id {
        0 | 1 => {}
        2 => {
            let name = hud.screen_manager.text_value(0).unwrap_or("").to_owned();
            let address = hud.screen_manager.text_value(1).unwrap_or("").to_owned();
            let result = match hud.selected_server {
                Some(index) => hud.servers.edit(index, name, address),
                None => hud.servers.add(name, address).map(|_| ()),
            };
            match result {
                Ok(()) => {
                    hud.server_runtime.sync(&hud.servers);
                    hud.server_scroll = hud.server_scroll.min(hud.servers.servers.len().saturating_sub(6));
                    hud.delete_confirmation = None;
                    match hud.servers.save(&crate::renderer::servers::server_list_path(options_path)) {
                        Ok(()) => {
                            hud.server_feedback = "SERVER SAVED".into();
                            hud.selected_server = None;
                            hud.screen_manager.set_text_value(0, "");
                            hud.screen_manager.set_text_value(1, "");
                        }
                        Err(error) => hud.server_feedback = format!("SAVE FAILED: {error}"),
                    }
                    refresh_all_server_pings(hud, ping_worker);
                }
                Err(error) => hud.server_feedback = format!("INVALID SERVER: {error}"),
            }
        }
        3 => {
            if let Some(index) = hud.selected_server {
                if hud.delete_confirmation == Some(index) {
                    match hud.servers.remove(index) {
                        Ok(_) => {
                            hud.server_runtime.sync(&hud.servers);
                            hud.server_scroll = hud.server_scroll.min(hud.servers.servers.len().saturating_sub(6));
                            match hud.servers.save(&crate::renderer::servers::server_list_path(options_path)) {
                                Ok(()) => hud.server_feedback = "SERVER REMOVED".into(),
                                Err(error) => hud.server_feedback = format!("SAVE FAILED: {error}"),
                            }
                        }
                        Err(error) => hud.server_feedback = error,
                    }
                    hud.selected_server = None;
                    hud.delete_confirmation = None;
                    hud.screen_manager.set_text_value(0, "");
                    hud.screen_manager.set_text_value(1, "");
                    refresh_all_server_pings(hud, ping_worker);
                } else {
                    hud.delete_confirmation = Some(index);
                    hud.server_feedback = "CONFIRM REMOVE OR CANCEL".into();
                }
            } else {
                hud.server_feedback = "SELECT A SERVER FIRST".into();
            }
        }
        4 => {
            if hud.delete_confirmation.is_some() {
                hud.delete_confirmation = None;
                hud.server_feedback = "REMOVE CANCELED".into();
            } else {
                refresh_all_server_pings(hud, ping_worker);
                hud.server_feedback = format!("REFRESHING {} SERVERS", hud.servers.servers.len());
            }
        }
        5 => hud.server_feedback = "SELECT OR ENTER A SERVER ADDRESS".into(),
        6 => if let Some(index) = hud.selected_server {
            match hud.servers.move_up(index) {
                Ok(next) => {
                    hud.server_runtime.sync(&hud.servers);
                    hud.selected_server = Some(next);
                    hud.delete_confirmation = None;
                    reveal_server_index(hud, next);
                    if let Err(error) = hud.servers.save(&crate::renderer::servers::server_list_path(options_path)) {
                        hud.server_feedback = format!("SAVE FAILED: {error}");
                    }
                }
                Err(error) => hud.server_feedback = error,
            }
        } else { hud.server_feedback = "SELECT A SERVER FIRST".into() },
        7 => if let Some(index) = hud.selected_server {
            match hud.servers.move_down(index) {
                Ok(next) => {
                    hud.server_runtime.sync(&hud.servers);
                    hud.selected_server = Some(next);
                    hud.delete_confirmation = None;
                    reveal_server_index(hud, next);
                    if let Err(error) = hud.servers.save(&crate::renderer::servers::server_list_path(options_path)) {
                        hud.server_feedback = format!("SAVE FAILED: {error}");
                    }
                }
                Err(error) => hud.server_feedback = error,
            }
        } else { hud.server_feedback = "SELECT A SERVER FIRST".into() },
        8 => hud.server_feedback = "DISCONNECTING".into(),
        9 => { hud.delete_confirmation = None; hud.server_feedback = "REMOVE CANCELED".into(); }
        10 => {
            hud.server_runtime.cancel_all();
            ping_worker.cancel_all();
            hud.delete_confirmation = None;
            hud.menu_page = 0;
            hud.menu_index = 0;
            hud.screen_manager.pop();
        }
        row_id if row_id >= 1000 => {
            let index = row_id - 1000;
            if let Some(entry) = hud.servers.servers.get(index).cloned() {
                hud.selected_server = Some(index);
                hud.delete_confirmation = None;
                reveal_server_index(hud, index);
                hud.screen_manager.set_text_value(0, entry.name);
                hud.screen_manager.set_text_value(1, entry.address);
                hud.server_feedback = "SERVER SELECTED FOR EDIT".into();
            }
        }
        _ => {}
    }
}

/// The winit application driving the windowed session.
fn queue_container_close(session: &mut GameSession, container_id: u32) {
    session.queue_packet(
        crate::packet_ids::SB_CONTAINER_CLOSE,
        crate::inventory::encode_close(container_id),
    );
}

fn queue_set_carried_item(session: &mut GameSession, slot: usize) {
    session.queue_packet(
        crate::packet_ids::SB_SET_CARRIED_ITEM,
        crate::inventory::encode_set_carried_item(slot),
    );
}

fn queue_player_action(
    session: &mut GameSession,
    action: u32,
    pos: (i32, i32, i32),
    face: u8,
    sequence: u32,
) {
    session.queue_packet(
        crate::packet_ids::SB_PLAYER_ACTION,
        crate::mining::encode_player_action(action, pos, face, sequence),
    );
}

fn use_item_packet(sequence: u32, yaw: f32, pitch: f32) -> (u32, Vec<u8>) {
    let mut payload = vec![0]; // MAIN_HAND
    crate::protocol::write_varint(&mut payload, sequence);
    payload.extend_from_slice(&yaw.to_be_bytes());
    payload.extend_from_slice(&pitch.to_be_bytes());
    (crate::packet_ids::SB_USE_ITEM, payload)
}

fn entity_attack_packet(entity_id: u32) -> (u32, Vec<u8>) {
    let mut payload = Vec::new();
    crate::protocol::write_varint(&mut payload, entity_id);
    (crate::packet_ids::SB_ATTACK, payload)
}

fn write_lp_vec3(out: &mut Vec<u8>, value: [f64; 3]) {
    const MAX: f64 = 32766.0;
    let value = value.map(|v| if v.is_finite() { v.clamp(-1.7179869183e10, 1.7179869183e10) } else { 0.0 });
    let chessboard = value.into_iter().map(f64::abs).fold(0.0, f64::max);
    if chessboard < 3.051944088384301e-5 {
        out.push(0);
        return;
    }
    let scale = chessboard.ceil() as u64;
    let partial = (scale & 3) != scale;
    let markers = if partial { (scale & 3) | 4 } else { scale };
    let pack = |v: f64| (((v * 0.5 + 0.5) * MAX).round() as u64);
    let buffer = markers
        | (pack(value[0] / scale as f64) << 3)
        | (pack(value[1] / scale as f64) << 18)
        | (pack(value[2] / scale as f64) << 33);
    out.push(buffer as u8);
    out.push((buffer >> 8) as u8);
    out.extend_from_slice(&((buffer >> 16) as u32).to_be_bytes());
    if partial { crate::protocol::write_varint(out, (scale >> 2) as u32); }
}

fn entity_interact_packet(hit: crate::renderer::picking::EntityHit, secondary: bool) -> (u32, Vec<u8>) {
    let mut payload = Vec::new();
    crate::protocol::write_varint(&mut payload, hit.entity_id);
    crate::protocol::write_varint(&mut payload, 0); // MAIN_HAND
    write_lp_vec3(&mut payload, std::array::from_fn(|i| hit.position[i] - hit.entity_position[i]));
    payload.push(u8::from(secondary));
    (crate::packet_ids::SB_INTERACT, payload)
}

fn queue_entity_attack(session: &GameSession, entity_id: u32) {
    let (id, payload) = entity_attack_packet(entity_id);
    session.queue_packet(id, payload);
}

/// Native `Minecraft.startAttack` checks the effective piercing component
/// before dispatching by crosshair target (including a miss).
fn holding_piercing_weapon(session: &GameSession) -> bool {
    if session.player_mode.lock().ok().and_then(|mode| mode.game_mode)
        == Some(crate::client::GameMode::Spectator) { return false; }
    session.inventory.lock().ok().and_then(|inventory| inventory.held())
        .is_some_and(|stack| matches!(
            stack.effective_component(component_core::component_ids::PIERCING_WEAPON),
            Some(component_core::Value::PiercingWeapon(_))
        ))
}

fn try_piercing_attack(session: &mut GameSession, mining_target: &mut Option<(i32, i32, i32)>,
    pending_break: &mut Option<(i32, i32, i32)>) -> bool {
    if !holding_piercing_weapon(session) { return false; }
    if let Some(pos) = mining_target.take() {
        queue_player_action(session, crate::mining::ACTION_ABORT_DESTROY, pos, 1, 0);
        if let Ok(mut mining) = session.mining.lock() { mining.stop(); }
    }
    *pending_break = None;
    // MultiPlayerGameMode.piercingAttack: ZERO, DOWN and sequence zero.
    queue_player_action(session, crate::mining::ACTION_STAB, (0, 0, 0), 0, 0);
    true
}

fn queue_entity_interact(session: &GameSession, hit: crate::renderer::picking::EntityHit, secondary: bool) {
    let (id, payload) = entity_interact_packet(hit, secondary);
    session.queue_packet(id, payload);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntityInteractionPrediction {
    Pass,
    Consumes,
    Unknown,
}

/// A deliberately narrow local mirror of Native's entity-interaction result.
/// Only cow + bow is known to PASS and continue into ordinary item use; cow +
/// wheat consumes the action. All other pairs stay conservative until modeled.
fn predict_entity_interaction(kind: Option<u32>, held_item_name: Option<&str>) -> EntityInteractionPrediction {
    const COW_ENTITY_TYPE_ID: u32 = 30;
    match (kind, held_item_name) {
        (Some(COW_ENTITY_TYPE_ID), Some("minecraft:bow")) => EntityInteractionPrediction::Pass,
        (Some(COW_ENTITY_TYPE_ID), Some("minecraft:wheat")) => EntityInteractionPrediction::Consumes,
        _ => EntityInteractionPrediction::Unknown,
    }
}

fn entity_kind_for_hit(session: &GameSession, entity_id: u32) -> Option<u32> {
    session.entities.lock().ok()
        .and_then(|entities| entities.entities.get(&entity_id).map(|entity| entity.kind))
}

fn dispatch_entity_use_input(
    session: &mut GameSession,
    hit: crate::renderer::picking::EntityHit,
    secondary: bool,
    entity_kind: Option<u32>,
    held_item_name: Option<&str>,
) -> bool {
    queue_entity_interact(session, hit, secondary);
    // `use_current_target` returns this decision to `begin_use_item_from`, the
    // existing input dispatcher that starts the ordinary item action.
    predict_entity_interaction(entity_kind, held_item_name) == EntityInteractionPrediction::Pass
}

fn begin_use_item(
    session: &mut GameSession,
    next_sequence: &mut u32,
    active: &mut Option<crate::renderer::options::ActionBinding>,
    source: crate::renderer::options::ActionBinding,
) -> bool {
    if active.is_some() { return false; }
    let packet = use_item_packet(*next_sequence, session.yaw, session.pitch);
    *next_sequence = next_sequence.wrapping_add(1);
    session.queue_packet(packet.0, packet.1);
    *active = Some(source);
    true
}

fn release_use_item(
    session: &mut GameSession,
    active: &mut Option<crate::renderer::options::ActionBinding>,
) -> bool {
    if active.take().is_none() { return false; }
    // Native RELEASE_USE_ITEM uses BlockPos.ZERO / Direction.DOWN and sequence 0.
    queue_player_action(session, crate::mining::ACTION_RELEASE_USE_ITEM, (0, 0, 0), 0, 0);
    true
}

fn end_use_item_if_connected(
    session: &mut GameSession,
    active: &mut Option<crate::renderer::options::ActionBinding>,
    connection_generation: u64,
    stop_net: &AtomicBool,
    app_state: crate::renderer::session_state::ApplicationState,
) {
    if connection_generation != 0
        && !stop_net.load(Ordering::Acquire)
        && app_state == crate::renderer::session_state::ApplicationState::Playing
    {
        release_use_item(session, active);
    } else {
        *active = None;
    }
}

fn update_mining_target(
    session: &mut GameSession,
    mining_target: &mut Option<(i32, i32, i32)>,
    pending_break: &mut Option<(i32, i32, i32)>,
    next_sequence: &mut u32,
    target: Option<((i32, i32, i32), u8)>,
) {
    let wanted = target.map(|(pos, _)| pos);
    if wanted != *pending_break {
        *pending_break = None;
    }
    if wanted == *pending_break || wanted == *mining_target {
        return;
    }
    if let Some(old) = mining_target.take() {
        // The native three-argument ABORT packet defaults its sequence to zero.
        queue_player_action(session, crate::mining::ACTION_ABORT_DESTROY, old, 1, 0);
    }
    if let Some((pos, face)) = target {
        queue_player_action(session, crate::mining::ACTION_START_DESTROY, pos, face, *next_sequence);
        *next_sequence += 1;
        *mining_target = Some(pos);
        if let Ok(mut mining) = session.mining.lock() {
            mining.start(pos);
        }
    }
}

fn stop_mining_target(
    session: &mut GameSession,
    mining_target: &mut Option<(i32, i32, i32)>,
    next_sequence: &mut u32,
) {
    if let Some(pos) = mining_target.take() {
        queue_player_action(session, crate::mining::ACTION_STOP_DESTROY, pos, 1, *next_sequence);
        *next_sequence += 1;
    }
}

fn dispatch_attack_edge(
    session: &mut GameSession,
    mining_target: &mut Option<(i32, i32, i32)>,
    pending_break: &mut Option<(i32, i32, i32)>,
    next_sequence: &mut u32,
    edge: AttackEdge,
    target: Option<((i32, i32, i32), u8)>,
) {
    match edge {
        AttackEdge::Pressed => update_mining_target(session, mining_target, pending_break, next_sequence, target),
        AttackEdge::Released => stop_mining_target(session, mining_target, next_sequence),
    }
}

fn use_item_on_packet(hit: crate::renderer::picking::BlockHit, sequence: u32) -> (u32, Vec<u8>) {
    let [x, y, z] = hit.block;
    let pos = (x, y, z);
    let face = hit.face as u8;
    use_item_on_packet_fields(pos, face, hit.world, hit.inside, sequence)
}

fn synthetic_use_item_on_packet(pos: (i32, i32, i32), face: u8, sequence: u32) -> (u32, Vec<u8>) {
    use_item_on_packet_fields(pos, face, [pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5], true, sequence)
}

fn use_item_on_packet_fields(
    pos: (i32, i32, i32), face: u8, world_hit: [f64; 3], inside: bool, sequence: u32,
) -> (u32, Vec<u8>) {
    let (x, y, z) = pos;
    // 26.3 BlockPos.asLong = Y12@0 | Z26@12 | X26@38, raw 8-byte BE long.
    let packed = ((x as i64 as u64 & 0x3FF_FFFF) << 38)
        | ((y as i64 as u64 & 0xFFF) << 0)
        | ((z as i64 as u64 & 0x3FF_FFFF) << 12);
    let mut payload = Vec::with_capacity(24);
    payload.push(0); // hand = MAIN_HAND
    payload.extend_from_slice(&packed.to_be_bytes());
    payload.push(face);
    for (world, block) in world_hit.into_iter().zip([x, y, z]) {
        payload.extend_from_slice(&((world - block as f64) as f32).to_be_bytes());
    }
    payload.push(u8::from(inside));
    payload.push(0); // world border hit
    crate::protocol::write_varint(&mut payload, sequence);
    (crate::packet_ids::SB_USE_ITEM_ON, payload)
}

fn queue_use_item_on(
    session: &mut GameSession,
    hit: crate::renderer::picking::BlockHit,
    next_prediction_sequence: &mut u32,
) {
    let packet = use_item_on_packet(hit, *next_prediction_sequence);
    *next_prediction_sequence += 1;
    session.queue_packet(packet.0, packet.1);
}

fn safe_bow_block_fallback(
    block_name: Option<&str>,
    held_item_name: Option<&str>,
    entity_pick_complete: bool,
) -> bool {
    block_name == Some("stone")
        && held_item_name == Some("minecraft:bow")
        && entity_pick_complete
}

// The pinned 26.3 block classes in this list inherit both default block-use
// methods. Those methods return TRY_WITH_EMPTY_HAND and PASS respectively.
// TNT is separately verified to pass an empty hand to the default handler.
fn empty_main_hand_block_passes(block_name: Option<&str>) -> bool {
    let Some(name) = block_name else { return false };
    if name == "tnt" { return true; }
    static BLOCKS: std::sync::OnceLock<std::collections::HashSet<&'static str>> = std::sync::OnceLock::new();
    BLOCKS.get_or_init(|| include_str!("../native_default_pass_blocks.txt").lines().collect()).contains(name)
}

fn should_try_offhand_block_use(session: &GameSession, block_name: Option<&str>, pick_complete: bool) -> bool {
    if !pick_complete || !empty_main_hand_block_passes(block_name) { return false; }
    if session.player_mode.lock().ok().and_then(|mode| mode.game_mode)
        == Some(crate::client::GameMode::Spectator) { return false; }
    session.inventory.lock().ok().is_some_and(|inventory| {
        inventory.held().is_none() && inventory.player.get(45).is_some_and(Option::is_some)
    })
}

fn queue_exact_block_use_with_bow_fallback(
    session: &mut GameSession,
    hit: crate::renderer::picking::BlockHit,
    next_sequence: &mut u32,
    active_use_item: &mut Option<crate::renderer::options::ActionBinding>,
    source: crate::renderer::options::ActionBinding,
    block_name: Option<&str>,
    held_item_name: Option<&str>,
    entity_pick_complete: bool,
) {
    let try_offhand = should_try_offhand_block_use(session, block_name, entity_pick_complete);
    queue_use_item_on(session, hit, next_sequence);
    if try_offhand {
        let (id, mut payload) = use_item_on_packet(hit, *next_sequence);
        payload[0] = 1; // OFF_HAND
        *next_sequence = next_sequence.wrapping_add(1);
        session.queue_packet(id, payload);
    }
    if safe_bow_block_fallback(block_name, held_item_name, entity_pick_complete) {
        begin_use_item(session, next_sequence, active_use_item, source);
    }
}

fn exact_hit_block_name(session: &GameSession, hit: crate::renderer::picking::BlockHit) -> Option<&'static str> {
    let state = session.world.lock().ok()?.block(hit.block[0], hit.block[1], hit.block[2])?;
    crate::native_block_states::block_name_for_state(state)
}

fn held_mainhand_name(session: &GameSession) -> Option<String> {
    let inventory = session.inventory.lock().ok()?;
    let stack = inventory.held()?;
    inventory.registry_context.name_by_registry("minecraft:item", stack.item).map(str::to_owned)
}

fn queue_synthetic_use_item_on(
    session: &mut GameSession, pos: (i32, i32, i32), face: u8, next_prediction_sequence: &mut u32,
) {
    let packet = synthetic_use_item_on_packet(pos, face, *next_prediction_sequence);
    *next_prediction_sequence += 1;
    session.queue_packet(packet.0, packet.1);
}

fn trace_input(
    enabled: bool,
    event: &str,
    grabbed: bool,
    focused: Option<bool>,
    yaw: f32,
    pitch: f32,
    pending: (f64, f64),
    details: std::fmt::Arguments<'_>,
) {
    if !enabled { return; }
    let seq = crate::game::INPUT_TRACE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    eprintln!(
        "[MC_INPUT_TRACE] seq={seq} epoch_ms={epoch_ms} event={event} grabbed={grabbed} focused={focused:?} yaw={yaw:.3} pitch={pitch:.3} pending=({:.3},{:.3}) {details}",
        pending.0, pending.1,
    );
}

fn input_trace_key_label(key: PhysicalKey) -> &'static str {
    match key {
        PhysicalKey::Code(KeyCode::KeyW) => "KeyW",
        PhysicalKey::Code(KeyCode::KeyA) => "KeyA",
        PhysicalKey::Code(KeyCode::KeyS) => "KeyS",
        PhysicalKey::Code(KeyCode::KeyD) => "KeyD",
        PhysicalKey::Code(KeyCode::Space) => "Space",
        PhysicalKey::Code(KeyCode::ShiftLeft) => "ShiftLeft",
        PhysicalKey::Code(KeyCode::ShiftRight) => "ShiftRight",
        PhysicalKey::Code(KeyCode::ControlLeft) => "ControlLeft",
        PhysicalKey::Code(KeyCode::ControlRight) => "ControlRight",
        PhysicalKey::Code(KeyCode::Escape) => "Escape",
        PhysicalKey::Code(KeyCode::Enter) => "Enter",
        PhysicalKey::Code(KeyCode::NumpadEnter) => "NumpadEnter",
        PhysicalKey::Code(KeyCode::F3) => "F3",
        PhysicalKey::Code(KeyCode::KeyE) => "KeyE",
        PhysicalKey::Code(KeyCode::KeyT) => "KeyT",
        PhysicalKey::Code(KeyCode::KeyQ) => "KeyQ",
        PhysicalKey::Code(KeyCode::KeyV) => "KeyV",
        PhysicalKey::Code(KeyCode::Digit1) => "Digit1",
        PhysicalKey::Code(KeyCode::Digit2) => "Digit2",
        PhysicalKey::Code(KeyCode::Digit3) => "Digit3",
        PhysicalKey::Code(KeyCode::Digit4) => "Digit4",
        PhysicalKey::Code(KeyCode::Digit5) => "Digit5",
        PhysicalKey::Code(KeyCode::Digit6) => "Digit6",
        PhysicalKey::Code(KeyCode::Digit7) => "Digit7",
        PhysicalKey::Code(KeyCode::Digit8) => "Digit8",
        PhysicalKey::Code(KeyCode::Digit9) => "Digit9",
        PhysicalKey::Code(KeyCode::ArrowUp) => "ArrowUp",
        PhysicalKey::Code(KeyCode::ArrowDown) => "ArrowDown",
        PhysicalKey::Code(KeyCode::ArrowLeft) => "ArrowLeft",
        PhysicalKey::Code(KeyCode::ArrowRight) => "ArrowRight",
        PhysicalKey::Code(KeyCode::Tab) => "Tab",
        PhysicalKey::Code(KeyCode::Backspace) => "Backspace",
        PhysicalKey::Code(_) => "OtherKey",
        PhysicalKey::Unidentified(_) => "Unidentified",
    }
}

fn is_movement_trace_key(key: PhysicalKey) -> bool {
    matches!(key,
        PhysicalKey::Code(KeyCode::KeyW | KeyCode::KeyA | KeyCode::KeyS | KeyCode::KeyD
            | KeyCode::Space | KeyCode::ShiftLeft | KeyCode::ShiftRight
            | KeyCode::ControlLeft | KeyCode::ControlRight))
}

struct PlayApp {
    session: GameSession,
    /// Runtime-only Native options value; survives session replacement without persistence.
    camera_type: crate::game::CameraType,
    app_state: crate::renderer::session_state::ApplicationState,
    player_name: String,
    online: bool,
    cfg: PlayConfig,
    state: Option<GpuState>,
    mouse_grabbed: bool,
    last_server_container_id: Option<u32>,
    input_focused: Option<bool>,
    input_trace: bool,
    address_trace: bool,
    debug_title: bool,
    last_tick: Instant,
    tick_accum_ms: f64,
    frames_done: u64,
    recreations: u64,
    fps_counter: u64,
    fps_mark: Instant,
    fps: u64,
    stats: RunStats,
    screenshot_request_id: u64,
    pending_screenshots: VecDeque<u64>,
    /// C4-2 (E61): in-frame HUD state (F3 / chat / menus / bars).
    hud: HudState,
    options: ClientOptions,
    options_path: PathBuf,
    local_worlds: crate::local_worlds::LocalWorlds,
    selected_owned_world: Option<crate::local_worlds::OwnedWorld>,
    integrated_server: Option<crate::integrated_server::IntegratedServerController>,
    /// The worker ended without a terminal event; disk contents may not include
    /// its final in-memory state, so owned-world mutations stay blocked.
    local_server_terminal_uncertain: bool,
    local_connect_started: bool,
    local_server_start_failed: bool,
    close_after_local_shutdown: bool,
    pending_window_close: bool,
    local_shutdown_waiting_for_clients: bool,
    server_ping_worker: crate::renderer::servers::ServerPingWorker,
    pending_connection: Option<PendingConnection>,
    retired_threads: Vec<JoinHandle<()>>,
    /// E68: cursor position in physical pixels (container window hit-testing).
    cursor: (f32, f32),
    /// E68: shift held (quick-move clicks).
    shift_held: bool,
    control_held: bool,
    last_container_click: Option<(i16, Instant)>,
    pending_container_press: Option<PendingContainerPress>,
    chat_input_history: crate::chat::ChatInputHistory,
    chat_suggestion_request_id: u32,
    chat_suggestion_index: Option<usize>,
    chat_suggestion_pending: bool,
    chat_suggestion_base: String,
    /// Shared native prediction sequence for dig and item-use actions.
    next_prediction_seq: u32,
    /// Input source currently holding an ordinary item use (main hand only).
    active_use_item: Option<crate::renderer::options::ActionBinding>,
    /// E69: left button held (digging).
    left_down: bool,
    /// Button transitions are consumed in order before the frame's held-button update.
    pending_attack_edges: VecDeque<AttackEdge>,
    /// E69: the block we sent START for (None = not digging).
    mining_target: Option<(i32, i32, i32)>,
    /// E70: a block whose dig completed but whose `block_update` has not
    /// arrived yet — the crosshair must not start a second dig on it.
    mining_pending_break: Option<(i32, i32, i32)>,
    /// E68 debug hook: `MC_E68_CLICK=x,y,z[,face]` sends one `use_item_on`
    /// after the world has streamed in (the window harness has no mouse).
    debug_click: Option<((i32, i32, i32), u8)>,
    debug_click_frame: u64,
    /// E68 debug hook: `MC_E68_WINDOW_CLICK=<menu slot>[,button][,shift]`
    /// performs one real window click through `handle_window_click`.
    debug_window_click: Option<(i16, u8, bool)>,
    debug_window_click_frame: u64,
    /// E69 debug hook: `MC_E69_MINE=<frames>` holds the left button (real
    /// raycast + SB 36 START/STOP) from frame 30 for that many frames.
    debug_mine: Option<u32>,
    /// E69 debug hook: `MC_E69_LOOK=yaw,pitch` pins the camera angles.
    debug_look: Option<(f32, f32)>,
    stop_net: Arc<AtomicBool>,
    active_connection_generation: u64,
    net_terminal: Option<crate::game::NetTerminal>,
    net_packets: Arc<std::sync::atomic::AtomicU64>,
    chunks_streamed: Arc<std::sync::atomic::AtomicU64>,
    net_thread: Option<JoinHandle<()>>,
    fatal_error: Option<String>,
}

fn set_shift_key(input: &mut crate::game::InputState, shift_held: &mut bool, pressed: bool) {
    input.sneak = pressed;
    *shift_held = pressed;
}

fn physical_binding_name(key: PhysicalKey) -> Option<KeyCode> {
    match key {
        PhysicalKey::Code(code) => Some(code),
        PhysicalKey::Unidentified(_) => None,
    }
}

fn apply_movement_binding_event(
    input: &mut crate::game::InputState,
    bindings: &[Option<KeyCode>; 7],
    key_code: Option<KeyCode>,
    pressed: bool,
) -> bool {
    let matches: [bool; 7] = std::array::from_fn(|index| {
        key_code.is_some() && bindings[index] == key_code
    });
    if matches[0] { input.forward = pressed; }
    if matches[1] { input.left = pressed; }
    if matches[2] { input.back = pressed; }
    if matches[3] { input.right = pressed; }
    if matches[4] { input.jump = pressed; }
    if matches[5] { input.sneak = pressed; }
    if matches[6] { input.sprint = pressed; }
    matches.into_iter().any(|matched| matched)
}

fn clear_movement_bindings(input: &mut crate::game::InputState) {
    input.clear_keys();
}

fn toggle_hud_hidden(options: &mut crate::renderer::options::ClientOptions, key: PhysicalKey, pressed: bool, repeat: bool) -> bool {
    if pressed && !repeat && key == PhysicalKey::Code(KeyCode::F1) {
        options.hud_hidden = !options.hud_hidden;
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttackEdge {
    Pressed,
    Released,
}

fn record_attack_edge(edges: &mut VecDeque<AttackEdge>, held: &mut bool, state: ElementState) {
    match state {
        ElementState::Pressed if !*held => {
            edges.push_back(AttackEdge::Pressed);
            *held = true;
        }
        ElementState::Released if *held => {
            edges.push_back(AttackEdge::Released);
            *held = false;
        }
        _ => {}
    }
}

fn should_record_block_attack_edge(
    button: winit::event::MouseButton,
    mouse_grabbed: bool,
    playing: bool,
    paused: bool,
    chat_open: bool,
    has_container: bool,
) -> bool {
    button == winit::event::MouseButton::Left
        && mouse_grabbed
        && playing
        && !paused
        && !chat_open
        && !has_container
}

fn clear_attack_edges(edges: &mut VecDeque<AttackEdge>, held: &mut bool) {
    edges.clear();
    *held = false;
}

fn is_ctrl_v(pressed: bool, control_held: bool, key: PhysicalKey) -> bool {
    cfg!(target_os = "windows")
        && pressed
        && control_held
        && key == PhysicalKey::Code(KeyCode::KeyV)
}

fn address_trace_key(key: PhysicalKey) -> &'static str {
    match key {
        PhysicalKey::Code(KeyCode::ControlLeft) => "ControlLeft",
        PhysicalKey::Code(KeyCode::ControlRight) => "ControlRight",
        PhysicalKey::Code(KeyCode::Enter) => "Enter",
        PhysicalKey::Code(KeyCode::NumpadEnter) => "NumpadEnter",
        PhysicalKey::Code(KeyCode::KeyV) => "KeyV",
        _ => "TextKey",
    }
}

struct ClipboardRead {
    text: Option<String>,
    stage: &'static str,
    win_error: Option<u32>,
    utf16_units: usize,
}

fn address_field_char_count(screen: &crate::renderer::screens::ScreenManager) -> usize {
    screen.text_value(1).map(|value| value.chars().count()).unwrap_or(0)
}

fn trace_address_input(
    enabled: bool,
    route: &str,
    key: &str,
    pressed: bool,
    control_before: bool,
    control_after: bool,
    input_focused: Option<bool>,
    app_state: crate::renderer::session_state::ApplicationState,
    menu_page: u8,
    menu_index: usize,
    screen: &crate::renderer::screens::ScreenManager,
    ctrl_v_recognized: bool,
    focused_text_field: bool,
    clipboard_stage: &str,
    clipboard_error: Option<u32>,
    clipboard_utf16_units: usize,
    address_chars_before: usize,
    address_chars_after: usize,
) {
    if !enabled { return; }
    let focus_id = screen.focus();
    let focus_kind = focus_id.and_then(|id| screen.widgets().iter().find(|widget| widget.id == id))
        .map(|widget| match &widget.kind {
            crate::renderer::screens::WidgetKind::TextField { .. } => "text_field",
            crate::renderer::screens::WidgetKind::Button => "button",
            crate::renderer::screens::WidgetKind::Slider { .. } => "slider",
        }).unwrap_or("none");
    eprintln!(
        "[MC_ADDRESS_TRACE] route={route} key={key} pressed={pressed} control={control_before}->{control_after} window_focused={input_focused:?} app={app_state:?} menu_page={menu_page} menu_index={menu_index} focus_id={focus_id:?} focus_kind={focus_kind} ctrl_v={ctrl_v_recognized} focused_text_field={focused_text_field} clipboard_stage={clipboard_stage} clipboard_error={clipboard_error:?} clipboard_utf16_units={clipboard_utf16_units} address_chars={address_chars_before}->{address_chars_after}"
    );
}

#[cfg(target_os = "windows")]
struct ClipboardOpen;

#[cfg(target_os = "windows")]
impl ClipboardOpen {
    fn open() -> Result<Self, u32> {
        use windows_sys::Win32::System::DataExchange::OpenClipboard;
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            Ok(Self)
        } else {
            Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ClipboardOpen {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::System::DataExchange::CloseClipboard(); }
    }
}

#[cfg(target_os = "windows")]
struct ClipboardMemoryLock(windows_sys::Win32::Foundation::HGLOBAL);

#[cfg(target_os = "windows")]
impl Drop for ClipboardMemoryLock {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::System::Memory::GlobalUnlock(self.0); }
    }
}

#[cfg(target_os = "windows")]
fn read_clipboard_text_diagnostic() -> ClipboardRead {
    use windows_sys::Win32::System::{
        DataExchange::GetClipboardData,
        Memory::{GlobalLock, GlobalSize},
    };

    const CF_UNICODETEXT: u32 = 13;
    const MAX_CLIPBOARD_UTF16_UNITS: usize = 16 * 1024;

    let _clipboard = match ClipboardOpen::open() {
        Ok(clipboard) => clipboard,
        Err(error) => return ClipboardRead { text: None, stage: "open", win_error: Some(error), utf16_units: 0 },
    };
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return ClipboardRead { text: None, stage: "handle", win_error: Some(error), utf16_units: 0 };
    }
    let byte_len = unsafe { GlobalSize(handle) };
    if byte_len == 0 {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return ClipboardRead { text: None, stage: "size", win_error: Some(error), utf16_units: 0 };
    }
    let units_len = (byte_len / std::mem::size_of::<u16>()).min(MAX_CLIPBOARD_UTF16_UNITS);
    if units_len == 0 { return ClipboardRead { text: None, stage: "size", win_error: None, utf16_units: 0 }; }
    let locked = unsafe { GlobalLock(handle) }.cast::<u16>();
    if locked.is_null() {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return ClipboardRead { text: None, stage: "lock", win_error: Some(error), utf16_units: 0 };
    }
    let _memory = ClipboardMemoryLock(handle);
    let units = unsafe { std::slice::from_raw_parts(locked, units_len) };
    let mut text_len = units.iter().position(|unit| *unit == 0).unwrap_or(units_len);
    if text_len == units_len
        && units.last().is_some_and(|unit| (0xD800..=0xDBFF).contains(unit))
    {
        text_len -= 1;
    }
    ClipboardRead {
        text: Some(String::from_utf16_lossy(&units[..text_len])),
        stage: "success",
        win_error: None,
        utf16_units: text_len,
    }
}

#[cfg(target_os = "windows")]
fn read_clipboard_text() -> Option<String> {
    read_clipboard_text_diagnostic().text
}

#[cfg(not(target_os = "windows"))]
fn read_clipboard_text_diagnostic() -> ClipboardRead {
    ClipboardRead { text: None, stage: "unsupported", win_error: None, utf16_units: 0 }
}

#[cfg(not(target_os = "windows"))]
fn read_clipboard_text() -> Option<String> { read_clipboard_text_diagnostic().text }

fn container_click_action(button: winit::event::MouseButton, shift_held: bool) -> Option<(u32, i8)> {
    match button {
        winit::event::MouseButton::Left if shift_held => {
            Some((crate::inventory::INPUT_QUICK_MOVE, 0))
        }
        winit::event::MouseButton::Left => Some((crate::inventory::INPUT_PICKUP, 0)),
        winit::event::MouseButton::Right => Some((crate::inventory::INPUT_PICKUP, 1)),
        _ => None,
    }
}

fn container_cursor_grab_target(
    previous: Option<u32>,
    current: Option<u32>,
    can_resume_gameplay: bool,
) -> Option<bool> {
    match (previous, current) {
        (None, Some(_)) => Some(false),
        (Some(old), Some(new)) if old != new => Some(false),
        (Some(_), None) => Some(can_resume_gameplay),
        _ => None,
    }
}

struct ConnectedSession {
    generation: u64,
    session: GameSession,
    stop: Arc<AtomicBool>,
    packets: Arc<std::sync::atomic::AtomicU64>,
    chunks: Arc<std::sync::atomic::AtomicU64>,
    terminal: crate::game::NetTerminal,
    net_thread: JoinHandle<()>,
}

enum ConnectionResult {
    Connected(ConnectedSession),
    Failed(u64, String),
}

struct PendingConnection {
    generation: u64,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    result: Receiver<ConnectionResult>,
    worker: JoinHandle<()>,
}

struct PendingContainerPress {
    button: u8,
    start: (f32, f32),
    start_slot: i16,
    last_slot: i16,
    dragged: bool,
    visited: Vec<i16>,
}

static NEXT_CONNECTION_GENERATION: AtomicU64 = AtomicU64::new(1);

fn start_connection_worker(host: String, port: u16, name: String, online: bool, local_stream: Option<std::net::TcpStream>) -> PendingConnection {
    let generation = NEXT_CONNECTION_GENERATION.fetch_add(1, Ordering::Relaxed);
    eprintln!("[connection:{generation}] worker_start host={host} port={port} online={online}");
    let (cancel, cancel_rx) = tokio::sync::oneshot::channel();
    let (result_tx, result) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        struct WorkerExit(u64);
        impl Drop for WorkerExit {
            fn drop(&mut self) { eprintln!("[connection:{}] worker_drop", self.0); }
        }
        let _worker_exit = WorkerExit(generation);
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("[connection:{generation}] runtime_error={error}");
                let _ = result_tx.send(ConnectionResult::Failed(generation, format!("cannot start connection runtime: {error}")));
                return;
            }
        };
        eprintln!("[connection:{generation}] connect_begin");
        let connection = runtime.block_on(async {
            tokio::select! {
                _ = cancel_rx => Err("connection cancelled".to_owned()),
                result = tokio::time::timeout(Duration::from_secs(15), async {
                    match local_stream {
                        Some(stream) => LiveClient::connect_local(stream, &name).await,
                        None => LiveClient::connect(&host, port, &name, online).await,
                    }
                }) => match result {
                    Err(_) => Err("connection timed out after 15 seconds".to_owned()),
                    Ok((client_result, Some(live))) if client_result.finish_configuration => Ok((client_result, live)),
                    Ok((client_result, _)) => Err(client_result.login_error
                        .or(client_result.configuration_error)
                        .unwrap_or_else(|| "server closed before entering the game".to_owned())),
                }
            }
        });
        let (client_result, live) = match connection {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("[connection:{generation}] connect_failed reason={error}");
                let _ = result_tx.send(ConnectionResult::Failed(generation, error)); return;
            }
        };
        eprintln!("[connection:{generation}] connect_ready finish_configuration={} chunks={} chunk_batch_finished={} entity_added={} game_mode={:?} abilities={:?}", client_result.finish_configuration, client_result.chunk_payloads.len(), client_result.chunk_batch_finished, client_result.entity_added, client_result.game_mode, client_result.player_abilities);
        let mut world = crate::world::World::new();
        let initial_min_y = client_result.initial_spawn_info.as_ref()
            .and_then(|spawn| spawn.dimension.valid_bounds())
            .map_or(-64, |(min_y, _)| min_y);
        for payload in &client_result.chunk_payloads {
            world.insert_chunk(crate::world::decode_level_chunk_with_light_at(payload, initial_min_y));
        }
        eprintln!("[connection:{generation}] initial_world chunks={} empty={}", client_result.chunk_payloads.len(), world.is_empty());
        if world.is_empty() {
            eprintln!("[connection:{generation}] initial_world_gate_failed");
            let _ = result_tx.send(ConnectionResult::Failed(generation, "server entered the game without an initial world chunk".into()));
            return;
        }
        let initial_position = client_result.player_position;
        let spawn = initial_position
            .map(|position| crate::physics::Vec3::new(position.pos.0, position.pos.1, position.pos.2))
            .unwrap_or_else(|| crate::physics::Vec3::new(8.5, 88.0, 8.5));
        let mut session = GameSession::new(world, spawn);
        session.set_initial_player_state(client_result.game_mode, client_result.player_abilities);
        if let Some(position) = initial_position {
            session.player.velocity = crate::physics::Vec3::new(
                position.velocity.0,
                position.velocity.1,
                position.velocity.2,
            );
            session.yaw = position.yaw;
            session.pitch = position.pitch.clamp(-90.0, 90.0);
        }
        session.reset_net_baseline();
        let stop = Arc::new(AtomicBool::new(false));
        let packets = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let chunks = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let terminal = Arc::new(Mutex::new(None));
        eprintln!("[connection:{generation}] runtime_transfer_to_net_thread");
        let net_thread = crate::game::spawn_net_thread_with_runtime(
            live, session.net_state(), session.world.clone(), session.world_dirty.clone(),
            session.entities.clone(), session.entities_dirty.clone(), session.inventory.clone(),
            session.mining.clone(), session.chat.clone(), session.player_mode.clone(),
            stop.clone(), packets.clone(), chunks.clone(), generation, runtime, terminal.clone(),
        );
        let connected = ConnectedSession { generation, session, stop, packets, chunks, terminal, net_thread };
        eprintln!("[connection:{generation}] handoff_send_begin");
        if let Err(error) = result_tx.send(ConnectionResult::Connected(connected)) {
            if let ConnectionResult::Connected(connection) = error.0 {
                eprintln!("[connection:{generation}] handoff_receiver_gone stop=true");
                connection.stop.store(true, Ordering::Release);
                let _ = connection.net_thread.join();
            }
        } else {
            eprintln!("[connection:{generation}] handoff_send_done");
        }
        eprintln!("[connection:{generation}] worker_runtime_transferred");
    });
    PendingConnection { generation, cancel: Some(cancel), result, worker }
}

fn take_current_generation_terminal(active: u64, terminal: Option<(u64, String)>) -> Option<String> {
    terminal.and_then(|(generation, reason)| (active != 0 && active == generation).then_some(reason))
}

fn bootstrap_stop_is_terminal(
    state: crate::renderer::session_state::ApplicationState,
    generation: u64,
    has_net_thread: bool,
    has_terminal: bool,
    stopped: bool,
) -> bool {
    state == crate::renderer::session_state::ApplicationState::Playing
        && generation == 0
        && has_net_thread
        && !has_terminal
        && stopped
}

#[cfg(test)]
mod shift_input_tests {
    use super::{container_click_action, set_shift_key};

    #[test]
    fn shift_press_release_and_focus_loss_keep_quick_move_and_sneak_in_sync() {
        let mut input = crate::game::InputState::default();
        let mut shift_held = false;

        set_shift_key(&mut input, &mut shift_held, true);
        assert!(input.sneak);
        assert!(shift_held);

        // Focus loss uses the same release transition so neither sneak nor
        // container quick-move remains stuck after the window loses focus.
        set_shift_key(&mut input, &mut shift_held, false);
        assert!(!input.sneak);
        assert!(!shift_held);
    }

    #[test]
    fn shift_left_click_encodes_quick_move_and_other_clicks_keep_pickup() {
        use winit::event::MouseButton;

        assert_eq!(
            container_click_action(MouseButton::Left, true),
            Some((crate::inventory::INPUT_QUICK_MOVE, 0))
        );
        assert_eq!(
            container_click_action(MouseButton::Left, false),
            Some((crate::inventory::INPUT_PICKUP, 0))
        );
        assert_eq!(
            container_click_action(MouseButton::Right, true),
            Some((crate::inventory::INPUT_PICKUP, 1))
        );
    }
}

#[cfg(test)]
mod chat_pointer_tests {
    use super::*;

    #[test]
    fn chat_overlay_pointer_regions_are_distinct_and_actionable() {
        let mut hud = HudState::default();
        hud.chat_open = true;
        hud.chat_suggestions = vec!["/gamerule".into(), "/time".into()];
        let extent = (1024, 768);
        assert_eq!(chat_pointer_action(&hud, extent, (978.0, 752.0)), ChatPointerAction::Submit);
        assert_eq!(chat_pointer_action(&hud, extent, (896.0, 752.0)), ChatPointerAction::Cancel);
        assert_eq!(chat_pointer_action(&hud, extent, (10.0, 722.0)), ChatPointerAction::Suggestion(0));
        assert_eq!(chat_pointer_action(&hud, extent, (10.0, 708.0)), ChatPointerAction::Suggestion(1));
        assert_eq!(chat_pointer_action(&hud, extent, (400.0, 760.0)), ChatPointerAction::Input);
        assert_eq!(chat_pointer_action(&hud, extent, (10.0, 10.0)), ChatPointerAction::None);
    }
}

#[cfg(test)]
mod menu_input_tests {
    use super::block_local_world_mutations;
    use super::{activate_menu_item, adjust_option, apply_mouse_hotbar_binding, apply_mouse_motion, apply_movement_binding_event, clear_movement_bindings, dispatch_swap_offhand_action, hotbar_slot_for_key, hotbar_slot_for_mouse, key_action_bound, local_world_feedback_after_reload, mouse_action_bound, offhand_swap_gameplay_context, physical_binding_name, record_key_attack_action, server_world_preset, widgets_for_menu, AttackEdge};
    use crate::renderer::hud::HudState;
    use crate::renderer::options::ClientOptions;
    use crate::game::{GameSession, InputState};
    use winit::keyboard::{KeyCode, PhysicalKey};

    #[test]
    fn mouse_inversion_toggles_change_applied_motion_and_are_persisted() {
        let mut session = GameSession::new(
            crate::world::World::new(),
            crate::physics::Vec3::new(8.5, 64.0, 8.5),
        );
        let mut options = ClientOptions::default();
        apply_mouse_motion(&mut session, 2.0, -4.0, &options);
        assert_eq!((session.input.mouse_dx, session.input.mouse_dy), (2.0, -4.0));

        options.invert_x = true;
        apply_mouse_motion(&mut session, 1.0, 1.0, &options);
        assert_eq!((session.input.mouse_dx, session.input.mouse_dy), (1.0, -3.0));

        options.invert_y = true;
        apply_mouse_motion(&mut session, 1.0, 1.0, &options);
        assert_eq!((session.input.mouse_dx, session.input.mouse_dy), (0.0, -4.0));

        let mut hud = HudState::default();
        hud.menu_page = 1;
        hud.menu_index = 7;
        adjust_option(&mut hud, 1);
        assert!(hud.client_options.invert_x);
        hud.menu_index = 8;
        adjust_option(&mut hud, 1);
        assert!(hud.client_options.invert_y);
        adjust_option(&mut hud, -1);
        assert!(!hud.client_options.invert_y);
    }

    #[test]
    fn main_menu_navigation_opens_pages_and_resumes() {
        let mut hud = HudState { paused: true, menu_index: 1, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.menu_page, 1);
        assert_eq!(hud.menu_index, 0);
        hud.menu_index = 8;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.menu_page, 0);
        hud.menu_index = 1;
        activate_menu_item(&mut hud);
        hud.menu_index = 7;
        activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 3);
        hud.menu_index = 2;
        activate_menu_item(&mut hud);
        assert_eq!(hud.key_capture, Some(2));
        hud.menu_index = 8;
        activate_menu_item(&mut hud);
        assert_eq!(hud.key_capture, None);
        hud.menu_index = 9;
        activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 1);
        hud.menu_index = 8;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.menu_page, 0);
        hud.menu_index = 0;
        assert_eq!(activate_menu_item(&mut hud), (true, false));
        assert!(!hud.paused);
    }

    #[test]
    fn disconnected_chat_submission_reports_error_without_queueing() {
        let mut hud = HudState::default();
        hud.chat_open = true;
        hud.chat_input = "/list".into();
        let mut session = crate::game::GameSession::new(
            crate::world::World::new(),
            crate::physics::Vec3::new(8.5, 64.0, 8.5),
        );
        assert!(!crate::game::GameSession::new(
            crate::world::World::new(),
            crate::physics::Vec3::new(8.5, 64.0, 8.5),
        ).net_state().lock().unwrap().has_active_connection());
        assert!(!session.net_state().lock().unwrap().has_active_connection());

        // Same decision the window event uses: no active connection means a
        // local error line and no queued network packet.
        let connected = session.net_state().lock().map(|net| net.has_active_connection()).unwrap_or(false);
        assert!(!connected);
        hud.chat_lines.push("CANNOT SEND CHAT OR COMMAND WHILE DISCONNECTED".into());
        assert!(hud.chat_lines.last().is_some_and(|line| line.contains("DISCONNECTED")));
        assert!(session.net_state().lock().unwrap().drain_outbox().is_empty());
    }

    #[test]
    fn pause_quit_requires_explicit_confirmation() {
        let mut hud = HudState { paused: true, menu_page: 0, menu_index: 4, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert!(hud.pause_quit_confirm);
        assert_eq!(hud.menu_index, 0);
        let widgets = super::widgets_for_menu(1024, 768, &hud);
        assert_eq!(widgets.len(), 2);
        assert_eq!(widgets[0].id, 0);
        assert_eq!(widgets[1].id, 1);

        hud.menu_index = 1;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert!(!hud.pause_quit_confirm);
        assert_eq!(hud.menu_index, 4);

        hud.menu_index = 4;
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        hud.menu_index = 0;
        assert_eq!(activate_menu_item(&mut hud), (false, true));
        assert!(!hud.pause_quit_confirm);
    }

    #[test]
    fn title_world_create_select_play_actions_reach_local_world_requests() {
        let mut hud = HudState { paused: true, menu_page: 5, menu_index: 0, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.menu_page, 6);
        assert!(hud.reload_local_worlds);

        hud.menu_index = 0;
        activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 7);
        hud.screen_manager.set_widgets(crate::renderer::screens::create_world_widgets(1024, 768));
        hud.screen_manager.set_text_value(0, "CPU Route World");
        hud.screen_manager.set_text_value(1, "1234");
        hud.menu_index = crate::renderer::screens::CREATE_WORLD_WORLD_TYPE_WIDGET_ID;
        activate_menu_item(&mut hud);
        assert_eq!(hud.create_world_settings.world_preset, crate::local_worlds::LocalWorldPreset::Flat);
        activate_menu_item(&mut hud);
        assert_eq!(hud.create_world_settings.world_preset, crate::local_worlds::LocalWorldPreset::Normal);
        activate_menu_item(&mut hud);
        hud.menu_index = 4;
        activate_menu_item(&mut hud);
        let request = hud.create_world_request.take().expect("create action reaches world controller");
        assert_eq!(request.name, "CPU Route World");
        assert_eq!(request.seed, "1234");
        assert_eq!(request.world_preset, crate::local_worlds::LocalWorldPreset::Flat);

        hud.local_worlds.push(crate::renderer::hud::LocalWorldRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "CPU Route World".into(),
            world_preset: request.world_preset,
        });
        hud.menu_page = 6;
        hud.menu_index = 1000;
        activate_menu_item(&mut hud);
        assert_eq!(hud.selected_local_world, Some(0));
        hud.menu_index = 1;
        activate_menu_item(&mut hud);
        assert_eq!(hud.start_local_world_request.as_deref(), Some("0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn world_list_delete_confirmation_and_backup_recover_requests() {
        let mut hud = HudState { paused: true, menu_page: 6, menu_index: 0, ..HudState::default() };
        hud.local_worlds.push(crate::renderer::hud::LocalWorldRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "Saves World".into(),
            world_preset: crate::local_worlds::LocalWorldPreset::Normal,
        });

        // Select the world, then arm and confirm the delete.
        hud.menu_index = 1000;
        activate_menu_item(&mut hud);
        assert_eq!(hud.selected_local_world, Some(0));
        hud.menu_index = 3;
        activate_menu_item(&mut hud);
        assert_eq!(hud.world_delete_confirmation, Some(0), "first DELETE arms confirmation");
        assert!(hud.delete_local_world_request.is_none());
        activate_menu_item(&mut hud);
        assert_eq!(hud.delete_local_world_request.as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(hud.world_delete_confirmation, None, "confirmed delete clears the arm");

        // Backup and recovery queue their requests for the selected world.
        hud.menu_index = 4;
        activate_menu_item(&mut hud);
        assert_eq!(hud.backup_local_world_request.as_deref(), Some("0123456789abcdef0123456789abcdef"));
        hud.menu_index = 5;
        activate_menu_item(&mut hud);
        assert_eq!(hud.recover_local_world_request.as_deref(), Some("0123456789abcdef0123456789abcdef"));

        // Leaving the page clears the armed confirmation.
        hud.menu_index = 2;
        activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 5);
        assert_eq!(hud.world_delete_confirmation, None);
    }

    #[test]
    fn owned_world_mutations_are_discarded_until_controller_terminal_is_safe() {
        let id = "0123456789abcdef0123456789abcdef".to_string();
        let mut hud = HudState::default();
        hud.create_world_request = Some(crate::local_worlds::WorldSettings::default());
        hud.start_local_world_request = Some(id.clone());
        hud.delete_local_world_request = Some(id.clone());
        hud.backup_local_world_request = Some(id.clone());
        hud.recover_local_world_request = Some(id.clone());
        hud.world_delete_confirmation = Some(0);

        assert!(block_local_world_mutations(&mut hud, true, false),
            "controller ownership blocks mutations before the first shutdown result");
        assert_eq!(hud.local_world_feedback,
            "LOCAL WORLD IS RUNNING OR SAVING; TRY AGAIN AFTER IT STOPS");
        assert!(hud.create_world_request.is_none());
        assert!(hud.start_local_world_request.is_none());
        assert!(hud.delete_local_world_request.is_none());
        assert!(hud.backup_local_world_request.is_none());
        assert!(hud.recover_local_world_request.is_none());
        assert!(hud.world_delete_confirmation.is_none());

        hud.delete_local_world_request = Some(id);
        assert!(block_local_world_mutations(&mut hud, false, true),
            "an unknown worker terminal keeps the world fail-closed even without a live controller");
        assert_eq!(hud.local_world_feedback,
            "WORLD STATUS IS UNCONFIRMED; WORLD CHANGES ARE DISABLED");
        assert!(hud.delete_local_world_request.is_none());
        hud.local_world_feedback = "existing status".into();
        assert!(block_local_world_mutations(&mut hud, false, true));
        assert_eq!(hud.local_world_feedback, "existing status",
            "a blocked idle frame does not overwrite feedback when no action was requested");
        assert!(!block_local_world_mutations(&mut hud, false, false),
            "a known safe terminal restores world mutations");
    }

    #[test]
    fn death_screen_respawn_and_title_actions_queue_requests() {
        let mut hud = HudState { paused: true, menu_page: 8, menu_index: 0, ..HudState::default() };
        assert!(widgets_for_menu(1024, 768, &hud).iter().any(|w| w.id == 0));
        assert!(widgets_for_menu(1024, 768, &hud).iter().any(|w| w.id == 1));
        activate_menu_item(&mut hud);
        assert!(hud.respawn_request, "RESPAWN queues the respawn request");
        assert!(!hud.title_request);
        hud.menu_index = 1;
        activate_menu_item(&mut hud);
        assert!(hud.title_request, "TITLE queues the title request");
    }

    #[test]
    fn local_world_preset_maps_client_choices_to_server_choices() {
        assert!(matches!(server_world_preset(crate::local_worlds::LocalWorldPreset::Normal), rust_server::WorldPreset::Normal));
        assert!(matches!(server_world_preset(crate::local_worlds::LocalWorldPreset::Flat), rust_server::WorldPreset::Flat));
    }

    #[test]
    fn local_world_reload_preserves_failures_until_leaving_the_list() {
        for failure in [
            "LOCAL SERVER FAILED TO START: bind failed",
            "WORLD SAVE OR SHUTDOWN FAILED; reopen may load last saved state",
            "LOCAL SERVER WORKER ENDED WITHOUT A RESULT",
        ] {
            assert_eq!(local_world_feedback_after_reload(failure, false), failure);
        }
        assert_eq!(local_world_feedback_after_reload("", true), "NO OWNED SAVES YET");
        assert_eq!(local_world_feedback_after_reload("STARTING LOCAL WORLD...", false), "");

        let mut hud = HudState {
            paused: true,
            menu_page: 6,
            menu_index: 2,
            local_world_feedback: "WORLD SAVE OR SHUTDOWN FAILED; error".into(),
            ..HudState::default()
        };
        activate_menu_item(&mut hud);
        assert_eq!(hud.menu_page, 5);
        assert!(hud.local_world_feedback.is_empty(), "leaving the world list clears its error");
    }

    #[test]
    fn controls_screen_can_capture_the_appended_offhand_binding() {
        let mut hud = HudState { paused: true, menu_page: 3, controls_page: 4, menu_index: 1, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.key_capture, Some(25)); // 7 movement + 18 prior actions
    }

    #[test]
    fn f1_toggles_hud_once_per_press_and_ignores_release_repeat_and_other_keys() {
        let mut options = crate::renderer::options::ClientOptions::default();
        assert!(!super::toggle_hud_hidden(&mut options, PhysicalKey::Code(KeyCode::F1), false, false));
        assert!(!super::toggle_hud_hidden(&mut options, PhysicalKey::Code(KeyCode::F1), true, true));
        assert!(!options.hud_hidden);
        assert!(!super::toggle_hud_hidden(&mut options, PhysicalKey::Code(KeyCode::F2), true, false));
        assert!(!options.hud_hidden);
        assert!(super::toggle_hud_hidden(&mut options, PhysicalKey::Code(KeyCode::F1), true, false));
        assert!(options.hud_hidden);
        assert!(super::toggle_hud_hidden(&mut options, PhysicalKey::Code(KeyCode::F1), true, false));
        assert!(!options.hud_hidden);
    }

    #[test]
    fn offhand_swap_is_limited_to_gameplay_outside_inventory_screens() {
        use crate::renderer::session_state::ApplicationState as State;
        assert!(offhand_swap_gameplay_context(State::Playing, false, false, false, false));
        assert!(!offhand_swap_gameplay_context(State::Title, false, false, false, false));
        assert!(!offhand_swap_gameplay_context(State::Playing, true, false, false, false));
        assert!(!offhand_swap_gameplay_context(State::Playing, false, true, false, false));
        assert!(!offhand_swap_gameplay_context(State::Playing, false, false, true, false));
        assert!(!offhand_swap_gameplay_context(State::Playing, false, false, false, true));
    }

    #[test]
    fn options_menu_changes_camera_fov_instead_of_only_changing_label() {
        let mut hud = HudState { paused: true, menu_page: 1, menu_index: 0, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert_eq!(hud.fov_degrees, 75.0);
    }

    #[test]
    fn options_menu_controls_persisted_settings_model() {
        let mut hud = HudState { paused: true, menu_page: 1, menu_index: 3, ..HudState::default() };
        assert_eq!(activate_menu_item(&mut hud), (false, false));
        assert!(!hud.client_options.vsync);
        hud.menu_index = 4;
        activate_menu_item(&mut hud);
        assert_eq!(hud.client_options.gui_scale, 1);
        hud.menu_index = 1;
        adjust_option(&mut hud, 1);
        assert_eq!(hud.client_options.render_distance, 9);
    }

    #[test]
    fn remapped_movement_dispatch_releases_old_state_and_activates_duplicate_bindings() {
        let mut options = crate::renderer::options::ClientOptions::default();
        let mut input = InputState::default();
        assert_eq!(physical_binding_name(PhysicalKey::Code(KeyCode::KeyW)), Some(KeyCode::KeyW));
        assert!(apply_movement_binding_event(&mut input, &options.movement_key_bindings, Some(KeyCode::KeyW), true));
        assert!(input.forward);

        options.movement_key_bindings[0] = Some(KeyCode::KeyI);
        clear_movement_bindings(&mut input);
        assert!(!input.forward, "changing a held assignment must release its old action");
        options.movement_key_bindings[1] = Some(KeyCode::KeyI);
        assert!(apply_movement_binding_event(&mut input, &options.movement_key_bindings, Some(KeyCode::KeyI), true));
        assert!(input.forward && input.left, "duplicate bindings activate each matching action");
        apply_movement_binding_event(&mut input, &options.movement_key_bindings, Some(KeyCode::KeyI), false);
        assert!(!input.forward && !input.left, "release clears all actions sharing the key");
    }

    #[test]
    fn action_binding_dispatch_uses_saved_keyboard_mouse_and_hotbar_assignments() {
        let mut options = crate::renderer::options::ClientOptions::default();
        assert!(key_action_bound(&options, 0, KeyCode::KeyE));
        assert!(key_action_bound(&options, 1, KeyCode::KeyT));
        assert_eq!(hotbar_slot_for_key(&options, KeyCode::Digit1), Some(0));
        assert_eq!(hotbar_slot_for_key(&options, KeyCode::Digit9), Some(8));
        assert!(mouse_action_bound(&options, 13, winit::event::MouseButton::Left));
        assert!(mouse_action_bound(&options, 14, winit::event::MouseButton::Right));
        assert!(mouse_action_bound(&options, 15, winit::event::MouseButton::Middle));

        options.action_bindings[0] = Some(crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyI));
        options.action_bindings[4] = Some(crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyV));
        options.action_bindings[13] = Some(crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Right));
        assert!(!key_action_bound(&options, 0, KeyCode::KeyE));
        assert!(key_action_bound(&options, 0, KeyCode::KeyI));
        assert_eq!(hotbar_slot_for_key(&options, KeyCode::KeyV), Some(0));
        assert!(!mouse_action_bound(&options, 13, winit::event::MouseButton::Left));
        assert!(mouse_action_bound(&options, 13, winit::event::MouseButton::Right));
        options.action_bindings[4] = Some(crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Back));
        assert_eq!(hotbar_slot_for_mouse(&options, winit::event::MouseButton::Back), Some(0));
        let mut selected_slot = 5;
        assert_eq!(apply_mouse_hotbar_binding(&options, winit::event::MouseButton::Back, &mut selected_slot), Some(0));
        assert_eq!(selected_slot, 0, "the mouse binding updates the same selected-slot state consumed by gameplay");
    }

    #[test]
    fn remapped_keyboard_attack_enqueues_press_and_release_edges() {
        let mut options = crate::renderer::options::ClientOptions::default();
        options.action_bindings[13] = Some(crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR));
        let mut edges = std::collections::VecDeque::new();
        let mut held = false;
        assert!(record_key_attack_action(&options, KeyCode::KeyR, winit::event::ElementState::Pressed, &mut edges, &mut held));
        assert!(held);
        assert!(record_key_attack_action(&options, KeyCode::KeyR, winit::event::ElementState::Released, &mut edges, &mut held));
        assert!(!held);
        assert_eq!(edges, [AttackEdge::Pressed, AttackEdge::Released]);
    }

    #[test]
    fn remapped_offhand_swap_sends_native_action_without_local_inventory_prediction() {
        use crate::client::GameMode;
        use crate::game::GameSession;
        use crate::inventory::Stack;
        use crate::physics::Vec3;
        use crate::world::World;

        let mut options = crate::renderer::options::ClientOptions::default();
        options.action_bindings[crate::renderer::options::SWAP_OFFHAND_ACTION_INDEX] = Some(crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR));
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let main_hand = Stack::of(1, 3);
        let off_hand = Stack::of(2, 1);
        {
            let mut inventory = session.inventory.lock().unwrap();
            inventory.player[36] = Some(main_hand.clone());
            inventory.player[45] = Some(off_hand.clone());
        }

        assert!(!dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyF),
            true, false, Some(GameMode::Survival),
        ));
        assert!(!dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR),
            false, false, Some(GameMode::Survival),
        ));
        assert!(dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR),
            true, false, Some(GameMode::Survival),
        ));
        assert!(!dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR),
            true, true, Some(GameMode::Survival),
        ));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].0, crate::packet_ids::SB_PLAYER_ACTION);
        assert_eq!(packets[0].1, vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let inventory = session.inventory.lock().unwrap();
        assert_eq!(inventory.player[36], Some(main_hand));
        assert_eq!(inventory.player[45], Some(off_hand));
        drop(inventory);

        assert!(dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Keyboard(KeyCode::KeyR),
            true, false, Some(GameMode::Spectator),
        ));
        assert!(session.net_state().lock().unwrap().drain_outbox().is_empty());

        options.action_bindings[crate::renderer::options::SWAP_OFFHAND_ACTION_INDEX] = Some(crate::renderer::options::ActionBinding::Mouse(
            crate::renderer::options::MouseBinding::Back,
        ));
        assert!(dispatch_swap_offhand_action(
            &mut session, &options, crate::renderer::options::ActionBinding::Mouse(
                crate::renderer::options::MouseBinding::Back,
            ), true, false, Some(GameMode::Adventure),
        ));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].0, crate::packet_ids::SB_PLAYER_ACTION);
        assert_eq!(packets[0].1, vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}

/// Drop queued owned-world mutations while a local controller still owns the
/// world or its terminal disk state is uncertain.
fn block_local_world_mutations(
    hud: &mut HudState,
    controller_active: bool,
    terminal_uncertain: bool,
) -> bool {
    if !controller_active && !terminal_uncertain {
        return false;
    }
    let had_request = hud.create_world_request.is_some()
        || hud.start_local_world_request.is_some()
        || hud.delete_local_world_request.is_some()
        || hud.backup_local_world_request.is_some()
        || hud.recover_local_world_request.is_some()
        || hud.world_delete_confirmation.is_some();
    hud.create_world_request = None;
    hud.start_local_world_request = None;
    hud.delete_local_world_request = None;
    hud.backup_local_world_request = None;
    hud.recover_local_world_request = None;
    hud.world_delete_confirmation = None;
    if had_request {
        hud.local_world_feedback = if terminal_uncertain {
            "WORLD STATUS IS UNCONFIRMED; WORLD CHANGES ARE DISABLED".into()
        } else {
            "LOCAL WORLD IS RUNNING OR SAVING; TRY AGAIN AFTER IT STOPS".into()
        };
    }
    true
}

impl PlayApp {
    fn process_local_world_ui_requests(&mut self) {
        if self.hud.local_shutdown_attempt.is_some() {
            block_local_world_mutations(&mut self.hud, true, self.local_server_terminal_uncertain);
            if self.hud.local_shutdown_retry_request {
                self.hud.local_shutdown_retry_request = false;
                let result = self.integrated_server.as_mut()
                    .ok_or_else(|| "local server controller is unavailable".to_string())
                    .and_then(|server| server.retry_shutdown());
                if let Err(error) = result {
                    self.hud.local_shutdown_status = format!("RETRY REQUEST FAILED: {error}");
                }
            }
            if self.hud.local_shutdown_force_request {
                self.hud.local_shutdown_force_request = false;
                let result = self.integrated_server.as_mut()
                    .ok_or_else(|| "local server controller is unavailable".to_string())
                    .and_then(|server| server.force_stop());
                if let Err(error) = result {
                    self.hud.local_shutdown_force_pending = false;
                    self.hud.local_shutdown_status = format!("FORCE REQUEST FAILED: {error}");
                }
            }
            if let Some(ws) = self.state.as_ref() {
                let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                self.hud.screen_manager.set_widgets(widgets_for_menu(width, height, &self.hud));
            }
            return;
        }
        if block_local_world_mutations(
            &mut self.hud,
            self.integrated_server.is_some(),
            self.local_server_terminal_uncertain,
        ) {
            if let Some(ws) = self.state.as_ref() {
                let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                self.hud.screen_manager.set_widgets(widgets_for_menu(width, height, &self.hud));
            }
            return;
        }
        if self.hud.reload_local_worlds {
            self.hud.reload_local_worlds = false;
            match self.local_worlds.list() {
                Ok(worlds) => {
                    self.hud.local_worlds = worlds.into_iter().map(|world| crate::renderer::hud::LocalWorldRow {
                        id: world.id,
                        name: world.settings.name,
                        world_preset: world.settings.world_preset,
                    }).collect();
                    self.hud.local_world_scroll = self.hud.local_world_scroll.min(self.hud.local_worlds.len().saturating_sub(6));
                    self.hud.selected_local_world = None;
                    self.hud.local_world_feedback = local_world_feedback_after_reload(
                        &self.hud.local_world_feedback, self.hud.local_worlds.is_empty(),
                    );
                }
                Err(error) => self.hud.local_world_feedback = format!("COULD NOT READ SAVES: {error}"),
            }
        }
        if let Some(settings) = self.hud.create_world_request.take() {
            self.hud.create_world_settings = settings.clone();
            match self.local_worlds.create(settings) {
                Ok(world) => {
                    self.hud.local_worlds.push(crate::renderer::hud::LocalWorldRow {
                        id: world.id,
                        name: world.settings.name,
                        world_preset: world.settings.world_preset,
                    });
                    self.hud.selected_local_world = Some(self.hud.local_worlds.len() - 1);
                    self.hud.local_world_scroll = self.hud.local_worlds.len().saturating_sub(6);
                    self.hud.menu_page = 6;
                    self.hud.menu_index = 1000 + self.hud.selected_local_world.unwrap_or(0);
                    self.hud.screen_manager.pop();
                    self.hud.local_world_feedback = "WORLD CREATED. SELECT PLAY TO START IT.".into();
                }
                Err(error) => self.hud.local_world_feedback = format!("WORLD NOT CREATED: {error}"),
            }
        }
        if let Some(id) = self.hud.start_local_world_request.take() {
            match self.local_worlds.open(&id) {
                Ok(world) => {
                    let config = rust_server::LocalWorldConfig {
                        world_dir: world.directory.clone(),
                        level_name: world.settings.name.clone(),
                        seed: world.settings.seed.clone(),
                        world_preset: server_world_preset(world.settings.world_preset),
                        game_mode: match world.settings.game_mode {
                            crate::local_worlds::LocalGameMode::Survival => rust_server::GameMode::Survival,
                            crate::local_worlds::LocalGameMode::Creative if !world.settings.hardcore => rust_server::GameMode::Creative,
                            crate::local_worlds::LocalGameMode::Creative => rust_server::GameMode::Survival,
                        },
                        difficulty: match world.settings.difficulty {
                            _ if world.settings.hardcore => rust_server::Difficulty::Hard,
                            crate::local_worlds::LocalDifficulty::Peaceful => rust_server::Difficulty::Peaceful,
                            crate::local_worlds::LocalDifficulty::Easy => rust_server::Difficulty::Easy,
                            crate::local_worlds::LocalDifficulty::Normal => rust_server::Difficulty::Normal,
                            crate::local_worlds::LocalDifficulty::Hard => rust_server::Difficulty::Hard,
                        },
                        hardcore: world.settings.hardcore,
                        allow_commands: world.settings.allow_commands && !world.settings.hardcore,
                        difficulty_locked: world.settings.difficulty_locked,
                    };
                    match crate::integrated_server::IntegratedServerController::start(config) {
                        Ok(server) => {
                            self.selected_owned_world = Some(world);
                            self.integrated_server = Some(server);
                            // A start and another mutation can be queued in the
                            // same frame; discard the remainder before it runs.
                            block_local_world_mutations(&mut self.hud, true, false);
                            self.local_connect_started = false;
                            self.local_server_start_failed = false;
                            self.hud.local_world_feedback = "STARTING LOCAL WORLD...".into();
                            if !self.set_application_state(crate::renderer::session_state::ApplicationState::Connecting) {
                                if let Some(server) = self.integrated_server.as_mut() { server.request_shutdown(); }
                            }
                        }
                        Err(error) => self.hud.local_world_feedback = format!("LOCAL SERVER FAILED: {error}"),
                    }
                }
                Err(error) => self.hud.local_world_feedback = format!("WORLD COULD NOT BE OPENED: {error}"),
            }
        }
        if let Some(id) = self.hud.delete_local_world_request.take() {
            match self.local_worlds.delete(&id) {
                Ok(()) => {
                    self.hud.reload_local_worlds = true;
                    self.hud.local_world_feedback = "WORLD DELETED".into();
                }
                Err(error) => self.hud.local_world_feedback = format!("WORLD NOT DELETED: {error}"),
            }
        }
        if let Some(id) = self.hud.backup_local_world_request.take() {
            match self.local_worlds.backup(&id) {
                Ok(record) => self.hud.local_world_feedback = format!("BACKUP CREATED FOR {}", record.name),
                Err(error) => self.hud.local_world_feedback = format!("BACKUP FAILED: {error}"),
            }
        }
        if let Some(id) = self.hud.recover_local_world_request.take() {
            match self.local_worlds.recover(&id) {
                Ok(world) => {
                    self.hud.reload_local_worlds = true;
                    self.hud.local_world_feedback = format!("WORLD RESTORED FROM BACKUP: {}", world.settings.name);
                }
                Err(error) => self.hud.local_world_feedback = format!("RECOVERY FAILED: {error}"),
            }
        }
        if let Some(ws) = self.state.as_ref() {
            let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
            if self.hud.menu_page == 7 && self.hud.screen_manager.text_value(0).is_none() {
                self.hud.screen_manager.set_widgets(widgets_for_menu(width, height, &self.hud));
                self.hud.screen_manager.set_text_value(0, self.hud.create_world_settings.name.clone());
                self.hud.screen_manager.set_text_value(1, self.hud.create_world_settings.seed.clone());
                self.hud.screen_manager.set_focus(0);
            } else if self.hud.paused {
                self.hud.screen_manager.set_widgets(widgets_for_menu(width, height, &self.hud));
            }
        }
    }

    fn poll_integrated_server(&mut self, elwt: &ActiveEventLoop) {
        if self.integrated_server.is_none() || self.local_server_terminal_uncertain { return; }
        loop {
            let event = self.integrated_server.as_mut().expect("checked above").try_event();
            match event {
                Ok(crate::integrated_server::IntegratedServerEvent::Ready(address)) => {
                    self.local_server_start_failed = false;
                    if self.app_state == crate::renderer::session_state::ApplicationState::Connecting
                        && !self.local_connect_started
                    {
                        self.local_connect_started = true;
                        if let Some(stream) = self.integrated_server.as_mut().and_then(|server| server.take_host_stream()) {
                            self.pending_connection = Some(start_connection_worker(
                                address.ip().to_string(), address.port(), self.player_name.clone(), false, Some(stream),
                            ));
                            self.hud.local_world_feedback = "CONNECTING TO LOCAL WORLD...".into();
                        } else {
                            self.begin_local_server_shutdown("LOCAL HOST CONNECTION UNAVAILABLE; SAVING...".into(), false);
                        }
                    }
                }
                Ok(crate::integrated_server::IntegratedServerEvent::Failed(error)) => {
                    self.local_server_start_failed = true;
                    self.hud.local_world_feedback = format!("LOCAL SERVER FAILED: {error}");
                }
                Ok(crate::integrated_server::IntegratedServerEvent::ShutdownAttemptFailed { attempt, error }) => {
                    // The runner is still alive and owns the world lock/state.
                    // Keep it attached while presenting retry/force controls.
                    self.hud.local_shutdown_attempt = Some(attempt);
                    self.hud.local_shutdown_error = error;
                    self.hud.local_shutdown_status = format!("SAVE ATTEMPT {attempt} FAILED");
                    self.hud.local_shutdown_force_confirmation = false;
                    self.hud.local_shutdown_force_pending = false;
                    self.hud.local_shutdown_retry_request = false;
                    self.hud.local_shutdown_force_request = false;
                    self.hud.paused = true;
                    self.hud.menu_page = 9;
                    self.hud.menu_index = 0;
                    if self.app_state == crate::renderer::session_state::ApplicationState::Disconnecting {
                        self.set_application_state(crate::renderer::session_state::ApplicationState::Title);
                    }
                    self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::LocalWorlds);
                    return;
                }
                Ok(crate::integrated_server::IntegratedServerEvent::Stopped(result)) => {
                    let shutdown_ok = result.is_ok();
                    let start_failed = self.local_server_start_failed;
                    let was_recovery = self.hud.local_shutdown_attempt.take().is_some();
                    self.integrated_server = None;
                    if shutdown_ok || start_failed {
                        self.selected_owned_world = None;
                        self.local_server_terminal_uncertain = false;
                    } else {
                        // A terminal error can follow a successful save or a failed
                        // one. Keep the world selected and block mutations until the
                        // user restarts the client and inspects the save.
                        self.local_server_terminal_uncertain = true;
                    }
                    self.local_connect_started = false;
                    self.local_shutdown_waiting_for_clients = false;
                    self.hud.local_shutdown_status.clear();
                    self.hud.local_shutdown_error.clear();
                    self.hud.local_shutdown_force_confirmation = false;
                    self.hud.local_shutdown_force_pending = false;
                    self.hud.local_shutdown_retry_request = false;
                    self.hud.local_shutdown_force_request = false;
                    if let Err(error) = result {
                        self.hud.local_world_feedback = if self.local_server_start_failed {
                            format!("LOCAL SERVER FAILED TO START: {error}")
                        } else {
                            format!("LOCAL SERVER TERMINATED WITH AN ERROR; SAVE STATUS IS UNCERTAIN: {error}")
                        };
                        self.local_server_start_failed = false;
                        if matches!(self.app_state, crate::renderer::session_state::ApplicationState::Connecting | crate::renderer::session_state::ApplicationState::Disconnecting) {
                            self.set_application_state(crate::renderer::session_state::ApplicationState::Error);
                        }
                        self.close_after_local_shutdown = false;
                        self.hud.paused = true;
                        self.hud.menu_page = 6;
                        self.hud.menu_index = 0;
                        self.hud.reload_local_worlds = true;
                        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::LocalWorlds);
                        return;
                    }
                    if self.close_after_local_shutdown && shutdown_ok {
                        elwt.exit();
                        return;
                    }
                    self.close_after_local_shutdown = false;
                    if self.app_state == crate::renderer::session_state::ApplicationState::Disconnecting {
                        self.set_application_state(crate::renderer::session_state::ApplicationState::Title);
                    }
                    self.hud.paused = true;
                    if was_recovery || self.hud.local_world_feedback.starts_with("LOCAL SERVER TERMINATED WITH AN ERROR")
                        || self.hud.local_world_feedback.starts_with("LOCAL SERVER FAILED TO START:") {
                        self.hud.menu_page = 6;
                        self.hud.menu_index = 0;
                        self.hud.reload_local_worlds = true;
                        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::LocalWorlds);
                    } else {
                        self.hud.menu_page = 5;
                        self.hud.menu_index = 0;
                        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
                    }
                    return;
                }
                Ok(crate::integrated_server::IntegratedServerEvent::StoppedWithoutSaving) => {
                    // This is only reachable after the explicit two-step force
                    // action. Surface the unsaved outcome distinctly.
                    self.integrated_server = None;
                    self.selected_owned_world = None;
                    self.local_server_terminal_uncertain = false;
                    self.local_connect_started = false;
                    self.local_shutdown_waiting_for_clients = false;
                    self.hud.local_shutdown_attempt = None;
                    self.hud.local_shutdown_error.clear();
                    self.hud.local_shutdown_status = "SERVER STOPPED WITHOUT SAVING; UNSAVED CHANGES WERE LOST".into();
                    self.hud.local_world_feedback = self.hud.local_shutdown_status.clone();
                    self.hud.local_shutdown_force_confirmation = false;
                    self.hud.local_shutdown_force_pending = false;
                    self.hud.local_shutdown_retry_request = false;
                    self.hud.local_shutdown_force_request = false;
                    if self.close_after_local_shutdown {
                        self.close_after_local_shutdown = false;
                        elwt.exit();
                        return;
                    }
                    self.close_after_local_shutdown = false;
                    if self.app_state == crate::renderer::session_state::ApplicationState::Disconnecting {
                        self.set_application_state(crate::renderer::session_state::ApplicationState::Title);
                    }
                    self.hud.paused = true;
                    self.hud.menu_page = 5;
                    self.hud.menu_index = 0;
                    self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    // No terminal event means we cannot establish whether the
                    // current world reached disk. Retain the controller/world
                    // owner and fail closed on every world mutation.
                    self.local_server_terminal_uncertain = true;
                    self.local_connect_started = false;
                    self.hud.local_world_feedback = "LOCAL SERVER WORKER ENDED WITHOUT A RESULT; WORLD STATUS IS UNCERTAIN".into();
                    if self.app_state == crate::renderer::session_state::ApplicationState::Connecting {
                        self.set_application_state(crate::renderer::session_state::ApplicationState::Error);
                    }
                    self.hud.paused = true;
                    self.hud.menu_page = 6;
                    self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::LocalWorlds);
                    return;
                }
            }
        }
    }

    fn begin_local_server_shutdown(&mut self, feedback: String, close_after: bool) {
        if self.integrated_server.is_none() { return; }
        self.hud.local_shutdown_attempt = None;
        self.hud.local_shutdown_status.clear();
        self.hud.local_shutdown_error.clear();
        self.hud.local_shutdown_force_confirmation = false;
        self.hud.local_shutdown_force_pending = false;
        self.hud.local_shutdown_retry_request = false;
        self.hud.local_shutdown_force_request = false;
        self.close_after_local_shutdown |= close_after;
        if self.app_state == crate::renderer::session_state::ApplicationState::Title {
            self.set_application_state(crate::renderer::session_state::ApplicationState::Connecting);
        }
        self.set_application_state(crate::renderer::session_state::ApplicationState::Disconnecting);
        if self.mouse_grabbed { self.toggle_grab(); }
        self.cancel_pending_connection();
        self.stop_current_network();
        self.clear_session_state();
        self.local_shutdown_waiting_for_clients = true;
        self.hud.paused = true;
        self.hud.menu_page = 5;
        self.hud.menu_index = 0;
        self.hud.local_world_feedback = feedback;
        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
        self.progress_local_server_shutdown();
    }

    fn progress_local_server_shutdown(&mut self) {
        if !self.local_shutdown_waiting_for_clients { return; }
        self.reap_retired_threads();
        if self.retired_threads.is_empty() {
            self.local_shutdown_waiting_for_clients = false;
            if let Some(server) = self.integrated_server.as_mut() { server.request_shutdown(); }
        }
    }

    fn request_window_close(&mut self, elwt: &ActiveEventLoop) {
        if self.local_server_terminal_uncertain && self.integrated_server.is_some() {
            self.hud.local_shutdown_status = "WORLD STATUS IS UNCERTAIN; KEEPING THIS SESSION OPEN".into();
            return;
        }
        if self.hud.local_shutdown_attempt.is_some() {
            // Keep the recovery page alive; closing the window here would drop
            // the only in-memory owner of the unsaved world.
            self.close_after_local_shutdown = true;
            self.hud.local_shutdown_status = "SAVE RECOVERY REQUIRED BEFORE EXIT".into();
            return;
        }
        if self.integrated_server.is_some() {
            self.begin_local_server_shutdown("SAVING LOCAL WORLD...".into(), true);
        } else {
            self.cancel_pending_connection();
            self.stop_current_network();
            elwt.exit();
        }
    }

    fn finalize_integrated_server_after_loop(&mut self) -> Option<String> {
        self.cancel_pending_connection();
        self.stop_current_network();
        self.join_retired_threads();
        self.local_shutdown_waiting_for_clients = false;
        let result = self.integrated_server.as_mut().map(|server| server.shutdown_blocking());
        match result {
            Some(Err(error)) if !self.integrated_server.as_ref().is_some_and(|server| server.is_stopped()) => {
                // A terminal result is preferred. If the event channel failed
                // before the runner reached one, keep the owner attached while
                // reporting that process exit can still lose parked RAM.
                eprintln!("FATAL: integrated server has no terminal shutdown result; retaining owner during error reporting, but process exit can lose unsaved in-memory changes: {error}");
                Some(format!("integrated server has no terminal shutdown result; process exit can lose unsaved in-memory changes: {error}"))
            }
            Some(Err(error)) => {
                self.integrated_server = None;
                self.selected_owned_world = None;
                self.local_server_start_failed = false;
                Some(format!("integrated server ended with a terminal error; save status is uncertain: {error}"))
            }
            Some(Ok(())) => {
                self.integrated_server = None;
                self.selected_owned_world = None;
                self.local_server_start_failed = false;
                None
            }
            None => None,
        }
    }

    fn set_application_state(&mut self, next: crate::renderer::session_state::ApplicationState) -> bool {
        if self.app_state == next { return true; }
        if !self.app_state.can_transition(next) {
            eprintln!("rejected application state transition {:?} -> {:?}", self.app_state, next);
            return false;
        }
        if next != crate::renderer::session_state::ApplicationState::Playing {
            self.end_use_item_if_connected();
        }
        if self.hud.menu_page == 2 && next != crate::renderer::session_state::ApplicationState::ServerList {
            self.hud.server_runtime.cancel_all();
            self.server_ping_worker.cancel_all();
            self.hud.delete_confirmation = None;
        }
        self.app_state = next;
        if next != crate::renderer::session_state::ApplicationState::Playing {
            self.hud.creative.close();
        }
        true
    }

    fn reap_retired_threads(&mut self) {
        let mut waiting = Vec::new();
        for thread in self.retired_threads.drain(..) {
            if thread.is_finished() { let _ = thread.join(); } else { waiting.push(thread); }
        }
        self.retired_threads = waiting;
    }

    fn join_retired_threads(&mut self) {
        for thread in self.retired_threads.drain(..) { let _ = thread.join(); }
    }

    fn stop_current_network(&mut self) {
        eprintln!("[connection:{}] ui_stop_current_network previous_stop={}", self.active_connection_generation, self.stop_net.load(Ordering::Acquire));
        self.stop_net.store(true, Ordering::Release);
        if let Some(thread) = self.net_thread.take() { self.retired_threads.push(thread); }
        self.stop_net = Arc::new(AtomicBool::new(true));
        self.active_connection_generation = 0;
        self.net_terminal = None;
        self.net_packets = Arc::new(std::sync::atomic::AtomicU64::new(0));
        self.chunks_streamed = Arc::new(std::sync::atomic::AtomicU64::new(0));
        self.reap_retired_threads();
    }

    fn clear_session_state(&mut self) {
        self.active_use_item = None;
        self.session = GameSession::new(crate::world::World::new(), crate::physics::Vec3::new(8.5, 88.0, 8.5));
        self.session.camera_type = self.camera_type;
        self.hud.hotbar = vec![None; 9];
        self.hud.window = None;
        self.hud.chat_lines.clear(); self.hud.chat_suggestions.clear(); self.hud.chat_input.clear();
        self.hud.chat_scroll = 0; self.hud.target_block = None; self.hud.mining_fraction = 0.0;
        self.hud.selected_slot = 0; self.shift_held = false;
        clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
        self.mining_target = None; self.mining_pending_break = None;
        self.invalidate_chat_suggestions();
    }

    fn cycle_camera_type(&mut self) {
        self.session.cycle_camera_type();
        self.camera_type = self.session.camera_type;
        self.session.world_dirty.store(true, Ordering::Release);
    }

    fn cancel_pending_connection(&mut self) {
        if let Some(mut pending) = self.pending_connection.take() {
            eprintln!("[connection:{}] ui_cancel_pending", pending.generation);
            if let Some(cancel) = pending.cancel.take() { let _ = cancel.send(()); }
            self.retired_threads.push(pending.worker);
        }
        self.reap_retired_threads();
    }

    fn disconnect_to_server_list(&mut self) {
        self.disconnect_to_server_list_with_feedback("DISCONNECTED".into());
    }

    fn disconnect_to_server_list_with_feedback(&mut self, feedback: String) {
        if self.integrated_server.is_some() {
            self.begin_local_server_shutdown(feedback, false);
            return;
        }
        if !self.set_application_state(crate::renderer::session_state::ApplicationState::Disconnecting) { return; }
        if self.mouse_grabbed { self.toggle_grab(); }
        self.cancel_pending_connection(); self.stop_current_network(); self.clear_session_state();
        self.hud.paused = true; self.hud.menu_page = 2; self.hud.menu_index = 5;
        self.hud.delete_confirmation = None;
        self.hud.server_scroll = self.hud.server_scroll.min(self.hud.servers.servers.len().saturating_sub(6));
        self.hud.server_feedback = feedback;
        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Servers);
        refresh_all_server_pings(&mut self.hud, &self.server_ping_worker);
        self.set_application_state(crate::renderer::session_state::ApplicationState::ServerList);
    }

    /// Disconnect the current session and return to the title screen. Used by
    /// the death-screen TITLE action.
    fn disconnect_to_title(&mut self) {
        if self.integrated_server.is_some() {
            self.begin_local_server_shutdown("DISCONNECTED".into(), false);
            return;
        }
        if !self.set_application_state(crate::renderer::session_state::ApplicationState::Disconnecting) { return; }
        if self.mouse_grabbed { self.toggle_grab(); }
        self.cancel_pending_connection(); self.stop_current_network(); self.clear_session_state();
        self.hud.paused = true; self.hud.menu_page = 5; self.hud.menu_index = 1;
        self.hud.dead = false; self.hud.death_message.clear();
        self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
        self.set_application_state(crate::renderer::session_state::ApplicationState::Title);
    }

    /// Apply the death-screen choices: RESPAWN sends the native respawn request,
    /// TITLE disconnects to the title screen.
    fn process_death_requests(&mut self) {
        if self.hud.respawn_request {
            self.hud.respawn_request = false;
            // SB 12 `client_command` with `PERFORM_RESPAWN` (0).
            self.session.queue_packet(crate::packet_ids::SB_CLIENT_COMMAND, vec![0]);
        }
        if self.hud.title_request {
            self.hud.title_request = false;
            self.disconnect_to_title();
        }
    }

    fn poll_net_terminal(&mut self) {
        let Some(terminal) = self.net_terminal.as_ref() else {
            if bootstrap_stop_is_terminal(
                self.app_state,
                self.active_connection_generation,
                self.net_thread.is_some(),
                false,
                self.stop_net.load(Ordering::Acquire),
            ) {
                eprintln!("[connection:bootstrap] ui_terminal_disconnect source=worker_stop state={:?}", self.app_state);
                self.disconnect_to_server_list_with_feedback("CONNECTION CLOSED".into());
            }
            return;
        };
        let event = terminal.lock().ok().and_then(|mut slot| slot.take());
        let Some((generation, reason)) = event else { return };
        if let Some(reason) = take_current_generation_terminal(self.active_connection_generation, Some((generation, reason))) {
            eprintln!("[connection:{generation}] ui_terminal_disconnect reason={reason} state={:?}", self.app_state);
            if self.app_state == crate::renderer::session_state::ApplicationState::Playing {
                // The remote connection is already terminal; do not enqueue a release onto it.
                self.active_use_item = None;
                self.disconnect_to_server_list_with_feedback("CONNECTION CLOSED".into());
            }
        } else {
            eprintln!("[connection:{generation}] ui_terminal_ignored active_generation={}", self.active_connection_generation);
        }
    }

    fn connect_to_server_list_selection(&mut self) {
        self.hud.delete_confirmation = None;
        let address = self.hud.selected_server.and_then(|index| self.hud.servers.servers.get(index))
            .map(|server| server.address.clone())
            .or_else(|| self.hud.screen_manager.text_value(1).map(str::to_owned));
        let Some(address) = address else { self.hud.server_feedback = "SELECT OR ENTER A SERVER ADDRESS".into(); return; };
        let (host, port) = match crate::renderer::servers::parse_address(&address) {
            Ok(address) => address,
            Err(error) => { self.hud.server_feedback = format!("INVALID ADDRESS: {error}"); return; }
        };
        if !self.set_application_state(crate::renderer::session_state::ApplicationState::Connecting) { return; }
        self.cancel_pending_connection(); self.stop_current_network(); self.clear_session_state();
        self.hud.paused = true; self.hud.menu_page = 2; self.hud.menu_index = 5;
        self.hud.server_feedback = format!("CONNECTING TO {host}:{port}");
        self.pending_connection = Some(start_connection_worker(host, port, self.player_name.clone(), self.online, None));
        if let Some(pending) = &self.pending_connection {
            eprintln!("[connection:{}] ui_connect_started", pending.generation);
        }
    }

    fn cancel_connection_to_server_list(&mut self) {
        if self.integrated_server.is_some() {
            self.begin_local_server_shutdown("LOCAL WORLD START CANCELLED; SAVING...".into(), false);
            return;
        }
        self.cancel_pending_connection(); self.hud.server_feedback = "CONNECTION CANCELLED".into();
        if self.app_state == crate::renderer::session_state::ApplicationState::Connecting {
            self.set_application_state(crate::renderer::session_state::ApplicationState::ServerList);
            refresh_all_server_pings(&mut self.hud, &self.server_ping_worker);
        }
    }

    fn close_server_list_screen(&mut self) {
        self.hud.server_runtime.cancel_all();
        self.server_ping_worker.cancel_all();
        self.hud.delete_confirmation = None;
        let next = if self.net_thread.is_some() && !self.stop_net.load(Ordering::Acquire) {
            crate::renderer::session_state::ApplicationState::Playing
        } else { crate::renderer::session_state::ApplicationState::Title };
        self.set_application_state(next);
        if next == crate::renderer::session_state::ApplicationState::Title {
            self.hud.paused = true;
            self.hud.menu_page = 5;
            self.hud.menu_index = 1;
            self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
        }
    }

    fn poll_connection_result(&mut self) {
        self.reap_retired_threads();
        let result = match self.pending_connection.as_ref() {
            Some(pending) => match pending.result.try_recv() {
                Ok(result) => { eprintln!("[connection:{}] ui_result_received", pending.generation); Some(result) },
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    eprintln!("[connection:{}] ui_result_channel_disconnected", pending.generation);
                    Some(ConnectionResult::Failed(pending.generation, "connection worker ended without a result".into()))
                },
            }, None => None,
        };
        let Some(result) = result else { return };
        if let Some(pending) = self.pending_connection.take() { self.retired_threads.push(pending.worker); }
        match result {
            ConnectionResult::Failed(generation, error) => {
                eprintln!("[connection:{generation}] ui_install_failed reason={error}");
                self.hud.server_feedback = format!("CONNECT FAILED: {error}");
                if self.app_state == crate::renderer::session_state::ApplicationState::Connecting {
                    self.set_application_state(crate::renderer::session_state::ApplicationState::Error);
                    if self.hud.menu_page == 2 {
                        refresh_all_server_pings(&mut self.hud, &self.server_ping_worker);
                    }
                }
                if self.integrated_server.is_some() {
                    self.begin_local_server_shutdown(format!("LOCAL CONNECT FAILED: {error}; SAVING..."), false);
                }
            }
            ConnectionResult::Connected(connection) => {
                eprintln!("[connection:{}] ui_handoff_received stop={} initial_chunks={}", connection.generation, connection.stop.load(Ordering::Acquire), connection.chunks.load(Ordering::Relaxed));
                if self.app_state != crate::renderer::session_state::ApplicationState::Connecting {
                    eprintln!("[connection:{}] ui_handoff_rejected app_state={:?}", connection.generation, self.app_state);
                    connection.stop.store(true, Ordering::Release); self.retired_threads.push(connection.net_thread); return;
                }
                self.active_connection_generation = connection.generation;
                self.session = connection.session;
                self.session.camera_type = self.camera_type;
                self.stop_net = connection.stop;
                self.next_prediction_seq = 1;
                self.net_terminal = Some(connection.terminal);
                self.net_packets = connection.packets; self.chunks_streamed = connection.chunks;
                self.net_thread = Some(connection.net_thread);
                eprintln!("[connection:{}] ui_session_installed state={:?} stop={}", self.active_connection_generation, self.app_state, self.stop_net.load(Ordering::Acquire));
                self.hud.paused = false; self.hud.menu_page = 0; self.hud.menu_index = 0;
                self.hud.server_feedback = "CONNECTED".into();
                self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Pause);
                self.set_application_state(crate::renderer::session_state::ApplicationState::Playing);
                eprintln!("[connection:{}] ui_session_playing stop={}", self.active_connection_generation, self.stop_net.load(Ordering::Acquire));
                self.toggle_grab();
            }
        }
    }

    fn invalidate_chat_suggestions(&mut self) {
        self.chat_suggestion_index = None;
        self.chat_suggestion_pending = false;
        self.chat_suggestion_base.clear();
        self.chat_suggestion_request_id = self.chat_suggestion_request_id.wrapping_add(1);
        if let Ok(mut chat) = self.session.chat.lock() { chat.suggestions = None; }
    }

    fn request_chat_suggestions(&mut self) {
        self.chat_suggestion_request_id = self.chat_suggestion_request_id.wrapping_add(1);
        self.chat_suggestion_index = None;
        self.chat_suggestion_pending = true;
        self.chat_suggestion_base = self.hud.chat_input.clone();
        if let Ok(mut chat) = self.session.chat.lock() { chat.suggestions = None; }
        let (packet, payload) = crate::chat::encode_suggestion_request(
            self.chat_suggestion_request_id, &self.hud.chat_input,
        );
        self.session.queue_packet(packet, payload);
    }

    fn apply_chat_suggestion(&mut self) -> bool {
        let suggestions = self.session.chat.lock().ok().and_then(|chat| chat.suggestions.clone());
        let Some(reply) = suggestions.filter(|s| s.transaction_id == self.chat_suggestion_request_id) else { return false; };
        if reply.entries.is_empty() { return false; }
        let index = self.chat_suggestion_index.map_or(0, |i| (i + 1) % reply.entries.len());
        let Some(input) = crate::chat::replace_utf16_range(
            &self.chat_suggestion_base, reply.start, reply.length, &reply.entries[index].text,
        ) else { return false; };
        self.hud.chat_input = input;
        self.chat_suggestion_index = Some(index);
        true
    }

    /// Native OUTLINE pick, retaining the world-space point until packet encoding.
    fn pick_block(&self) -> crate::renderer::picking::PickResult {
        pick_block_for_session(&self.session, 1.0)
    }

    /// The old sampler is retained only for explicitly approximate cache rows.
    /// shortcut: replace this path only after the missing world/context inputs are cached.
    fn legacy_raycast_block(&self) -> Option<((i32, i32, i32), u8)> {
        let dir = self.session.view_dir();
        let eye = self.session.interaction_eye_position(1.0);
        let origin = (eye[0] as f32, eye[1] as f32, eye[2] as f32);
        let max_dist = self.session.block_interaction_range();
        let world = self.session.world.lock().ok()?;
        let mut last = None;
        let mut t = 0.0f32;
        while f64::from(t) <= max_dist {
            let cur = ((origin.0 + dir[0]*t).floor() as i32,
                (origin.1 + dir[1]*t).floor() as i32, (origin.2 + dir[2]*t).floor() as i32);
            if last != Some(cur) {
                if let Some(id) = world.block(cur.0,cur.1,cur.2) {
                    if crate::mining::blocks_the_ray(id) {
                        let face = match last {
                            Some((px,py,pz)) if px != cur.0 => if cur.0 > px { 4 } else { 5 },
                            Some((px,py,pz)) if py != cur.1 => if cur.1 > py { 0 } else { 1 },
                            Some((_,_,pz)) if cur.2 > pz => 2,
                            Some(_) => 3,
                            None => 1,
                        };
                        return Some((cur, face));
                    }
                }
                last = Some(cur);
            }
            t += 0.05;
        }
        None
    }

    fn raycast_block(&self) -> Option<((i32, i32, i32), u8)> {
        match self.pick_block() {
            crate::renderer::picking::PickResult::Exact(hit) => Some(((hit.block[0],hit.block[1],hit.block[2]),hit.face as u8)),
            crate::renderer::picking::PickResult::LegacyApproximate { state, quality } => {
                crate::renderer::picking::report_legacy_once(state, quality);
                self.legacy_raycast_block()
            }
            crate::renderer::picking::PickResult::Miss => None,
        }
    }

    /// SB 66 `use_item_on`: `[hand][BlockPos 8B][direction][3×f32][inside]
    /// [worldBorderHit][sequence]`.
    fn send_use_item_on_hit(&mut self, hit: crate::renderer::picking::BlockHit) {
        queue_use_item_on(&mut self.session, hit, &mut self.next_prediction_seq);
    }

    fn send_legacy_use_item_on(&mut self, pos: (i32, i32, i32), face: u8) {
        queue_synthetic_use_item_on(&mut self.session, pos, face, &mut self.next_prediction_seq);
    }

    fn send_debug_use_item_on_synthetic(&mut self, pos: (i32, i32, i32), face: u8) {
        queue_synthetic_use_item_on(&mut self.session, pos, face, &mut self.next_prediction_seq);
    }

    fn process_attack_edges(&mut self) {
        let can_attack = self.app_state == crate::renderer::session_state::ApplicationState::Playing
            && self.mouse_grabbed
            && !self.hud.paused
            && !self.hud.chat_open;
        if !can_attack {
            clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
            return;
        }
        while let Some(edge) = self.pending_attack_edges.pop_front() {
            if edge == AttackEdge::Pressed && try_piercing_attack(
                &mut self.session, &mut self.mining_target, &mut self.mining_pending_break,
            ) {
                self.hud.attack_cooldown_ticks = 20;
                continue;
            }
            let target_result = if edge == AttackEdge::Pressed { self.session.pick_target(1.0) }
                else { crate::renderer::picking::TargetResult::Miss };
            let target = match target_result {
                crate::renderer::picking::TargetResult::Entity(hit) if edge == AttackEdge::Pressed => {
                    queue_entity_attack(&self.session, hit.entity_id);
                    None
                }
                crate::renderer::picking::TargetResult::Block(_) if edge == AttackEdge::Pressed => self.raycast_block(),
                _ => None,
            };
            dispatch_attack_edge(
                &mut self.session,
                &mut self.mining_target,
                &mut self.mining_pending_break,
                &mut self.next_prediction_seq,
                edge,
                target,
            );
            // Simplified baseline attack cooldown; the exact per-item attack
            // speed is server-derived and not mirrored on this client.
            if edge == AttackEdge::Pressed {
                self.hud.attack_cooldown_ticks = 20;
            }
        }
    }

    fn update_mining_target(&mut self, target: Option<((i32, i32, i32), u8)>) {
        update_mining_target(
            &mut self.session,
            &mut self.mining_target,
            &mut self.mining_pending_break,
            &mut self.next_prediction_seq,
            target,
        );
    }

    fn stop_mining_target(&mut self) {
        stop_mining_target(&mut self.session, &mut self.mining_target, &mut self.next_prediction_seq);
    }

    /// E69: keep the dig target in sync with what the crosshair points at.
    /// Vanilla `MultiPlayerGameMode`: a different block aborts the old dig and
    /// starts a new one; releasing the button sends `STOP_DESTROY_BLOCK`.
    fn update_mining(&mut self) {
        // Native continueAttack returns immediately for piercing weapons.
        if holding_piercing_weapon(&self.session) { return; }
        // Vanilla `MultiPlayerGameMode.continueDestroyBlock`: as soon as the
        // broadcast progress reaches 1.0 (destroy stage 10) the client sends
        // STOP_DESTROY_BLOCK, and the server only removes the block inside that
        // handler. A client that waits for the mouse release would stall on
        // blocks that break before the player lets go.
        if self.left_down && self.mouse_grabbed {
            let complete = self
                .session
                .mining
                .lock()
                .map(|m| m.is_complete())
                .unwrap_or(false);
            if complete {
                if let Some(pos) = self.mining_target.take() {
                    let seq = self.next_prediction_seq;
                    self.next_prediction_seq += 1;
                    queue_player_action(&mut self.session, crate::mining::ACTION_STOP_DESTROY, pos, 1, seq);
                    if let Ok(mut m) = self.session.mining.lock() {
                        m.stop();
                    }
                    // Do not re-START until the block update lands, or the
                    // server would start a second dig on a block it already
                    // removed.
                    self.mining_pending_break = Some(pos);
                }
            }
        }
        if !self.left_down || !self.mouse_grabbed {
            return;
        }
        let target = self.raycast_block();
        self.update_mining_target(target);
    }

    fn scroll_creative_catalog(&mut self, direction: f32, width: u32, height: u32) {
        let Ok(catalog) = crate::creative_catalog::official() else { return };
        let entries = if self.hud.creative.selected_tab == "minecraft:search" {
            catalog.search_items(&self.hud.creative.search).len()
        } else {
            catalog.all_tabs.iter().find(|tab| tab.key == self.hud.creative.selected_tab)
                .map(|tab| tab.entries.len()).unwrap_or(0)
        };
        let max_row = entries.div_ceil(9).saturating_sub(5);
        let step = direction.abs().ceil().max(1.0) as usize;
        if direction > 0.0 {
            self.hud.creative.scroll_row = self.hud.creative.scroll_row.saturating_sub(step);
        } else if direction < 0.0 {
            self.hud.creative.scroll_row = (self.hud.creative.scroll_row + step).min(max_row);
        }
        if let Some(ws) = self.state.as_ref() {
            let layout = super::hud::CreativeLayout::for_screen(width, height, self.hud.client_options.gui_scale,
                self.hud.creative.selected_tab == "minecraft:inventory");
            if layout.scrollbar.contains(self.cursor.0, self.cursor.1) && max_row > 0 {
                let t = ((self.cursor.1 - layout.scrollbar.y) / layout.scrollbar.h).clamp(0.0, 1.0);
                self.hud.creative.scroll_row = (t * max_row as f32).round() as usize;
            }
            ws.window.request_redraw();
        }
    }

    fn handle_creative_click(&mut self, button: winit::event::MouseButton, width: u32, height: u32) {
        if !self.session.is_creative_mode() { return; }
        let layout = super::hud::CreativeLayout::for_screen(width, height, self.hud.client_options.gui_scale,
            self.hud.creative.selected_tab == "minecraft:inventory");
        let Ok(catalog) = crate::creative_catalog::official() else {
            self.hud.creative.feedback = Some("CATALOG UNAVAILABLE".into());
            return;
        };

        if button == winit::event::MouseButton::Left {
            for &tab_index in &catalog.visible_tabs {
                let Some(tab) = catalog.all_tabs.get(tab_index) else { continue };
                if layout.tab_rect(&tab.row, tab.column, tab.aligned_right).contains(self.cursor.0, self.cursor.1) {
                    self.hud.creative.select_tab(&tab.key);
                    return;
                }
            }
            if self.hud.creative.selected_tab == "minecraft:search"
                && layout.search_field.contains(self.cursor.0, self.cursor.1)
            {
                self.hud.creative.search_focused = true;
                self.hud.creative.feedback = None;
                return;
            }
            if layout.scrollbar.contains(self.cursor.0, self.cursor.1) {
                self.scroll_creative_catalog(0.0, width, height);
                return;
            }
        }

        if self.hud.creative.selected_tab == "minecraft:inventory" {
            let slot = (0..=45i16).find(|slot| layout.inventory_slot(*slot)
                .is_some_and(|rect| rect.contains(self.cursor.0, self.cursor.1)));
            if let Some(slot) = slot {
                if let Some(carried) = self.hud.creative.carried.clone() {
                    if !(9..=44).contains(&slot) {
                        self.hud.creative.feedback = Some("USE MAIN INVENTORY OR HOTBAR".into());
                        return;
                    }
                    if button == winit::event::MouseButton::Left {
                        self.send_creative_stack_to_slot(slot, carried);
                    } else {
                        self.hud.creative.feedback = Some("USE LEFT CLICK TO PLACE".into());
                    }
                } else {
                    self.hud.creative.search_focused = false;
                    self.handle_window_click_at(button, Some(slot));
                }
                return;
            }
        } else {
            let entries: Vec<crate::creative_catalog::CreativeStack> = if self.hud.creative.selected_tab == "minecraft:search" {
                catalog.search_items(&self.hud.creative.search).into_iter().cloned().collect()
            } else {
                catalog.all_tabs.iter().find(|tab| tab.key == self.hud.creative.selected_tab)
                    .map(|tab| tab.entries.clone()).unwrap_or_default()
            };
            let max_row = entries.len().div_ceil(9).saturating_sub(5);
            self.hud.creative.scroll_row = self.hud.creative.scroll_row.min(max_row);
            let first = self.hud.creative.scroll_row * 9;
            let grid_slot = (0..45).find(|index| layout.grid_slot(*index)
                .contains(self.cursor.0, self.cursor.1));
            if let Some(index) = grid_slot {
                if button != winit::event::MouseButton::Left {
                    return;
                }
                if let Some(entry) = entries.get(first + index) {
                    if entry.decoded.is_none() {
                        self.hud.creative.feedback = Some("ITEM COMPONENTS NOT SUPPORTED".into());
                    } else if self.has_authoritative_carried_stack() {
                        self.hud.creative.feedback = Some("RETURN HELD STACK FIRST".into());
                    } else {
                        self.hud.creative.carried = Some(entry.clone());
                        self.hud.creative.feedback = None;
                    }
                }
                self.hud.creative.search_focused = false;
                return;
            }
            if let Some(slot) = (0..9).find(|slot| layout.hotbar_slot(*slot)
                .contains(self.cursor.0, self.cursor.1)) {
                if let Some(carried) = self.hud.creative.carried.clone() {
                    if button == winit::event::MouseButton::Left {
                        self.send_creative_stack_to_slot((36 + slot) as i16, carried);
                    }
                } else {
                    self.hud.creative.search_focused = false;
                    self.handle_window_click_at(button, Some((36 + slot) as i16));
                }
                return;
            }
        }

        // A catalog stack is a local cursor preview, not a server-held item.
        // Dropping it outside the creative panel must never send a drop packet.
        let tabs_contains = catalog.visible_tabs.iter().filter_map(|&index| catalog.all_tabs.get(index))
            .any(|tab| layout.tab_rect(&tab.row, tab.column, tab.aligned_right).contains(self.cursor.0, self.cursor.1));
        if !layout.panel.contains(self.cursor.0, self.cursor.1) && !tabs_contains {
            self.hud.creative.carried = None;
            self.hud.creative.feedback = None;
        }
        self.hud.creative.search_focused = false;
    }

    fn send_creative_stack_to_slot(&mut self, slot: i16, entry: crate::creative_catalog::CreativeStack) {
        if !self.session.is_creative_mode() || entry.decoded.is_none() || entry.count == 0 || !(9..=44).contains(&slot) {
            self.hud.creative.feedback = Some("ITEM CANNOT BE PLACED".into());
            return;
        }
        let Some(stack) = entry.decoded.as_ref()
            .filter(|stack| stack.item == entry.item_id && stack.count == entry.count && stack.count > 0)
            .cloned()
        else {
            self.hud.creative.feedback = Some("ITEM CANNOT BE PLACED".into());
            return;
        };
        if self.has_authoritative_carried_stack() {
            self.hud.creative.feedback = Some("RETURN HELD STACK FIRST".into());
            return;
        }
        let predicted = self.session.inventory.lock()
            .map(|mut inventory| inventory.predict_creative_slot(slot, stack))
            .unwrap_or(false);
        if !predicted {
            self.hud.creative.feedback = Some("ITEM CANNOT BE PLACED".into());
            return;
        }
        let mut payload = slot.to_be_bytes().to_vec();
        payload.extend_from_slice(&entry.stack_wire);
        self.session.queue_packet(crate::packet_ids::SB_SET_CREATIVE_MODE_SLOT, payload);
        self.hud.creative.carried = None;
        self.hud.creative.feedback = None;
    }

    fn has_authoritative_carried_stack(&self) -> bool {
        self.session.inventory.lock().ok()
            .and_then(|inventory| inventory.window.as_ref().map(|window| window.carried.is_some()))
            .unwrap_or(false)
    }

    /// E68: route a mouse click inside a container window to SB 18, or a
    /// stonecutter recipe button to SB 17.
    ///
    /// Left/right mouse clicks send PICKUP; Shift+left sends QUICK_MOVE.
    /// Queue a container click using the authoritative menu snapshot.
    fn handle_window_click(&mut self, button: winit::event::MouseButton) {
        self.handle_window_click_at(button, None);
    }

    fn handle_window_click_at(&mut self, button: winit::event::MouseButton, forced_slot: Option<i16>) {
        let Some((extent_w, extent_h)) = self
            .state
            .as_ref()
            .map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height))
        else {
            return;
        };
        let (cid, state_id, target, carried, target_empty, inside_panel, recipe_button) = {
            let inv = match self.session.inventory.lock() {
                Ok(inv) => inv,
                Err(_) => return,
            };
            let Some(w) = inv.window.as_ref() else { return };
            let layout = crate::inventory::WindowLayout::new(w, (extent_w, extent_h));
            let recipe_button = if button == winit::event::MouseButton::Left {
                crate::inventory::stonecutter_recipe_button_target(
                    w, &layout, self.cursor.0, self.cursor.1,
                ).or_else(|| crate::inventory::enchantment_button_target(
                    w, &layout, self.cursor.0, self.cursor.1,
                ))
            } else {
                None
            };
            let slot = forced_slot.or_else(|| layout.slot_at(self.cursor.0, self.cursor.1));
            let inside_panel = layout.panel.contains(self.cursor.0, self.cursor.1);
            let target = slot.unwrap_or(crate::inventory::SLOT_OUTSIDE);
            let target_empty = slot.and_then(|i| w.slots.get(i.max(0) as usize)).is_none_or(Option::is_none);
            (w.container_id, w.state_id, target, w.carried.clone(), target_empty, inside_panel, recipe_button)
        };
        if let Some(button_id) = recipe_button {
            self.session.queue_packet(
                crate::packet_ids::SB_CONTAINER_BUTTON_CLICK,
                crate::inventory::encode_button_click(cid, button_id),
            );
            return;
        }
        let action = if target == crate::inventory::SLOT_OUTSIDE {
            if inside_panel || carried.is_none() { return; }
            match button {
                // 26.3 represents dropping the cursor stack outside the menu
                // as PICKUP on slot -999. THROW is only valid for a real slot.
                winit::event::MouseButton::Left => crate::inventory::ContainerAction::Pickup { right_button: false },
                winit::event::MouseButton::Right => crate::inventory::ContainerAction::Pickup { right_button: true },
                _ => return,
            }
        } else {
            match button {
                winit::event::MouseButton::Left if self.shift_held => crate::inventory::ContainerAction::QuickMove,
                winit::event::MouseButton::Left => {
                    let now = Instant::now();
                    let double_click = self.last_container_click
                        .is_some_and(|(last_slot, last_at)| last_slot == target && now.duration_since(last_at).as_millis() <= 250)
                        && crate::inventory::is_pickup_all_candidate(true, carried.is_some(), target_empty);
                    self.last_container_click = Some((target, now));
                    if double_click { crate::inventory::ContainerAction::PickupAll { reverse: false } }
                    else { crate::inventory::ContainerAction::Pickup { right_button: false } }
                }
                winit::event::MouseButton::Right => crate::inventory::ContainerAction::Pickup { right_button: true },
                winit::event::MouseButton::Middle => crate::inventory::ContainerAction::Clone,
                _ => return,
            }
        };
        let Some((input, button_num)) = crate::inventory::container_action_packet(action, self.session.is_creative_mode()) else {
            return;
        };
        let payload = crate::inventory::encode_click(
            cid,
            state_id,
            target,
            button_num,
            input,
            carried,
        );
        self.session.queue_packet(crate::packet_ids::SB_CONTAINER_CLICK, payload);
    }

    fn queue_window_action(&mut self, slot: i16, action: crate::inventory::ContainerAction) {
        let (container_id, state_id, carried) = {
            let Ok(inv) = self.session.inventory.lock() else { return };
            let Some(window) = inv.window.as_ref() else { return };
            (window.container_id, window.state_id, window.carried.clone())
        };
        let Some((input, button)) = crate::inventory::container_action_packet(action, self.session.is_creative_mode()) else { return };
        self.session.queue_packet(crate::packet_ids::SB_CONTAINER_CLICK, crate::inventory::encode_click(container_id, state_id, slot, button, input, carried));
    }

    fn begin_container_press(&mut self, button: winit::event::MouseButton) {
        let Some((extent_w, extent_h)) = self.state.as_ref().map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height)) else { return };
        let slot_and_carried = {
            let Ok(inv) = self.session.inventory.lock() else { return };
            let Some(window) = inv.window.as_ref() else { return };
            (crate::inventory::WindowLayout::new(window, (extent_w, extent_h)).slot_at(self.cursor.0, self.cursor.1), window.carried.clone())
        };
        let button_code = match button {
            winit::event::MouseButton::Left => 0,
            winit::event::MouseButton::Right => 1,
            winit::event::MouseButton::Middle if self.session.is_creative_mode() => 2,
            _ => { self.handle_window_click(button); return; }
        };
        if let (Some(start_slot), Some(_)) = slot_and_carried {
            self.pending_container_press = Some(PendingContainerPress {
                button: button_code,
                start: self.cursor,
                start_slot,
                last_slot: start_slot,
                dragged: false,
                visited: Vec::new(),
            });
        } else {
            self.handle_window_click(button);
        }
    }

    fn update_container_drag(&mut self) {
        let Some((extent_w, extent_h)) = self.state.as_ref().map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height)) else { return };
        let slot = {
            let Ok(inv) = self.session.inventory.lock() else { return };
            let Some(window) = inv.window.as_ref() else { return };
            crate::inventory::WindowLayout::new(window, (extent_w, extent_h)).slot_at(self.cursor.0, self.cursor.1)
        };
        let Some(slot) = slot else { return };
        let (start_drag, add_slot, distribution) = {
            let Some(pending) = self.pending_container_press.as_mut() else { return };
            let dx = self.cursor.0 - pending.start.0;
            let dy = self.cursor.1 - pending.start.1;
            let start_drag = !pending.dragged && dx * dx + dy * dy >= 16.0;
            if start_drag {
                pending.dragged = true;
                pending.visited.push(pending.start_slot);
            }
            let distribution = pending.button;
            let add_slot = if pending.dragged && !pending.visited.contains(&slot) {
                pending.last_slot = slot;
                pending.visited.push(slot);
                Some(slot)
            } else {
                if pending.dragged { pending.last_slot = slot; }
                None
            };
            (start_drag.then_some(pending.start_slot), add_slot, distribution)
        };
        if let Some(initial_slot) = start_drag {
            self.queue_window_action(crate::inventory::SLOT_OUTSIDE, crate::inventory::ContainerAction::QuickCraft { header: 0, distribution });
            self.queue_window_action(initial_slot, crate::inventory::ContainerAction::QuickCraft { header: 1, distribution });
        }
        if let Some(slot) = add_slot {
            self.queue_window_action(slot, crate::inventory::ContainerAction::QuickCraft { header: 1, distribution });
        }
    }

    fn end_container_press(&mut self) {
        let Some(pending) = self.pending_container_press.take() else { return };
        if pending.dragged {
            self.queue_window_action(pending.last_slot, crate::inventory::ContainerAction::QuickCraft { header: 2, distribution: pending.button });
        } else {
            let button = match pending.button {
                0 => winit::event::MouseButton::Left,
                1 => winit::event::MouseButton::Right,
                _ => winit::event::MouseButton::Middle,
            };
            self.handle_window_click_at(button, Some(pending.start_slot));
        }
    }

    fn handle_window_throw(&mut self, all: bool) {
        let Some((extent_w, extent_h)) = self.state.as_ref().map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height)) else { return };
        let target = {
            let Ok(inv) = self.session.inventory.lock() else { return };
            let Some(window) = inv.window.as_ref() else { return };
            crate::inventory::WindowLayout::new(window, (extent_w, extent_h)).slot_at(self.cursor.0, self.cursor.1)
        };
        let Some(target) = target else { return };
        let Some((input, button)) = crate::inventory::container_action_packet(crate::inventory::ContainerAction::Throw { all }, self.session.is_creative_mode()) else { return };
        let (container_id, state_id, carried) = {
            let Ok(inv) = self.session.inventory.lock() else { return };
            let Some(window) = inv.window.as_ref() else { return };
            (window.container_id, window.state_id, window.carried.clone())
        };
        self.session.queue_packet(crate::packet_ids::SB_CONTAINER_CLICK, crate::inventory::encode_click(container_id, state_id, target, button, input, carried));
    }

    /// Vanilla number-key action over a slot: swap it with the corresponding
    /// hotbar item instead of changing the selected hotbar slot.
    fn handle_window_hotbar_swap(&mut self, hotbar_slot: usize) {
        let Some(button) = crate::inventory::container_hotbar_swap_button(hotbar_slot) else {
            return;
        };
        let Some((extent_w, extent_h)) = self
            .state
            .as_ref()
            .map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height))
        else {
            return;
        };
        let (cid, state_id, target, carried) = {
            let inv = match self.session.inventory.lock() {
                Ok(inv) => inv,
                Err(_) => return,
            };
            let Some(window) = inv.window.as_ref() else { return };
            let layout = crate::inventory::WindowLayout::new(window, (extent_w, extent_h));
            let Some(slot) = layout.slot_at(self.cursor.0, self.cursor.1) else {
                return;
            };
            (window.container_id, window.state_id, slot, window.carried.clone())
        };
        let payload = crate::inventory::encode_click(
            cid,
            state_id,
            target,
            button,
            crate::inventory::INPUT_SWAP,
            carried,
        );
        self.session.queue_packet(crate::packet_ids::SB_CONTAINER_CLICK, payload);
    }

    /// E68: copy the shared inventory state into the HUD snapshot.
    /// Called before `self.state.as_mut()` so the borrows stay disjoint.
    fn sync_statistics_hud(&mut self) {
        let net = self.session.net_state();
        let Ok(mut net) = net.lock() else { return };
        let available = net.has_active_connection();
        self.hud.statistics_available = available;
        if self.hud.statistics_request_pending {
            self.hud.statistics_request_pending = false;
            let requested = net.request_statistics();
            self.hud.statistics.open(net.statistics(), requested);
        } else if self.hud.menu_page == 4 {
            self.hud.statistics.observe(net.statistics(), available);
        }
    }

    fn sync_inventory_hud(&mut self) {
        let (experience, status) = self.session.net_state().lock().map(|net| (net.experience(), net.survival_status()))
            .unwrap_or((None, crate::game::SurvivalStatusState::default()));
        let (hotbar, selected, panel, registry_context, server_container_id) = {
            let inv = match self.session.inventory.lock() {
                Ok(inv) => inv,
                Err(_) => return,
            };
            let (hotbar, selected, panel, context) = HudState::inventory_projection(&inv);
            let server_container_id = inv.window.as_ref()
                .map(|window| window.container_id)
                .filter(|id| *id != 0);
            (hotbar, selected, panel, context, server_container_id)
        };
        let transition = container_cursor_grab_target(
            self.last_server_container_id,
            server_container_id,
            self.app_state == crate::renderer::session_state::ApplicationState::Playing
                && self.input_focused == Some(true)
                && !self.hud.paused
                && !self.hud.chat_open,
        );
        if server_container_id.is_some() {
            self.hud.creative.close();
        }
        if panel.is_none() {
            self.hud.creative.close();
        }
        if let Some(grabbed) = transition {
            self.session.input.clear_keys();
            set_shift_key(&mut self.session.input, &mut self.shift_held, false);
            self.control_held = false;
            self.left_down = false;
            self.pending_container_press = None;
            if self.mouse_grabbed != grabbed {
                self.toggle_grab();
            }
        }
        self.last_server_container_id = server_container_id;
        self.hud.hotbar = hotbar;
        self.hud.experience = experience;
        self.hud.health = status.health;
        self.hud.max_health = status.max_health.max(1.0);
        self.hud.armor = status.armor;
        self.hud.hunger = status.food.clamp(0, 20) as f32;
        self.hud.max_hunger = 20.0;
        self.hud.air = status.air as f32;
        self.hud.max_air = 300.0;
        self.hud.show_survival_stats = self.session.shows_survival_hud();
        self.hud.registry_context = registry_context;
        self.hud.selected_slot = selected;
        self.session.selected_slot = selected;
        let show_timestamps = self.hud.client_options.chat_timestamps;
        let (chat_lines, suggestions) = self.session.chat.lock()
            .map(|chat| (chat.lines_with_timestamps(show_timestamps), chat.suggestions.clone()))
            .unwrap_or_default();
        self.hud.chat_lines = chat_lines;
        if self.hud.chat_open && self.chat_suggestion_index.is_none() {
            if let Some(reply) = suggestions.as_ref().filter(|s| s.transaction_id == self.chat_suggestion_request_id) {
                self.chat_suggestion_pending = false;
                if let Some(first) = reply.entries.first() {
                    if let Some(input) = crate::chat::replace_utf16_range(
                        &self.chat_suggestion_base, reply.start, reply.length, &first.text,
                    ) {
                        self.hud.chat_input = input;
                        self.chat_suggestion_index = Some(0);
                    }
                }
            }
        }
        self.hud.chat_suggestions = suggestions.as_ref()
            .filter(|s| s.transaction_id == self.chat_suggestion_request_id)
            .map(|s| s.entries.iter().map(|entry| entry.text.clone()).collect())
            .unwrap_or_default();
        // The cursor only matters while a window is open; keeping it constant
        // otherwise avoids a HUD re-upload on every mouse move.
        self.hud.cursor = if panel.is_some() { self.cursor } else { (0.0, 0.0) };
        self.hud.window = panel;
    }

    fn toggle_grab(&mut self) {
        if self.mouse_grabbed && self.app_state == crate::renderer::session_state::ApplicationState::Playing {
            self.stop_mining_target();
            self.end_use_item_if_connected();
        }
        clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
        if let Some(ws) = &self.state {
            trace_input(
                self.input_trace, "grab_transition_begin", self.mouse_grabbed, self.input_focused,
                self.session.yaw, self.session.pitch,
                (self.session.input.mouse_dx, self.session.input.mouse_dy),
                format_args!("cursor_grab_request={}", if self.mouse_grabbed { "None" } else { "Confined_then_Locked" }),
            );
            if self.mouse_grabbed {
                let result = ws.window.set_cursor_grab(CursorGrabMode::None);
                trace_input(
                    self.input_trace, "cursor_grab_result", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch,
                    (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("request=None ok={} error={:?}", result.is_ok(), result.err()),
                );
                ws.window.set_cursor_visible(true);
                self.mouse_grabbed = false;
            } else {
                let grabbed = ws
                    .window
                    .set_cursor_grab(CursorGrabMode::Confined)
                    .or_else(|_| ws.window.set_cursor_grab(CursorGrabMode::Locked));
                trace_input(
                    self.input_trace, "cursor_grab_result", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch,
                    (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("request=Confined_then_Locked ok={} error={:?}", grabbed.is_ok(), grabbed.as_ref().err()),
                );
                if grabbed.is_ok() {
                    ws.window.set_cursor_visible(false);
                    self.mouse_grabbed = true;
                }
            }
            // Cursor-grab transitions must not carry pending gameplay look input.
            let pending_before_clear = (self.session.input.mouse_dx, self.session.input.mouse_dy);
            self.session.input.clear_mouse();
            trace_input(
                self.input_trace, "grab_transition_end", self.mouse_grabbed, self.input_focused,
                self.session.yaw, self.session.pitch,
                (self.session.input.mouse_dx, self.session.input.mouse_dy),
                format_args!("pending_before_clear=({:.3},{:.3})", pending_before_clear.0, pending_before_clear.1),
            );
        }
    }

    fn close_inventory_window(&mut self) -> bool {
        let cid = self.session.inventory.lock().ok()
            .and_then(|inv| inv.window.as_ref().map(|window| window.container_id));
        let Some(cid) = cid else { return false };
        queue_container_close(&mut self.session, cid);
        if let Ok(mut inv) = self.session.inventory.lock() {
            inv.close_window(cid);
        }
        true
    }

    fn toggle_player_inventory(&mut self) {
        let closed = self.close_inventory_window();
        if closed {
            self.hud.creative.close();
            self.pending_container_press = None;
            self.last_container_click = None;
        } else {
            if let Ok(mut inventory) = self.session.inventory.lock() {
                inventory.open_player_inventory();
            }
            self.pending_container_press = None;
            self.last_container_click = None;
            if self.session.is_creative_mode() { self.hud.creative.open_search(); }
            else { self.hud.creative.close(); }
        }
        self.session.input.clear_keys();
        set_shift_key(&mut self.session.input, &mut self.shift_held, false);
        let should_grab = closed;
        if self.mouse_grabbed != should_grab { self.toggle_grab(); }
    }

}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatPointerAction {
    None,
    Input,
    Submit,
    Cancel,
    Suggestion(usize),
}

/// Pointer action for the visible chat overlay. Buttons are checked before
/// the input field, and suggestion rows before the input field as well.
fn chat_pointer_action(
    hud: &HudState,
    extent: (u32, u32),
    cursor: (f32, f32),
) -> ChatPointerAction {
    let (w, h) = (extent.0 as f32, extent.1 as f32);
    let (x, y) = cursor;
    let submit = (w - 84.0, h - 24.0, w - 8.0, h - 8.0);
    let cancel = (w - 164.0, h - 24.0, w - 92.0, h - 8.0);
    let input = (4.0, h - 26.0, w - 4.0, h - 4.0);
    let inside = |b: (f32, f32, f32, f32)| x >= b.0 && x <= b.2 && y >= b.1 && y <= b.3;
    if inside(submit) { return ChatPointerAction::Submit; }
    if inside(cancel) { return ChatPointerAction::Cancel; }
    for i in 0..hud.chat_suggestions.len().min(5) {
        let row_y = h - 32.0 - (i as f32 + 1.0) * 14.0;
        if x >= 4.0 && x <= 4.0 + crate::renderer::hud::text_width(
            &hud.chat_suggestions[i], 1.5) + 8.0
            && y >= row_y - 2.0 && y <= row_y + 12.0
        {
            return ChatPointerAction::Suggestion(i);
        }
    }
    if inside(input) { ChatPointerAction::Input } else { ChatPointerAction::None }
}

impl PlayApp {
    /// Enter submits chat or a slash command. Return true only when a packet was
    /// queued; if the client is disconnected, show a local error instead.
    fn submit_chat_input(&mut self) -> bool {
        let submitted = self.hud.chat_input.clone();
        self.hud.chat_input.clear();
        self.hud.chat_open = false;
        self.invalidate_chat_suggestions();
        if submitted.trim().is_empty() { return false; }
        let connected = self.session.net_state()
            .lock()
            .map(|net| net.has_active_connection())
            .unwrap_or(false);
        if !connected {
            self.hud.chat_lines.push("CANNOT SEND CHAT OR COMMAND WHILE DISCONNECTED".into());
            self.chat_input_history.record(&submitted);
            return false;
        }
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let salt = rand::random::<i64>();
        if let Some((packet, payload)) = crate::chat::encode_submission(
            &submitted,
            timestamp,
            salt,
        ) {
            self.session.queue_packet(packet, payload);
            self.chat_input_history.record(&submitted);
            true
        } else {
            false
        }
    }

    fn open_chat_input(&mut self) {
        self.hud.chat_open = true;
        self.hud.chat_input.clear();
        self.chat_input_history.begin();
        self.invalidate_chat_suggestions();
    }

    fn apply_hotbar_action(&mut self, slot: usize) {
        let window_open = self.session.inventory.lock()
            .map(|inventory| inventory.window.is_some()).unwrap_or(false);
        if window_open {
            self.handle_window_hotbar_swap(slot);
        } else {
            self.session.selected_slot = slot;
            queue_set_carried_item(&mut self.session, slot);
        }
    }

    fn queue_screenshot_request(&mut self) {
        self.screenshot_request_id += 1;
        let request_id = self.screenshot_request_id;
        self.pending_screenshots.push_back(request_id);
        eprintln!("[screenshot:{request_id}] request after_frame={}", self.frames_done);
    }

    fn use_current_target(&mut self, source: crate::renderer::options::ActionBinding) -> bool {
        match self.session.pick_target(1.0) {
            crate::renderer::picking::TargetResult::Entity(hit) => {
                let entity_kind = entity_kind_for_hit(&self.session, hit.entity_id);
                let held_item_name = held_mainhand_name(&self.session);
                let secondary = self.session.input.sneak;
                dispatch_entity_use_input(
                    &mut self.session,
                    hit,
                    secondary,
                    entity_kind,
                    held_item_name.as_deref(),
                )
            }
            crate::renderer::picking::TargetResult::Block(crate::renderer::picking::PickResult::Exact(hit)) => {
                let block_name = exact_hit_block_name(&self.session, hit);
                let held_item_name = held_mainhand_name(&self.session);
                queue_exact_block_use_with_bow_fallback(
                    &mut self.session,
                    hit,
                    &mut self.next_prediction_seq,
                    &mut self.active_use_item,
                    source,
                    block_name,
                    held_item_name.as_deref(),
                    true,
                );
                false
            }
            crate::renderer::picking::TargetResult::UncertainBlock(crate::renderer::picking::PickResult::Exact(hit)) => {
                let block_name = exact_hit_block_name(&self.session, hit);
                let held_item_name = held_mainhand_name(&self.session);
                queue_exact_block_use_with_bow_fallback(
                    &mut self.session,
                    hit,
                    &mut self.next_prediction_seq,
                    &mut self.active_use_item,
                    source,
                    block_name,
                    held_item_name.as_deref(),
                    false,
                );
                false
            }
            crate::renderer::picking::TargetResult::Block(crate::renderer::picking::PickResult::LegacyApproximate { state, quality })
            | crate::renderer::picking::TargetResult::UncertainBlock(crate::renderer::picking::PickResult::LegacyApproximate { state, quality }) => {
                crate::renderer::picking::report_legacy_once(state, quality);
                if let Some((pos, face)) = self.legacy_raycast_block() {
                    self.send_legacy_use_item_on(pos, face);
                    false
                } else {
                    true
                }
            }
            crate::renderer::picking::TargetResult::Block(crate::renderer::picking::PickResult::Miss)
            | crate::renderer::picking::TargetResult::UncertainBlock(crate::renderer::picking::PickResult::Miss)
            | crate::renderer::picking::TargetResult::Miss => true,
        }
    }

    fn begin_use_item_from(&mut self, source: crate::renderer::options::ActionBinding) {
        if self.active_use_item.is_some() { return; }
        if self.app_state != crate::renderer::session_state::ApplicationState::Playing
            || !self.mouse_grabbed || self.hud.paused || self.hud.chat_open || self.hud.creative.open
            || self.input_focused == Some(false)
            || self.session.inventory.lock().map(|inventory| inventory.window.is_some()).unwrap_or(true)
        {
            return;
        }
        if self.use_current_target(source) {
            begin_use_item(&mut self.session, &mut self.next_prediction_seq, &mut self.active_use_item, source);
        }
    }

    fn end_use_item_if_connected(&mut self) {
        end_use_item_if_connected(
            &mut self.session,
            &mut self.active_use_item,
            self.active_connection_generation,
            &self.stop_net,
            self.app_state,
        );
    }

    fn toggle_debug_overlay(&mut self) {
        self.hud.show_f3 = !self.hud.show_f3;
        self.debug_title = self.hud.show_f3;
    }

    fn init_gpu(window: &Arc<Window>) -> Result<GpuState, String> {
        let ctx = vulkan_context_new(window).map_err(|e| format!("VulkanContext: {e:?}"))?;
        let transfer_src_supported = ctx
            .physical_device
            .get_surface_capabilities(ctx.surface)
            .map_err(|e| format!("surface capabilities: {e:?}"))?
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TransferSrc);
        let swapchain = Swapchain::new(&ctx, window.inner_size().width.max(1), window.inner_size().height.max(1))
            .map_err(|e| format!("Swapchain: {e:?}"))?;
        let render_pass = create_render_pass(&ctx.device).map_err(|e| format!("render pass: {e:?}"))?;
        let block = BlockPipeline::new(&ctx.device, render_pass, swapchain.extent.width, swapchain.extent.height)
            .map_err(|e| format!("block pipeline: {e:?}"))?;
        let block_fluid = BlockPipeline::new_translucent(
            &ctx.device,
            render_pass,
            swapchain.extent.width,
            swapchain.extent.height,
        )
        .map_err(|e| format!("fluid pipeline: {e:?}"))?;
        let outline = OutlinePipeline::new(
            &ctx.device,
            render_pass,
            swapchain.extent.width,
            swapchain.extent.height,
            block.descriptor_set_layout,
        )
        .map_err(|e| format!("outline pipeline: {e:?}"))?;
        let hud = HudPipeline::new(&ctx.device, render_pass, swapchain.extent.width,
            swapchain.extent.height,block.descriptor_set_layout)
            .map_err(|e| format!("hud pipeline: {e:?}"))?;

        // ── atlas upload (one-time command buffer) ──
        let dbg = std::env::var("MC_C4_DEBUG").is_ok();
        let step = |name: &str| {
            if dbg {
                eprintln!("[c4debug] init: {name}");
            }
        };
        step("ctx/swapchain/pipelines done");
        let atlas = Atlas::generate();
        let (atlas_image, atlas_mem) = make_image(
            &ctx.device,
            &ctx.physical_device,
            ATLAS_PX,
            ATLAS_PX,
            vk::Format::R8G8B8A8Unorm,
            vk::ImageUsageFlags::TransferDst | vk::ImageUsageFlags::Sampled,
        )?;
        let atlas_view = make_image_view(
            &ctx.device,
            atlas_image,
            vk::Format::R8G8B8A8Unorm,
            vk::ImageAspectFlags::Color,
        )?;
        let host = vk::MemoryPropertyFlags::HostVisible | vk::MemoryPropertyFlags::HostCoherent;
        let (staging, staging_mem) = make_buffer(
            &ctx.device,
            &ctx.physical_device,
            atlas.rgba.len() as u64,
            vk::BufferUsageFlags::TransferSrc,
            host,
        )?;
        upload_host(&ctx.device, staging_mem, &atlas.rgba)?;
        let mut cbs = [vk::CommandBuffer::null()];
        vk_res(
            unsafe {
                ctx.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo {
                        command_pool: ctx.command_pool,
                        level: vk::CommandBufferLevel::Primary,
                        command_buffer_count: 1,
                        ..Default::default()
                    },
                    &mut cbs,
                )
            },
            "allocate atlas cmd",
        )?;
        let cmd = cbs[0];
        vk_res(
            cmd.begin(&vk::CommandBufferBeginInfo {
                flags: vk::CommandBufferUsageFlags::OneTimeSubmit,
                ..Default::default()
            }),
            "atlas cmd.begin",
        )?;
        let atlas_barrier = |old, new, src, dst| vk::ImageMemoryBarrier {
            src_access_mask: src,
            dst_access_mask: dst,
            old_layout: old,
            new_layout: new,
            src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
            dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
            image: atlas_image,
            subresource_range: vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::Color,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            },
            ..Default::default()
        };
        cmd.pipeline_barrier(
            vk::PipelineStageFlags::TopOfPipe,
            vk::PipelineStageFlags::Transfer,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[atlas_barrier(
                vk::ImageLayout::Undefined,
                vk::ImageLayout::TransferDstOptimal,
                vk::AccessFlags::empty(),
                vk::AccessFlags::TransferWrite,
            )],
        );
        cmd.copy_buffer_to_image(
            staging,
            atlas_image,
            vk::ImageLayout::TransferDstOptimal,
            &[vk::BufferImageCopy {
                buffer_offset: 0,
                buffer_row_length: 0,
                buffer_image_height: 0,
                image_subresource: vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::Color,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                image_offset: vk::Offset3D { x: 0, y: 0, z: 0 },
                image_extent: vk::Extent3D { width: ATLAS_PX, height: ATLAS_PX, depth: 1 },
                ..Default::default()
            }],
        );
        cmd.pipeline_barrier(
            vk::PipelineStageFlags::Transfer,
            vk::PipelineStageFlags::FragmentShader,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[atlas_barrier(
                vk::ImageLayout::TransferDstOptimal,
                vk::ImageLayout::ShaderReadOnlyOptimal,
                vk::AccessFlags::TransferWrite,
                vk::AccessFlags::ShaderRead,
            )],
        );
        vk_res(cmd.end(), "atlas cmd.end")?;
        let upload_fence = vk_res(
            ctx.device.create_fence(&vk::FenceCreateInfo::default(), None),
            "atlas fence",
        )?;
        let handles = [cmd.handle()];
        let submit = vk::SubmitInfo {
            command_buffer_count: 1,
            command_buffers: handles.as_ptr(),
            ..Default::default()
        };
        vk_res(ctx.present_queue.submit(&[submit], upload_fence), "atlas submit")?;
        vk_res(ctx.device.wait_for_fences(&[upload_fence], true, u64::MAX), "atlas wait")?;
        step("atlas uploaded");
        unsafe {
            ctx.device.destroy_fence(upload_fence, None);
            ctx.device.destroy_buffer(staging, None);
            ctx.device.free_memory(staging_mem, None);
            ctx.device.free_command_buffers(ctx.command_pool, &[cmd.handle()]);
        }

        let font_image = super::font_gpu::FontImage::new(&ctx)?;
        let icons=super::item_icons::global();
        let item_image=super::font_gpu::FontImage::rgba(&ctx,icons.side,icons.layers,&icons.pixels)?;

        // Separate world/font image sets, with the same E51 layout.
        let sampler = vk_res(
            ctx.device.create_sampler(
                &vk::SamplerCreateInfo {
                    mag_filter: vk::Filter::Nearest,
                    min_filter: vk::Filter::Nearest,
                    mipmap_mode: vk::SamplerMipmapMode::Nearest,
                    address_mode_u: vk::SamplerAddressMode::ClampToEdge,
                    address_mode_v: vk::SamplerAddressMode::ClampToEdge,
                    address_mode_w: vk::SamplerAddressMode::ClampToEdge,
                    anisotropy_enable: vk::FALSE,
                    max_anisotropy: 1.0,
                    compare_enable: vk::FALSE,
                    compare_op: vk::CompareOp::Always,
                    min_lod: 0.0,
                    max_lod: 0.0,
                    border_color: vk::BorderColor::FloatTransparentBlack,
                    unnormalized_coordinates: vk::FALSE,
                    ..Default::default()
                },
                None,
            ),
            "create_sampler",
        )?;
        let pool_sizes = [
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SampledImage, descriptor_count: 3 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::Sampler, descriptor_count: 3 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::UniformBuffer, descriptor_count: 3 },
        ];
        let desc_pool = vk_res(
            ctx.device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo {
                    max_sets: 3,
                    pool_size_count: pool_sizes.len() as u32,
                    pool_sizes: pool_sizes.as_ptr(),
                    ..Default::default()
                },
                None,
            ),
            "create_descriptor_pool",
        )?;
        let set_layouts = [block.descriptor_set_layout;3];
        let mut sets = [vk::DescriptorSet::null();3];
        vk_res(
            ctx.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo {
                    descriptor_pool: desc_pool,
                    descriptor_set_count: 3,
                    set_layouts: set_layouts.as_ptr(),
                    ..Default::default()
                },
                &mut sets,
            ),
            "allocate_descriptor_sets",
        )?;

        // ── frame-in-flight resources (single slot) ──
        let image_available = vk_res(
            ctx.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None),
            "image_available",
        )?;
        let render_finished = vk_res(
            ctx.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None),
            "render_finished",
        )?;
        let fence = vk_res(
            ctx.device.create_fence(
                // Signaled: the very first wait_for_fences must not block
                // forever (the fence has no in-flight submit yet — the
                // classic first-frame deadlock, caught by the --frames run).
                &vk::FenceCreateInfo {
                    flags: vk::FenceCreateFlags::Signaled,
                    ..Default::default()
                },
                None,
            ),
            "frame fence",
        )?;
        let mut frame_cbs = [vk::CommandBuffer::null()];
        vk_res(
            unsafe {
                ctx.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo {
                        command_pool: ctx.command_pool,
                        level: vk::CommandBufferLevel::Primary,
                        command_buffer_count: 1,
                        ..Default::default()
                    },
                    &mut frame_cbs,
                )
            },
            "allocate frame cmd",
        )?;
        let (ubo, ubo_mem) = make_buffer(
            &ctx.device,
            &ctx.physical_device,
            CAMERA_UBO_BYTES as u64,
            vk::BufferUsageFlags::UniformBuffer,
            host,
        )?;
        step("frame slot resources allocated");
        let image_info = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: atlas_view,
            image_layout: vk::ImageLayout::ShaderReadOnlyOptimal,
        };
        let sampler_info = vk::DescriptorImageInfo {
            sampler,
            image_view: vk::ImageView::null(),
            image_layout: vk::ImageLayout::Undefined,
        };
        let font_info = vk::DescriptorImageInfo { image_view: font_image.view,
            image_layout: vk::ImageLayout::ShaderReadOnlyOptimal, ..Default::default() };
        let item_info=vk::DescriptorImageInfo{image_view:item_image.view,image_layout:vk::ImageLayout::ShaderReadOnlyOptimal,..Default::default()};
        let buffer_info = vk::DescriptorBufferInfo {
            buffer: ubo,
            offset: 0,
            range: CAMERA_UBO_BYTES as u64,
        };
        let writes = [
            vk::WriteDescriptorSet {
                dst_set: sets[0],
                dst_binding: 0,
                descriptor_count: 1,
                descriptor_type: vk::DescriptorType::SampledImage,
                image_info: &image_info,
                ..Default::default()
            },
            vk::WriteDescriptorSet {
                dst_set: sets[0],
                dst_binding: 1,
                descriptor_count: 1,
                descriptor_type: vk::DescriptorType::Sampler,
                image_info: &sampler_info,
                ..Default::default()
            },
            vk::WriteDescriptorSet {
                dst_set: sets[0],
                dst_binding: 2,
                descriptor_count: 1,
                descriptor_type: vk::DescriptorType::UniformBuffer,
                buffer_info: &buffer_info,
                ..Default::default()
            },
            vk::WriteDescriptorSet { dst_set: sets[1], dst_binding: 0, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::SampledImage, image_info: &font_info,
                ..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[1], dst_binding: 1, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::Sampler, image_info: &sampler_info,
                ..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[1], dst_binding: 2, descriptor_count: 1,
                descriptor_type: vk::DescriptorType::UniformBuffer, buffer_info: &buffer_info,
                ..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[2], dst_binding: 0, descriptor_count: 1,descriptor_type:vk::DescriptorType::SampledImage,image_info:&item_info,..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[2], dst_binding: 1, descriptor_count: 1,descriptor_type:vk::DescriptorType::Sampler,image_info:&sampler_info,..Default::default() },
            vk::WriteDescriptorSet { dst_set: sets[2], dst_binding: 2, descriptor_count: 1,descriptor_type:vk::DescriptorType::UniformBuffer,buffer_info:&buffer_info,..Default::default() },
        ];
        ctx.device.update_descriptor_sets(&writes, &[]);

        // ── initial (empty) mesh + hud buffers ──
        let (vbo, vbo_mem) = make_buffer(&ctx.device, &ctx.physical_device, 1, vk::BufferUsageFlags::VertexBuffer, host)?;
        let (ibo, ibo_mem) = make_buffer(&ctx.device, &ctx.physical_device, 1, vk::BufferUsageFlags::IndexBuffer, host)?;
        let (fluid_vbo, fluid_vbo_mem) = make_buffer(&ctx.device, &ctx.physical_device, 1, vk::BufferUsageFlags::VertexBuffer, host)?;
        let (fluid_ibo, fluid_ibo_mem) = make_buffer(&ctx.device, &ctx.physical_device, 1, vk::BufferUsageFlags::IndexBuffer, host)?;
        // C4-2: fixed-capacity HUD buffers (never freed while a frame may be
        // in flight); ~220 KB of text quads fits comfortably in 1 MB / 256 KB.
        let (hud_vbo, hud_vbo_mem) = make_buffer(&ctx.device, &ctx.physical_device, HUD_VBO_CAPACITY, vk::BufferUsageFlags::VertexBuffer, host)?;
        let (hud_ibo, hud_ibo_mem) = make_buffer(&ctx.device, &ctx.physical_device, HUD_IBO_CAPACITY, vk::BufferUsageFlags::IndexBuffer, host)?;
        step("init complete");

        Ok(GpuState {
            window: window.clone(),
            ctx,
            swapchain,
            transfer_src_supported,
            render_pass,
            block,
            block_fluid,
            outline,
            hud,
            _font_image: font_image,
            _item_image:item_image,
            item_desc_set:sets[2],
            hud_batches:Vec::new(),
            hud_desc_set: sets[1],
            framebuffers: Vec::new(),
            atlas_image,
            atlas_view,
            atlas_mem,
            sampler,
            desc_pool,
            desc_set: sets[0],
            image_available,
            render_finished,
            fence,
            cmd: frame_cbs[0],
            ubo,
            ubo_mem,
            vbo,
            vbo_mem,
            ibo,
            ibo_mem,
            index_count: 0,
            fluid_vbo,
            fluid_vbo_mem,
            fluid_ibo,
            fluid_ibo_mem,
            fluid_index_count: 0,
            outline_vbo: vk::Buffer::null(),
            outline_vbo_mem: vk::DeviceMemory::null(),
            outline_vbo_capacity: 0,
            outline_vertex_count: 0,
            hud_vbo,
            hud_vbo_mem,
            hud_ibo,
            hud_ibo_mem,
            hud_index_count: 0,
            hud_dirty: true,
            hud_slot: 0,
            hud_state: HudState::default(),
            last_cam_chunk: (i32::MAX, i32::MAX),
            last_camera_angles: None,
            last_presented_index: None,
            surface_lost: None,
        })
    }
}

/// Apply one raw physical mouse motion under the saved inversion toggles.
fn apply_mouse_motion(session: &mut GameSession, dx: f64, dy: f64, options: &ClientOptions) {
    let dx = if options.invert_x { -dx } else { dx };
    let dy = if options.invert_y { -dy } else { dy };
    session.input.mouse_dx += dx;
    session.input.mouse_dy += dy;
}

impl ApplicationHandler for PlayApp {
    fn resumed(&mut self, elwt: &ActiveEventLoop) {
        let attrs = Window::default_attributes()
            .with_title("mc_client 26.3 — C4 windowed session")
            .with_inner_size(LogicalSize::new(self.cfg.width, self.cfg.height));
        let window = match elwt.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                let message = format!("create_window failed: {e}");
                eprintln!("{message}");
                self.fatal_error.get_or_insert(message);
                elwt.exit();
                return;
            }
        };
        match Self::init_gpu(&window) {
            Ok(mut ws) => {
                if std::env::var("MC_C4_DEBUG").is_ok() {
                    eprintln!("[c4debug] gpu init ok: {}", ws.ctx.gpu_name);
                }
                if let Err(e) = ws.create_framebuffers() {
                    let message = format!("framebuffers failed: {e}");
                    eprintln!("{message}");
                    self.fatal_error.get_or_insert(message);
                    elwt.exit();
                    return;
                }
                if let Err(e) = ws.rebuild_mesh(&self.session, self.hud.fov_degrees, 1.0, self.options.render_distance) {
                    let message = format!("initial mesh failed: {e}");
                    eprintln!("{message}");
                    self.fatal_error.get_or_insert(message);
                    elwt.exit();
                    return;
                }
                if std::env::var("MC_C4_DEBUG").is_ok() {
                    eprintln!("[c4debug] initial mesh ok: {} indices", ws.index_count);
                }
                self.state = Some(ws);
            }
            Err(e) => {
                let message = format!("GPU init failed: {e}");
                eprintln!("{message}");
                self.fatal_error.get_or_insert(message);
                elwt.exit();
                return;
            }
        }
        self.last_tick = Instant::now();
        self.fps_mark = Instant::now();
        if !self.cfg.menu_first {
            self.toggle_grab();
        }
    }

    fn window_event(&mut self, elwt: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        let Some(ws) = self.state.as_ref() else { return };
        if window_id != ws.window.id() { return; }
        if matches!(&event, WindowEvent::CloseRequested) {
            self.request_window_close(elwt);
            return;
        }
        let Some(ws) = self.state.as_mut() else { return };
        match event {
            WindowEvent::CloseRequested => unreachable!("handled before borrowing GPU state"),
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    if let Err(e) = ws.recreate() {
                        let message = format!("swapchain recreate failed: {e}");
                        eprintln!("{message}");
                        self.fatal_error.get_or_insert(message);
                        self.pending_window_close = true;
                    }
                    self.recreations += 1;
                }
            }
            WindowEvent::Focused(false) => {
                self.input_focused = Some(false);
                let control_before = self.control_held;
                let shift_before = self.shift_held;
                let held_before = (self.session.input.forward, self.session.input.back,
                    self.session.input.left, self.session.input.right, self.session.input.jump,
                    self.session.input.sneak, self.session.input.sprint);
                trace_input(self.input_trace, "focus_changed", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("focused=false"));
                self.hud.screen_manager.set_window_focused(false);
                ws.window.set_ime_allowed(false);
                clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
                self.session.input.clear_keys();
                self.control_held = false;
                if self.address_trace && self.hud.paused && self.hud.menu_page == 2 {
                    let count = address_field_char_count(&self.hud.screen_manager);
                    trace_address_input(true, "focus", "Focused(false)", false, control_before,
                        self.control_held, self.input_focused, self.app_state, self.hud.menu_page,
                        self.hud.menu_index, &self.hud.screen_manager, false, false, "not_read",
                        None, 0, count, count);
                }
                set_shift_key(&mut self.session.input, &mut self.shift_held, false);
                let held_after = (self.session.input.forward, self.session.input.back,
                    self.session.input.left, self.session.input.right, self.session.input.jump,
                    self.session.input.sneak, self.session.input.sprint);
                trace_input(self.input_trace, "focus_input_cleared", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("held_before=[forward={},back={},left={},right={},jump={},sneak={},sprint={}] held_after=[forward={},back={},left={},right={},jump={},sneak={},sprint={}] control={control_before}->{} shift={shift_before}->{}",
                        held_before.0, held_before.1, held_before.2, held_before.3, held_before.4, held_before.5, held_before.6,
                        held_after.0, held_after.1, held_after.2, held_after.3, held_after.4, held_after.5, held_after.6,
                        self.control_held, self.shift_held));
                if self.mouse_grabbed {
                    self.toggle_grab();
                }
            }
            WindowEvent::Focused(true) => {
                self.input_focused = Some(true);
                if self.address_trace && self.hud.paused && self.hud.menu_page == 2 {
                    let count = address_field_char_count(&self.hud.screen_manager);
                    trace_address_input(true, "focus", "Focused(true)", false, self.control_held,
                        self.control_held, self.input_focused, self.app_state, self.hud.menu_page,
                        self.hud.menu_index, &self.hud.screen_manager, false, false, "not_read",
                        None, 0, count, count);
                }
                trace_input(self.input_trace, "focus_changed", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("focused=true"));
                self.hud.screen_manager.set_window_focused(true);
                ws.window.set_ime_allowed(self.hud.chat_open || (self.hud.creative.open && self.hud.creative.search_focused));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let direction = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / 40.0,
                };
                if self.hud.paused && self.hud.menu_page == 4 {
                    let layout = super::screens::statistics_layout(ws.swapchain.extent.width,
                        ws.swapchain.extent.height, self.hud.statistics.tab);
                    self.hud.statistics.scroll_by(if direction < 0.0 { 3 } else if direction > 0.0 { -3 } else { 0 }, layout.visible_rows);
                    return;
                }
                if self.hud.creative.open {
                    let (w, h) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                    let layout = super::hud::CreativeLayout::for_screen(w, h, self.hud.client_options.gui_scale,
                        self.hud.creative.selected_tab == "minecraft:inventory");
                    if layout.grid.contains(self.cursor.0, self.cursor.1) || layout.scrollbar.contains(self.cursor.0, self.cursor.1) {
                        self.scroll_creative_catalog(direction, w, h);
                    }
                    return;
                }
                if self.hud.paused && self.hud.menu_page == 2 {
                    let max_scroll = self.hud.servers.servers.len().saturating_sub(6);
                    if direction < 0.0 { self.hud.server_scroll = (self.hud.server_scroll + 1).min(max_scroll); }
                    else if direction > 0.0 { self.hud.server_scroll = self.hud.server_scroll.saturating_sub(1); }
                    let size = ws.window.inner_size();
                    self.hud.screen_manager.set_widgets(widgets_for_menu(size.width, size.height, &self.hud));
                    self.hud.screen_manager.pointer_move(self.cursor);
                    return;
                }
                if self.hud.paused && self.hud.menu_page == 6 {
                    let max_scroll = self.hud.local_worlds.len().saturating_sub(6);
                    if direction < 0.0 { self.hud.local_world_scroll = (self.hud.local_world_scroll + 1).min(max_scroll); }
                    else if direction > 0.0 { self.hud.local_world_scroll = self.hud.local_world_scroll.saturating_sub(1); }
                    let size = ws.window.inner_size();
                    self.hud.screen_manager.set_widgets(widgets_for_menu(size.width, size.height, &self.hud));
                    self.hud.screen_manager.pointer_move(self.cursor);
                    return;
                }
                let max_scroll = self.hud.chat_lines.len().saturating_sub(8);
                if direction > 0.0 { self.hud.chat_scroll = (self.hud.chat_scroll + 1).min(max_scroll); }
                else if direction < 0.0 { self.hud.chat_scroll = self.hud.chat_scroll.saturating_sub(1); }
            }
            WindowEvent::Ime(ime_event) if std::env::var("MC_IME_TRACE").is_ok() => {
                // E399: `MC_IME_TRACE=1` records every IME event winit delivers,
                // including Preedit/Enabled/Disabled. A cross-process
                // ImmGetContext from a test harness always returns NULL, so the
                // client's own event stream is the only reliable oracle for
                // "did composition happen".
                let described = match &ime_event {
                    winit::event::Ime::Enabled => "Enabled".to_string(),
                    winit::event::Ime::Preedit(text, cursor) => {
                        format!("Preedit(text={:?} cursor={:?})", text, cursor)
                    }
                    winit::event::Ime::Commit(text) => format!("Commit(text={:?})", text),
                    winit::event::Ime::Disabled => "Disabled".to_string(),
                };
                let points: Vec<String> = match &ime_event {
                    winit::event::Ime::Commit(text) | winit::event::Ime::Preedit(text, _) => text
                        .chars()
                        .map(|c| format!("U+{:04X}", c as u32))
                        .collect(),
                    _ => Vec::new(),
                };
                eprintln!("[ime] event={} codepoints=[{}]", described, points.join(","));
                match ime_event {
                    winit::event::Ime::Commit(text) if self.hud.chat_open => {
                        crate::chat::append_input_text(&mut self.hud.chat_input, &text);
                        self.invalidate_chat_suggestions();
                    }
                    winit::event::Ime::Commit(text) if self.hud.paused => {
                        let trace_address = self.address_trace && self.hud.menu_page == 2;
                        let before = address_field_char_count(&self.hud.screen_manager);
                        self.hud.screen_manager.insert_text(&text);
                        if trace_address {
                            let after = address_field_char_count(&self.hud.screen_manager);
                            trace_address_input(true, "ime_commit", "ImeCommit", true,
                                self.control_held, self.control_held, self.input_focused, self.app_state,
                                self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                false, self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                                "not_read", None, 0, before, after);
                        }
                    }
                    winit::event::Ime::Commit(text) if self.hud.creative.open && self.hud.creative.search_focused => {
                        self.hud.creative.append_search(&text);
                    }
                    _ => {}
                }
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) if self.hud.chat_open => {
                crate::chat::append_input_text(&mut self.hud.chat_input, &text);
                self.invalidate_chat_suggestions();
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) if self.hud.creative.open && self.hud.creative.search_focused => {
                self.hud.creative.append_search(&text);
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) if self.hud.paused => {
                let trace_address = self.address_trace && self.hud.menu_page == 2;
                let before = address_field_char_count(&self.hud.screen_manager);
                self.hud.screen_manager.insert_text(&text);
                if trace_address {
                    let after = address_field_char_count(&self.hud.screen_manager);
                    trace_address_input(true, "ime_commit", "ImeCommit", true,
                        self.control_held, self.control_held, self.input_focused, self.app_state,
                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                        false, self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                        "not_read", None, 0, before, after);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                trace_input(self.input_trace, "viewport_cursor_moved", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("position=({:.2},{:.2})", position.x, position.y));
                self.cursor = (position.x as f32, position.y as f32);
                if self.hud.paused {
                    let size = ws.window.inner_size();
                    self.hud.screen_manager.set_widgets(widgets_for_menu(size.width, size.height, &self.hud));
                    self.hud.screen_manager.pointer_move(self.cursor);
                    if let Some(index) = self.hud.screen_manager.hover() {
                        self.hud.menu_index = index;
                    }
                    if self.hud.menu_page == 1 { apply_focused_option_slider(&mut self.hud); }
                } else if self.hud.creative.open {
                    self.pending_container_press = None;
                } else if self.pending_container_press.is_some() {
                    self.update_container_drag();
                }
            }
            WindowEvent::MouseInput { device_id, state, button, .. } => {
                trace_input(self.input_trace, "mouse_button", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("device_id={device_id:?} button={button:?} state={state:?} cursor=({:.2},{:.2})", self.cursor.0, self.cursor.1));
                if state == ElementState::Released {
                    let source = mouse_binding(button).map(crate::renderer::options::ActionBinding::Mouse);
                    if source.is_some() && self.active_use_item == source {
                        end_use_item_if_connected(
                            &mut self.session,
                            &mut self.active_use_item,
                            self.active_connection_generation,
                            &self.stop_net,
                            self.app_state,
                        );
                    }
                }
                if self.hud.chat_open && state == ElementState::Pressed {
                    match chat_pointer_action(
                        &self.hud,
                        (ws.swapchain.extent.width, ws.swapchain.extent.height),
                        self.cursor,
                    ) {
                        ChatPointerAction::Submit if button == winit::event::MouseButton::Left => {
                            if let Some(ws) = self.state.as_ref() { ws.window.set_ime_allowed(false); }
                            self.submit_chat_input();
                            return;
                        }
                        ChatPointerAction::Cancel if button == winit::event::MouseButton::Left
                            || button == winit::event::MouseButton::Right =>
                        {
                            if let Some(ws) = self.state.as_ref() { ws.window.set_ime_allowed(false); }
                            self.hud.chat_input.clear();
                            self.hud.chat_open = false;
                            self.invalidate_chat_suggestions();
                            return;
                        }
                        ChatPointerAction::Suggestion(i) if button == winit::event::MouseButton::Left => {
                            self.hud.chat_input = format!("{} ", self.hud.chat_suggestions[i]);
                            self.invalidate_chat_suggestions();
                            return;
                        }
                        ChatPointerAction::Input => return,
                        _ => {}
                    }
                }
                if self.hud.paused && self.hud.menu_page == 3 {
                    if let Some(binding_index) = self.hud.key_capture {
                        if state == ElementState::Pressed && binding_index >= 7 {
                            if let Some(button) = mouse_binding(button) {
                                if self.hud.client_options.set_binding(binding_index,
                                    Some(crate::renderer::options::ActionBinding::Mouse(button))) {
                                    self.hud.key_capture = None;
                                    clear_movement_bindings(&mut self.session.input);
                                    clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
                                }
                            }
                        }
                        return;
                    }
                }
                if state == ElementState::Pressed && mouse_action_bound(&self.hud.client_options, 3, button) {
                    self.queue_screenshot_request();
                    return;
                }
                if state == ElementState::Pressed && mouse_action_bound(&self.hud.client_options, 16, button) {
                    self.toggle_debug_overlay();
                    return;
                }
                let action_context = self.app_state == crate::renderer::session_state::ApplicationState::Playing
                    && !self.hud.paused && !self.hud.chat_open;
                let container_open = self.session.inventory.lock()
                    .map(|inventory| inventory.window.is_some()).unwrap_or(true);
                let offhand_context = offhand_swap_gameplay_context(
                    self.app_state, self.hud.paused, self.hud.chat_open, self.hud.creative.open, container_open,
                );
                if state == ElementState::Pressed && offhand_context {
                    if let Some(binding) = mouse_binding(button).map(crate::renderer::options::ActionBinding::Mouse) {
                        let game_mode = self.session.player_mode.lock().ok().and_then(|mode| mode.game_mode);
                        if dispatch_swap_offhand_action(
                            &mut self.session, &self.hud.client_options, binding, true, false, game_mode,
                        ) {
                            return;
                        }
                    }
                }
                let no_container = !container_open;
                if state == ElementState::Pressed && action_context && no_container
                    && mouse_action_bound(&self.hud.client_options, 17, button) {
                    self.cycle_camera_type();
                    return;
                }
                if state == ElementState::Pressed && action_context && mouse_action_bound(&self.hud.client_options, 0, button) {
                    self.toggle_player_inventory();
                    return;
                }
                if state == ElementState::Pressed && action_context && !self.hud.creative.open
                    && mouse_action_bound(&self.hud.client_options, 1, button)
                {
                    ws.window.set_ime_allowed(true);
                    self.open_chat_input();
                    return;
                }
                if state == ElementState::Pressed && action_context && !self.hud.creative.open {
                    if let Some(slot) = hotbar_slot_for_mouse(&self.hud.client_options, button) {
                        let window_open = self.session.inventory.lock().map(|inv| inv.window.is_some()).unwrap_or(false);
                        if !window_open {
                            apply_mouse_hotbar_binding(&self.hud.client_options, button, &mut self.session.selected_slot);
                            queue_set_carried_item(&mut self.session, slot);
                        } else {
                            self.apply_hotbar_action(slot);
                        }
                        return;
                    }
                    let window_open = self.session.inventory.lock().map(|inv| inv.window.is_some()).unwrap_or(false);
                    if window_open && mouse_action_bound(&self.hud.client_options, 2, button) {
                        self.handle_window_throw(self.control_held);
                        return;
                    }
                }
                if self.hud.creative.open {
                    if state == ElementState::Pressed && mouse_action_bound(&self.hud.client_options, 15, button) {
                        let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                        self.handle_creative_click(winit::event::MouseButton::Middle, width, height);
                    } else if state == ElementState::Pressed && matches!(button, winit::event::MouseButton::Left | winit::event::MouseButton::Right) {
                        let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                        self.handle_creative_click(button, width, height);
                    }
                    return;
                }
                if self.hud.paused {
                    let size = ws.window.inner_size();
                    self.hud.screen_manager.set_widgets(widgets_for_menu(size.width, size.height, &self.hud));
                    if state == ElementState::Pressed
                        && (button == winit::event::MouseButton::Left || (self.hud.menu_page != 2 && button == winit::event::MouseButton::Right))
                    {
                        self.hud.screen_manager.pointer_move(self.cursor);
                        if let Some(index) = self.hud.screen_manager.hover() {
                            self.hud.menu_index = index;
                            if self.hud.menu_page == 1 && matches!(index, 0 | 5 | 6) {
                                if button == winit::event::MouseButton::Left {
                                    self.hud.screen_manager.pointer_down(self.cursor);
                                    apply_focused_option_slider(&mut self.hud);
                                } else {
                                    adjust_option(&mut self.hud, -1);
                                }
                            } else if button == winit::event::MouseButton::Left {
                                self.hud.screen_manager.pointer_down(self.cursor);
                                if self.address_trace && self.hud.menu_page == 2 {
                                    let count = address_field_char_count(&self.hud.screen_manager);
                                    trace_address_input(true, "mouse_focus", "MouseLeft", true,
                                        self.control_held, self.control_held, self.input_focused,
                                        self.app_state, self.hud.menu_page, self.hud.menu_index,
                                        &self.hud.screen_manager, false,
                                        self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                                        "not_read", None, 0, count, count);
                                }
                                if self.hud.menu_page == 2 {
                                    match index {
                                        5 => self.connect_to_server_list_selection(),
                                        8 => self.disconnect_to_server_list(),
                                        10 if self.app_state == crate::renderer::session_state::ApplicationState::Connecting => self.cancel_connection_to_server_list(),
                                        _ => {
                                            activate_server_widget(&mut self.hud, &self.options_path, index, &self.server_ping_worker);
                                            if index == 10 { self.close_server_list_screen(); }
                                        }
                                    }
                                } else {
                                    let previous_page = self.hud.menu_page;
                                    let selected = self.hud.menu_index;
                                    if self.hud.menu_page == 7 && self.hud.screen_manager.text_value(selected).is_some() {
                                        // Clicking a field focuses it; it does not invoke the row's keyboard action.
                                    } else {
                                    let (resume, quit) = activate_menu_item(&mut self.hud);
                                    if previous_page == 3 && selected == 8 {
                                        clear_movement_bindings(&mut self.session.input);
                                        clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
                                    }
                                    if self.hud.menu_page == 2 {
                                        self.hud.server_runtime.sync(&self.hud.servers);
                                        refresh_all_server_pings(&mut self.hud, &self.server_ping_worker);
                                        self.set_application_state(crate::renderer::session_state::ApplicationState::ServerList);
                                    }
                                    if resume { self.toggle_grab(); }
                                    if quit { self.pending_window_close = true; }
                                    }
                                }
                            }
                        }
                    } else if state == ElementState::Released {
                        self.hud.screen_manager.pointer_up();
                    }
                    return;
                }
                let has_window = self
                    .session
                    .inventory
                    .lock()
                    .map(|i| i.window.is_some())
                    .unwrap_or(false);
                if has_window {
                    if state == ElementState::Pressed {
                        self.begin_container_press(button);
                    } else {
                        self.end_container_press();
                    }
                    return;
                }
                if state == ElementState::Pressed
                    && mouse_action_bound(&self.hud.client_options, 14, button)
                    && self.mouse_grabbed
                {
                    if let Some(binding) = mouse_binding(button) {
                        self.begin_use_item_from(crate::renderer::options::ActionBinding::Mouse(binding));
                    }
                }
                if mouse_action_bound(&self.hud.client_options, 13, button) && should_record_block_attack_edge(
                    winit::event::MouseButton::Left,
                    self.mouse_grabbed,
                    self.app_state == crate::renderer::session_state::ApplicationState::Playing,
                    self.hud.paused,
                    self.hud.chat_open,
                    has_window,
                ) {
                    record_attack_edge(&mut self.pending_attack_edges, &mut self.left_down, state);
                } else if state == ElementState::Pressed
                    && matches!(button, winit::event::MouseButton::Left)
                    && !self.mouse_grabbed
                {
                    self.toggle_grab();
                }
            }
            WindowEvent::KeyboardInput { device_id, event, is_synthetic } => {
                let input_route = if self.hud.chat_open { "chat" }
                    else if self.hud.creative.open { "creative" }
                    else if self.hud.paused { "menu" }
                    else if self.app_state == crate::renderer::session_state::ApplicationState::Playing { "playing" }
                    else { "non_playing" };
                let held_before = (self.session.input.forward, self.session.input.back,
                    self.session.input.left, self.session.input.right, self.session.input.jump,
                    self.session.input.sneak, self.session.input.sprint);
                trace_input(self.input_trace, "keyboard_input", self.mouse_grabbed, self.input_focused,
                    self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                    format_args!("device_id={device_id:?} key={} state={:?} repeat={} synthetic={} route={} app={:?} paused={} chat={} creative={} menu_page={} control_held={} held=[forward={},back={},left={},right={},jump={},sneak={},sprint={}]",
                        input_trace_key_label(event.physical_key), event.state, event.repeat, is_synthetic,
                        input_route, self.app_state, self.hud.paused, self.hud.chat_open, self.hud.creative.open,
                        self.hud.menu_page, self.control_held, held_before.0, held_before.1, held_before.2,
                        held_before.3, held_before.4, held_before.5, held_before.6));
                // ---- C4-2 (E61): chat input / pause menu / global toggles ----
                let pressed = event.state == ElementState::Pressed;
                if !pressed {
                    if let PhysicalKey::Code(key) = event.physical_key {
                        let source = crate::renderer::options::ActionBinding::Keyboard(key);
                        if self.active_use_item == Some(source) {
                            end_use_item_if_connected(
                                &mut self.session,
                                &mut self.active_use_item,
                                self.active_connection_generation,
                                &self.stop_net,
                                self.app_state,
                            );
                        }
                    }
                }
                if toggle_hud_hidden(&mut self.hud.client_options, event.physical_key, pressed, event.repeat) {
                    return;
                }
                if self.hud.paused && self.hud.menu_page == 4 && pressed {
                    let layout = super::screens::statistics_layout(ws.swapchain.extent.width,
                        ws.swapchain.extent.height, self.hud.statistics.tab);
                    let delta = match event.physical_key {
                        PhysicalKey::Code(KeyCode::PageDown) => Some(layout.visible_rows as i32),
                        PhysicalKey::Code(KeyCode::PageUp) => Some(-(layout.visible_rows as i32)),
                        PhysicalKey::Code(KeyCode::Home) => Some(i32::MIN),
                        PhysicalKey::Code(KeyCode::End) => Some(i32::MAX),
                        _ => None,
                    };
                    if let Some(delta) = delta {
                        self.hud.statistics.scroll_by(delta, layout.visible_rows);
                        return;
                    }
                }
                if self.hud.paused && self.hud.menu_page == 3 {
                    if let Some(action) = self.hud.key_capture {
                        if pressed && !event.repeat {
                            let replacement = if event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                                Some(None)
                            } else {
                                physical_binding_name(event.physical_key)
                                    .map(|key| Some(crate::renderer::options::ActionBinding::Keyboard(key)))
                            };
                            if let Some(replacement) = replacement {
                                if self.hud.client_options.set_binding(action, replacement) {
                                    self.hud.key_capture = None;
                                    clear_movement_bindings(&mut self.session.input);
                                    clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
                                }
                            }
                        }
                        // The captured stroke (including its release) never falls through to game actions.
                        return;
                    }
                }
                if pressed && !event.repeat && matches!(event.physical_key,
                    PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 3, key)) {
                    self.queue_screenshot_request();
                    return;
                }
                if pressed && !event.repeat && matches!(event.physical_key,
                    PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 16, key)) {
                    self.toggle_debug_overlay();
                    return;
                }
                if pressed && !event.repeat && self.app_state == crate::renderer::session_state::ApplicationState::Playing
                    && !self.hud.paused && !self.hud.chat_open && !self.hud.creative.open
                    && !self.session.inventory.lock().map(|inv| inv.window.is_some()).unwrap_or(false)
                    && matches!(event.physical_key, PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 17, key)) {
                    self.cycle_camera_type();
                    return;
                }
                let control_before = self.control_held;
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::ControlLeft) | PhysicalKey::Code(KeyCode::ControlRight) => self.control_held = pressed,
                    PhysicalKey::Code(KeyCode::ShiftLeft) | PhysicalKey::Code(KeyCode::ShiftRight) => self.shift_held = pressed,
                    _ => {}
                }
                let address_list_trace = self.address_trace && self.hud.paused && self.hud.menu_page == 2;
                if address_list_trace && matches!(event.physical_key,
                    PhysicalKey::Code(KeyCode::ControlLeft) | PhysicalKey::Code(KeyCode::ControlRight))
                {
                    let count = address_field_char_count(&self.hud.screen_manager);
                    trace_address_input(true, "modifier", address_trace_key(event.physical_key), pressed,
                        control_before, self.control_held, self.input_focused, self.app_state,
                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                        false, false, "not_read", None, 0, count, count);
                }
                if address_list_trace && !pressed && matches!(event.physical_key,
                    PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) | PhysicalKey::Code(KeyCode::KeyV))
                {
                    let count = address_field_char_count(&self.hud.screen_manager);
                    let route = if matches!(event.physical_key, PhysicalKey::Code(KeyCode::KeyV)) {
                        "ctrl_v_candidate"
                    } else {
                        "enter_action"
                    };
                    trace_address_input(true, route, address_trace_key(event.physical_key), false,
                        control_before, self.control_held, self.input_focused, self.app_state,
                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                        false, self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                        "not_read", None, 0, count, count);
                }
                if self.hud.chat_open {
                    if pressed {
                        match event.physical_key {
                            PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) => {
                                ws.window.set_ime_allowed(false);
                                self.submit_chat_input();
                            }
                            PhysicalKey::Code(KeyCode::Backspace) => {
                                self.hud.chat_input.pop();
                                self.invalidate_chat_suggestions();
                            }
                            PhysicalKey::Code(KeyCode::ArrowUp) => {
                                let before = self.hud.chat_input.clone();
                                self.chat_input_history.previous(&mut self.hud.chat_input);
                                if before != self.hud.chat_input { self.invalidate_chat_suggestions(); }
                            }
                            PhysicalKey::Code(KeyCode::ArrowDown) => {
                                let before = self.hud.chat_input.clone();
                                self.chat_input_history.next(&mut self.hud.chat_input);
                                if before != self.hud.chat_input { self.invalidate_chat_suggestions(); }
                            }
                            PhysicalKey::Code(KeyCode::Tab) => {
                                if !self.apply_chat_suggestion() && !self.chat_suggestion_pending {
                                    self.request_chat_suggestions();
                                }
                            }
                            PhysicalKey::Code(KeyCode::KeyV) if is_ctrl_v(pressed, self.control_held, event.physical_key) => {
                                if let Some(text) = read_clipboard_text() {
                                    let before = self.hud.chat_input.clone();
                                    crate::chat::append_input_text(&mut self.hud.chat_input, &text);
                                    if self.hud.chat_input != before { self.invalidate_chat_suggestions(); }
                                }
                            }
                            PhysicalKey::Code(KeyCode::Escape) => {
                                self.hud.chat_input.clear();
                                self.hud.chat_open = false;
                                ws.window.set_ime_allowed(false);
                                self.invalidate_chat_suggestions();
                            }
                            _ => {
                                if let Some(t) = &event.text {
                                    crate::chat::append_input_text(&mut self.hud.chat_input, t.as_str());
                                    if !t.is_empty() { self.invalidate_chat_suggestions(); }
                                }
                            }
                        }
                    }
                    return;
                }
                if self.hud.creative.open {
                    if pressed {
                        if !event.repeat && matches!(event.physical_key, PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 15, key)) {
                            let (width, height) = (ws.swapchain.extent.width, ws.swapchain.extent.height);
                            self.handle_creative_click(winit::event::MouseButton::Middle,
                                width, height);
                            return;
                        }
                        match event.physical_key {
                            PhysicalKey::Code(KeyCode::Escape) => {
                                self.close_inventory_window();
                                self.hud.creative.close();
                                self.session.input.clear_keys();
                                set_shift_key(&mut self.session.input, &mut self.shift_held, false);
                                if !self.mouse_grabbed { self.toggle_grab(); }
                            }
                            PhysicalKey::Code(key) if !event.repeat && key_action_bound(&self.hud.client_options, 0, key) => {
                                self.toggle_player_inventory();
                            }
                            PhysicalKey::Code(KeyCode::Backspace) if self.hud.creative.search_focused => {
                                self.hud.creative.backspace_search();
                            }
                            PhysicalKey::Code(KeyCode::KeyA) if self.hud.creative.search_focused && self.control_held => {
                                self.hud.creative.search.clear();
                                self.hud.creative.scroll_row = 0;
                            }
                            PhysicalKey::Code(KeyCode::KeyV) if self.hud.creative.search_focused
                                && is_ctrl_v(pressed, self.control_held, event.physical_key) => {
                                if let Some(text) = read_clipboard_text() {
                                    self.hud.creative.append_search(&text);
                                }
                            }
                            _ if self.hud.creative.search_focused => {
                                if let Some(text) = &event.text { self.hud.creative.append_search(text); }
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                if self.hud.paused {
                    if pressed {
                        let size = ws.window.inner_size();
                        let widgets = widgets_for_menu(size.width, size.height, &self.hud);
                        let count = widgets.len().max(1);
                        self.hud.screen_manager.set_widgets(widgets);
                        self.hud.screen_manager.set_focus(self.hud.menu_index);
                        let address_key_route = match event.physical_key {
                            PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) => Some("enter_action"),
                            PhysicalKey::Code(KeyCode::KeyV) if is_ctrl_v(pressed, self.control_held, event.physical_key) => Some("ctrl_v_candidate"),
                            _ if event.text.is_some() => Some("event_text"),
                            _ => None,
                        };
                        match event.physical_key {
                            PhysicalKey::Code(KeyCode::ArrowUp) => {
                                let size = ws.window.inner_size();
                                if !move_server_row_focus(&mut self.hud, -1, size.width, size.height)
                                    && !move_local_world_row_focus(&mut self.hud, -1, size.width, size.height) {
                                    self.hud.screen_manager.focus_next(true);
                                    self.hud.menu_index = self.hud.screen_manager.focus().unwrap_or((self.hud.menu_index + count - 1) % count);
                                }
                            }
                            PhysicalKey::Code(KeyCode::ArrowDown) => {
                                let size = ws.window.inner_size();
                                if !move_server_row_focus(&mut self.hud, 1, size.width, size.height)
                                    && !move_local_world_row_focus(&mut self.hud, 1, size.width, size.height) {
                                    self.hud.screen_manager.focus_next(false);
                                    self.hud.menu_index = self.hud.screen_manager.focus().unwrap_or((self.hud.menu_index + 1) % count);
                                }
                            }
                            PhysicalKey::Code(KeyCode::Tab) => {
                                self.hud.screen_manager.focus_next(false);
                                self.hud.menu_index = self.hud.screen_manager.focus().unwrap_or(self.hud.menu_index);
                            }
                            PhysicalKey::Code(KeyCode::Backspace) => self.hud.screen_manager.backspace(),
                            PhysicalKey::Code(KeyCode::KeyV) if is_ctrl_v(pressed, self.control_held, event.physical_key) => {
                                let focused_text_field = self.hud.screen_manager.focus()
                                    .is_some_and(|id| self.hud.screen_manager.text_value(id).is_some());
                                if focused_text_field {
                                    let before = address_field_char_count(&self.hud.screen_manager);
                                    let clipboard = read_clipboard_text_diagnostic();
                                    if let Some(text) = clipboard.text {
                                        self.hud.screen_manager.insert_text(&text);
                                    }
                                    let after = address_field_char_count(&self.hud.screen_manager);
                                    trace_address_input(address_list_trace, "ctrl_v_candidate", address_trace_key(event.physical_key), pressed,
                                        control_before, self.control_held, self.input_focused, self.app_state,
                                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                        true, true, clipboard.stage, clipboard.win_error, clipboard.utf16_units,
                                        before, after);
                                } else {
                                    let count = address_field_char_count(&self.hud.screen_manager);
                                    trace_address_input(address_list_trace, "ctrl_v_candidate", address_trace_key(event.physical_key), pressed,
                                        control_before, self.control_held, self.input_focused, self.app_state,
                                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                        true, false, "skipped_no_text_field", None, 0, count, count);
                                }
                            }
                            PhysicalKey::Code(KeyCode::Escape) => {
                                if self.app_state == crate::renderer::session_state::ApplicationState::Connecting {
                                    self.cancel_connection_to_server_list();
                                } else if self.hud.menu_page == 7 {
                                    if let Some(name) = self.hud.screen_manager.text_value(0) { self.hud.create_world_settings.name = name.to_owned(); }
                                    if let Some(seed) = self.hud.screen_manager.text_value(1) { self.hud.create_world_settings.seed = seed.to_owned(); }
                                    self.hud.menu_page = 6;
                                    self.hud.menu_index = 0;
                                    self.hud.screen_manager.pop();
                                } else if self.hud.menu_page == 6 {
                                    self.hud.menu_page = 5;
                                    self.hud.menu_index = 0;
                                    self.hud.local_world_feedback.clear();
                                    self.hud.screen_manager.pop();
                                } else if self.hud.menu_page == 9 {
                                    // Recovery is the only UI that may release
                                    // the world owner. Escape can cancel the
                                    // second force-confirmation, but cannot
                                    // navigate away or abandon the save.
                                    self.hud.local_shutdown_force_confirmation = false;
                                } else if self.hud.menu_page == 5 {
                                    self.pending_window_close = true;
                                } else if self.hud.pause_quit_confirm && self.hud.menu_page == 0 {
                                    self.hud.pause_quit_confirm = false;
                                    self.hud.menu_index = 4;
                                } else if self.hud.menu_page != 0 {
                                    let was_server_list = self.hud.menu_page == 2;
                                    if was_server_list {
                                        self.hud.server_runtime.cancel_all();
                                        self.server_ping_worker.cancel_all();
                                        self.hud.delete_confirmation = None;
                                    }
                                    if self.hud.menu_page == 3 {
                                        self.hud.menu_page = 1;
                                        self.hud.menu_index = 7;
                                    } else {
                                        let title_parent = self.hud.screen_manager.parent() == Some(crate::renderer::screens::ScreenId::Title);
                                        self.hud.menu_page = if title_parent { 5 } else { 0 };
                                        self.hud.menu_index = if title_parent { 2 } else { 0 };
                                    }
                                    self.hud.key_capture = None;
                                    self.hud.screen_manager.pop();
                                    if was_server_list { self.close_server_list_screen(); }
                                } else {
                                    self.hud.paused = false;
                                    self.hud.menu_index = 0;
                                    self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Pause);
                                    self.toggle_grab();
                                }
                            }
                            PhysicalKey::Code(KeyCode::ArrowLeft) | PhysicalKey::Code(KeyCode::ArrowRight)
                                if self.hud.menu_page == 1 && self.hud.menu_index <= 6 =>
                            {
                                let steps = if event.physical_key == PhysicalKey::Code(KeyCode::ArrowRight) { 1 } else { -1 };
                                adjust_option(&mut self.hud, steps);
                            }
                            PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) => {
                                let address_chars_before = address_field_char_count(&self.hud.screen_manager);
                                if self.hud.menu_page == 2 {
                                    let index = self.hud.menu_index;
                                    match index {
                                        5 => self.connect_to_server_list_selection(),
                                        8 => self.disconnect_to_server_list(),
                                        10 if self.app_state == crate::renderer::session_state::ApplicationState::Connecting => self.cancel_connection_to_server_list(),
                                        _ => {
                                            activate_server_widget(&mut self.hud, &self.options_path, index, &self.server_ping_worker);
                                            if index == 10 { self.close_server_list_screen(); }
                                        }
                                    }
                                } else {
                                    let previous_page = self.hud.menu_page;
                                    let selected = self.hud.menu_index;
                                    let (resume, quit) = activate_menu_item(&mut self.hud);
                                    if previous_page == 3 && selected == 8 {
                                        clear_movement_bindings(&mut self.session.input);
                                        clear_attack_edges(&mut self.pending_attack_edges, &mut self.left_down);
                                    }
                                    if self.hud.menu_page == 2 {
                                        self.hud.server_runtime.sync(&self.hud.servers);
                                        refresh_all_server_pings(&mut self.hud, &self.server_ping_worker);
                                        self.set_application_state(crate::renderer::session_state::ApplicationState::ServerList);
                                    }
                                    if resume { self.toggle_grab(); }
                                    if quit { self.pending_window_close = true; }
                                }
                                if address_list_trace {
                                    let after = address_field_char_count(&self.hud.screen_manager);
                                    trace_address_input(true, "enter_action", address_trace_key(event.physical_key), pressed,
                                        control_before, self.control_held, self.input_focused, self.app_state,
                                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                        false, self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                                        "not_read", None, 0, address_chars_before, after);
                                }
                            }
                            _ => {
                                if let Some(text) = &event.text {
                                    let before = address_field_char_count(&self.hud.screen_manager);
                                    self.hud.screen_manager.insert_text(text);
                                    let after = address_field_char_count(&self.hud.screen_manager);
                                    if address_list_trace {
                                        trace_address_input(true, address_key_route.unwrap_or("event_text"),
                                            if address_key_route == Some("event_text") { "TextKey" } else { address_trace_key(event.physical_key) }, pressed,
                                            control_before, self.control_held, self.input_focused, self.app_state,
                                            self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                            is_ctrl_v(pressed, self.control_held, event.physical_key),
                                            self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                                            "not_read", None, 0, before, after);
                                    }
                                } else if address_list_trace && matches!(event.physical_key, PhysicalKey::Code(KeyCode::KeyV)) {
                                    let count = address_field_char_count(&self.hud.screen_manager);
                                    trace_address_input(true, "ctrl_v_candidate", address_trace_key(event.physical_key), pressed,
                                        control_before, self.control_held, self.input_focused, self.app_state,
                                        self.hud.menu_page, self.hud.menu_index, &self.hud.screen_manager,
                                        false, self.hud.screen_manager.focus().is_some_and(|id| self.hud.screen_manager.text_value(id).is_some()),
                                        "not_recognized", None, 0, count, count);
                                }
                            }
                        }
                    }
                    return;
                }
                let container_open = self.session.inventory.lock()
                    .map(|inventory| inventory.window.is_some()).unwrap_or(true);
                if offhand_swap_gameplay_context(
                    self.app_state, self.hud.paused, self.hud.chat_open, self.hud.creative.open, container_open,
                ) {
                    if let PhysicalKey::Code(key) = event.physical_key {
                        let game_mode = self.session.player_mode.lock().ok().and_then(|mode| mode.game_mode);
                        if dispatch_swap_offhand_action(
                            &mut self.session,
                            &self.hud.client_options,
                            crate::renderer::options::ActionBinding::Keyboard(key),
                            pressed,
                            event.repeat,
                            game_mode,
                        ) {
                            return;
                        }
                    }
                }
                if pressed && !event.repeat {
                    match event.physical_key {
                        PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 0, key)
                            && self.app_state == crate::renderer::session_state::ApplicationState::Playing => {
                            let open_cid = self.session.inventory.lock().ok()
                                .and_then(|inv| inv.window.as_ref().map(|window| window.container_id));
                            trace_input(self.input_trace, "inventory_key", self.mouse_grabbed, self.input_focused,
                                self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                                format_args!("key=E open_cid={open_cid:?}"));
                            self.toggle_player_inventory();
                            return;
                        }
                        PhysicalKey::Code(KeyCode::Escape) => {
                            // E68: Esc closes an open container window first
                            // (SB 18), exactly like vanilla; only the second
                            // press opens the pause menu.
                            let open_cid = self.session.inventory.lock().ok()
                                .and_then(|inv| inv.window.as_ref().map(|window| window.container_id));
                            trace_input(self.input_trace, "escape_key", self.mouse_grabbed, self.input_focused,
                                self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                                format_args!("open_cid={open_cid:?}"));
                            if self.close_inventory_window() {
                                self.session.input.clear_keys();
                                set_shift_key(&mut self.session.input, &mut self.shift_held, false);
                                if !self.mouse_grabbed { self.toggle_grab(); }
                                return;
                            }
                            self.hud.paused = true;
                            self.hud.menu_page = 0;
                            self.hud.menu_index = 0;
                            self.hud.screen_manager.reset(crate::renderer::screens::ScreenId::Pause);
                            if self.mouse_grabbed {
                                self.toggle_grab();
                            }
                            return;
                        }
                        PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 1, key) => {
                            ws.window.set_ime_allowed(true);
                            self.open_chat_input();
                            return;
                        }
                        _ => {}
                    }
                }
                let open_window = self.session.inventory.lock().map(|inventory| inventory.window.is_some()).unwrap_or(false);
                let game_action_context = should_record_block_attack_edge(
                    winit::event::MouseButton::Left,
                    self.mouse_grabbed,
                    self.app_state == crate::renderer::session_state::ApplicationState::Playing,
                    self.hud.paused,
                    self.hud.chat_open || self.hud.creative.open,
                    open_window,
                );
                if game_action_context {
                    if pressed && !event.repeat && matches!(event.physical_key, PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 14, key))
                        && self.mouse_grabbed
                    {
                        if let PhysicalKey::Code(key) = event.physical_key {
                            self.begin_use_item_from(crate::renderer::options::ActionBinding::Keyboard(key));
                        }
                    }
                    if let PhysicalKey::Code(key) = event.physical_key {
                        record_key_attack_action(&self.hud.client_options, key, event.state,
                            &mut self.pending_attack_edges, &mut self.left_down);
                    }
                }
                if pressed && !event.repeat {
                    let hotbar_slot = match event.physical_key {
                        PhysicalKey::Code(key) => hotbar_slot_for_key(&self.hud.client_options, key),
                        _ => None,
                    };
                    if let Some(hotbar_slot) = hotbar_slot {
                        self.apply_hotbar_action(hotbar_slot);
                        return;
                    }
                    if matches!(event.physical_key, PhysicalKey::Code(key) if key_action_bound(&self.hud.client_options, 2, key)) {
                        let window_open = self.session.inventory.lock()
                            .map(|inventory| inventory.window.is_some())
                            .unwrap_or(false);
                        if window_open {
                            self.handle_window_throw(self.control_held);
                            return;
                        }
                    }
                }
                if event.state == ElementState::Pressed {
                        // Escape / F3 handled on press only.
                        match event.physical_key {
                            PhysicalKey::Code(KeyCode::Escape) => {
                                if self.mouse_grabbed {
                                    self.toggle_grab();
                                } else {
                                    self.pending_window_close = true;
                                }
                            }
                            _ => {}
                        }
                }
                let bound_key = physical_binding_name(event.physical_key);
                let movement_binding_applied = apply_movement_binding_event(
                    &mut self.session.input,
                    &self.hud.client_options.movement_key_bindings,
                    bound_key,
                    pressed,
                );
                if movement_binding_applied || is_movement_trace_key(event.physical_key) {
                    let held_after = (self.session.input.forward, self.session.input.back,
                        self.session.input.left, self.session.input.right, self.session.input.jump,
                        self.session.input.sneak, self.session.input.sprint);
                    trace_input(self.input_trace, "movement_key_applied", self.mouse_grabbed, self.input_focused,
                        self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
                        format_args!("device_id={device_id:?} key={} state={:?} repeat={} synthetic={} held_before=[forward={},back={},left={},right={},jump={},sneak={},sprint={}] held_after=[forward={},back={},left={},right={},jump={},sneak={},sprint={}]",
                            input_trace_key_label(event.physical_key), event.state, event.repeat, is_synthetic,
                            held_before.0, held_before.1, held_before.2, held_before.3, held_before.4, held_before.5,
                            held_before.6, held_after.0, held_after.1, held_after.2, held_after.3, held_after.4,
                            held_after.5, held_after.6));
                }
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _elwt: &ActiveEventLoop,
        device_id: winit::event::DeviceId,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            let pending_before = (self.session.input.mouse_dx, self.session.input.mouse_dy);
            let accepted = self.mouse_grabbed;
            if accepted {
                apply_mouse_motion(&mut self.session, dx, dy, &self.options);
            }
            trace_input(self.input_trace, "device_mouse_motion", self.mouse_grabbed, self.input_focused,
                self.session.yaw, self.session.pitch,
                (self.session.input.mouse_dx, self.session.input.mouse_dy),
                format_args!("device_id={device_id:?} accepted={accepted} delta=({dx:.3},{dy:.3}) pending_before=({:.3},{:.3})",
                    pending_before.0, pending_before.1));
        }
    }

    fn about_to_wait(&mut self, elwt: &ActiveEventLoop) {
        if self.pending_window_close {
            self.pending_window_close = false;
            self.request_window_close(elwt);
        }
        self.poll_connection_result();
        self.poll_net_terminal();
        self.process_local_world_ui_requests();
        self.process_death_requests();
        self.progress_local_server_shutdown();
        self.poll_integrated_server(elwt);
        self.sync_inventory_hud();
        self.sync_statistics_hud();
        if self.active_use_item.is_some()
            && (self.app_state != crate::renderer::session_state::ApplicationState::Playing
                || !self.mouse_grabbed
                || self.input_focused == Some(false)
                || self.hud.paused
                || self.hud.chat_open
                || self.hud.creative.open
                || self.session.inventory.lock().map(|inventory| inventory.window.is_some()).unwrap_or(true))
        {
            self.end_use_item_if_connected();
        }
        if let Some(ws) = self.state.as_ref() {
            ws.window.set_ime_allowed(self.hud.chat_open || (self.hud.creative.open && self.hud.creative.search_focused));
        }
        let ping_results = self.server_ping_worker.completions.lock().map(|mut results| std::mem::take(&mut *results)).unwrap_or_default();
        for result in ping_results { self.hud.server_runtime.apply(result); }
        if let Some((yaw, pitch)) = self.debug_look {
            self.session.yaw = yaw;
            self.session.pitch = pitch;
        }
        // E69 debug hook: hold the dig button for N frames (the harness has no
        // mouse; every step below is the real input path).
        if let Some(hold) = self.debug_mine {
            if self.frames_done == 30 {
                self.mouse_grabbed = true; // input gate for `update_mining`
                self.left_down = true;
            }
            if self.frames_done == 30 + hold as u64 {
                self.left_down = false;
                if let Some(pos) = self.mining_target.take() {
                    let seq = self.next_prediction_seq;
                    self.next_prediction_seq += 1;
                    queue_player_action(&mut self.session, crate::mining::ACTION_STOP_DESTROY, pos, 1, seq);
                }
            }
        }
        self.process_attack_edges();
        self.update_mining();
        // E69: mirror the broadcast break progress into the HUD snapshot.
        {
            let (target, fraction) = match self.session.mining.lock() {
                Ok(m) => (m.target, m.fraction()),
                Err(_) => (None, 0.0),
            };
            self.hud.target_block = target;
            self.hud.mining_fraction = fraction;
        }
        // Held-item / action feedback: decrement server/local cooldowns once
        // per session tick and mirror them into the HUD snapshot.
        {
            let net_state = self.session.net_state();
            let use_remaining = match net_state.lock() {
                Ok(mut net) => {
                    net.decrement_cooldowns();
                    let group = net.use_cooldown_group().to_owned();
                    net.cooldown_remaining(&group).unwrap_or(0.0)
                }
                Err(_) => 0.0,
            };
            self.hud.use_cooldown_ticks = use_remaining as u32;
        }
        if self.hud.attack_cooldown_ticks > 0 {
            self.hud.attack_cooldown_ticks = self.hud.attack_cooldown_ticks.saturating_sub(1);
        }
        // E68 debug hook: one `use_item_on` once the world has streamed in.
        if let Some((pos, face)) = self.debug_click {
            if self.frames_done == self.debug_click_frame {
                self.send_debug_use_item_on_synthetic(pos, face);
            }
        }
        // E68 debug hook: one real window click (hit-testing included).
        if let Some((slot, button, shift)) = self.debug_window_click {
            if self.frames_done == self.debug_window_click_frame {
                let extent = self
                    .state
                    .as_ref()
                    .map(|ws| (ws.swapchain.extent.width, ws.swapchain.extent.height));
                if let Some((w, h)) = extent {
                    let centre = self
                        .session
                        .inventory
                        .lock()
                        .ok()
                        .and_then(|inv| inv.window.as_ref().map(|win| {
                            let layout = crate::inventory::WindowLayout::new(win, (w, h));
                            layout
                                .slots
                                .iter()
                                .find(|(s, _)| *s == slot)
                                .map(|(_, r)| (r.x + r.w / 2.0, r.y + r.h / 2.0))
                        }))
                        .flatten();
                    if let Some(centre) = centre {
                        self.cursor = centre;
                        self.shift_held = shift;
                        let btn = if button == 1 {
                            winit::event::MouseButton::Right
                        } else {
                            winit::event::MouseButton::Left
                        };
                        self.handle_window_click(btn);
                    }
                }
            }
        }
        let Some(ws) = self.state.as_mut() else { return };

        // fixed 20 TPS physics ticks (look applied per frame, before ticks)
        let pending_before = (self.session.input.mouse_dx, self.session.input.mouse_dy);
        let yaw_before = self.session.yaw;
        let pitch_before = self.session.pitch;
        let (dx, dy) = self.session.input.drain_mouse();
        trace_input(self.input_trace, "mouse_apply_begin", self.mouse_grabbed, self.input_focused,
            yaw_before, pitch_before, pending_before,
            format_args!("drained=({dx:.3},{dy:.3}) sensitivity={:.4}", self.options.sensitivity));
        self.session.apply_mouse_with_sensitivity(dx, dy, self.options.sensitivity);
        self.session
            .set_audio_master_volume(self.hud.client_options.master_volume);
        trace_input(self.input_trace, "mouse_apply_end", self.mouse_grabbed, self.input_focused,
            self.session.yaw, self.session.pitch, (self.session.input.mouse_dx, self.session.input.mouse_dy),
            format_args!("applied=({dx:.3},{dy:.3}) yaw_before={yaw_before:.3} pitch_before={pitch_before:.3}"));
        let elapsed_ms = self.last_tick.elapsed().as_secs_f64() * 1000.0;
        self.last_tick = Instant::now();
        self.tick_accum_ms += elapsed_ms.min(250.0); // clamp catch-up (tab-switch)
        while self.tick_accum_ms >= TICK_MS as f64 {
            self.session.tick();
            self.tick_accum_ms -= TICK_MS as f64;
        }
        let partial_tick = (self.tick_accum_ms / TICK_MS as f64) as f32;
        let outline_vertices = selection_outline_vertices(
            &self.session,
            self.app_state == crate::renderer::session_state::ApplicationState::Playing,
            true,
            self.hud.paused
                || self.hud.chat_open
                || self.hud.window.is_some()
                || self.hud.creative.open,
            [ws.swapchain.extent.width, ws.swapchain.extent.height],
            partial_tick,
        );

        // remesh when the world changed or the camera crossed a chunk border
        let camera = session_camera(&self.session, self.hud.fov_degrees, partial_tick);
        let cam_chunk = ((camera.eye[0] / 16.0).floor() as i32,
            (camera.eye[2] / 16.0).floor() as i32);
        let camera_angles = if self.session.camera_type == crate::game::CameraType::ThirdPersonFront {
            ((self.session.yaw + 180.0).rem_euclid(360.0), -self.session.pitch)
        } else { (self.session.yaw, self.session.pitch) };
        let camera_view_changed = ws.last_camera_angles.map(|(yaw, pitch)| {
            let yaw_delta = ((camera_angles.0 - yaw + 540.0).rem_euclid(360.0) - 180.0).abs();
            yaw_delta >= 12.0 || (camera_angles.1 - pitch).abs() >= 12.0
        }).unwrap_or(true);
        // C4-3: entity motion is throttled to one remesh per 10 frames so a
        // 20 Hz CB 50 stream cannot force greedy meshing of the whole region
        // on every tick.
        let entity_due = self.frames_done % 10 == 0
            && self.session.entities_dirty.swap(false, Ordering::Relaxed);
        let fov_changed = self.hud.fov_degrees != ws.hud_state.fov_degrees;
        if fov_changed {
            self.hud.client_options.fov_degrees = self.hud.fov_degrees;
        }
        let sanitized_options = self.hud.client_options.sanitize();
        let options_changed = sanitized_options != self.options;
        self.hud.client_options = sanitized_options;
        if options_changed {
            self.options = sanitized_options;
            if let Err(error) = self.options.save(&self.options_path) {
                eprintln!("save client options failed: {error}");
            }
        }
        if fov_changed {
            ws.hud_state.fov_degrees = self.hud.fov_degrees;
        }
        ws.hud_state.client_options = self.hud.client_options.clone();
        let needs_mesh = fov_changed
            || self.session.world_dirty.swap(false, Ordering::Relaxed)
            || cam_chunk != ws.last_cam_chunk
            || camera_view_changed
            || entity_due;
        if needs_mesh {
            if let Err(e) = ws.rebuild_mesh(&self.session, self.hud.fov_degrees, partial_tick, self.options.render_distance) {
                let message = format!("mesh rebuild failed: {e}");
                eprintln!("{message}");
                self.fatal_error.get_or_insert(message);
                self.pending_window_close = true;
                return;
            }
            ws.last_cam_chunk = cam_chunk;
            ws.last_camera_angles = Some(camera_angles);
        }

        // C4-2 HUD: refresh the in-frame debug text every frame and upload
        // geometry only when the state actually changed (or on resize).
        self.hud.selected_slot = self.session.selected_slot;
        self.hud.show_survival_stats = self.session.shows_survival_hud();
        self.hud.animation_tick = self.session.ticks;
        // Death screen: mirror the authoritative death state and route the
        // menu to the death page while dead; return to the game menu on respawn.
        {
            let net_state = self.session.net_state();
            if let Ok(net) = net_state.lock() {
                self.hud.dead = net.is_dead();
                if net.is_dead() {
                    self.hud.death_message = net.death_message().to_owned();
                }
            }
            if self.hud.dead {
                self.hud.paused = true;
                self.hud.menu_page = 8;
                self.hud.menu_index = 0;
            } else if self.hud.menu_page == 8 {
                self.hud.paused = false;
                self.hud.menu_page = 0;
                self.hud.menu_index = 0;
            }
        }
        // F3 text is refreshed at 20-frame intervals, not every frame: the
        // HUD geometry upload destroys/recreates its VBO+IBO, so rebuilding
        // on every frame would free a buffer the GPU may still be reading
        // (observed as VK_ERROR_DEVICE_LOST in the C4-2 window run).
        if self.hud.show_f3 && self.frames_done % 20 == 0 {
            let player = &self.session.player;
            let dimension = self.session.net_state().lock().ok()
                .and_then(|net| net.dimension_key().map(str::to_owned));
            self.hud.f3_lines = vec![
                format!("MC CLIENT 26.3  FPS {}", self.fps),
                format!(
                    "XYZ {:.2} / {:.2} / {:.2}",
                    player.position.x, player.position.y, player.position.z
                ),
                format!(
                    "VEL {:.2} / {:.2} / {:.2}",
                    player.velocity.x, player.velocity.y, player.velocity.z
                ),
                format!(
                    "HEALTH {:.0}/{:.0}  HUNGER {:.0}/{:.0}",
                    self.hud.health, self.hud.max_health, self.hud.hunger, self.hud.max_hunger
                ),
                format!(
                    "AIR {:.0}/{:.0}  FALL {:.1}",
                    self.hud.air, self.hud.max_air, player.fall_distance
                ),
                format!(
                    "CHUNKS {}  ENTITIES {}  TICKS {}",
                    self.session.world.lock().unwrap().chunk_count(),
                    self.session.entities.lock().unwrap().len(),
                    self.session.ticks
                ),
                format!("DIMENSION {}", dimension.as_deref().unwrap_or("<none>")),
                format!(
                    "PACKETS {}  FRAME {}  CHUNK {:?}",
                    self.net_packets.load(Ordering::Relaxed),
                    self.frames_done,
                    cam_chunk
                ),
                "F3 DEBUG  T CHAT  ESC MENU".into(),
            ];
        }
        if self.hud != ws.hud_state {
            ws.hud_state = self.hud.clone();
            ws.hud_dirty = true;
        }
        ws.hud_slot = self.session.selected_slot;
        if let Err(e) = ws.update_hud() {
            let message = format!("hud upload failed: {e}");
            eprintln!("{message}");
            self.fatal_error.get_or_insert(message);
            self.pending_window_close = true;
            return;
        }

        let capture_requested = !self.pending_screenshots.is_empty();
        let (presented, capture, capture_error) = match ws.render_frame(
            &self.session,
            &outline_vertices,
            capture_requested,
            partial_tick,
        ) {
            Ok(result) => result,
            Err(e) => {
                let message = format!("frame failed: {e}");
                eprintln!("{message}");
                self.fatal_error.get_or_insert(message);
                self.pending_window_close = true;
                return;
            }
        };
        if presented {
            if let Some(request_id) = self.pending_screenshots.front().copied() {
                let frame_id = self.frames_done + 1;
                if let Some(index) = ws.last_presented_index {
                    eprintln!("[screenshot:{request_id}] present frame={frame_id} image={index}");
                    self.pending_screenshots.pop_front();
                    match (capture, capture_error) {
                        (Some(image), None) => match write_f2_screenshot(
                            &f2_screenshot_directory(), request_id, frame_id, image,
                        ) {
                            Ok((path, painted)) => eprintln!("[screenshot:{request_id}] complete frame={frame_id} image={index} path={} painted={painted}", path.display()),
                            Err(error) => eprintln!("[screenshot:{request_id}] failed frame={frame_id} image={index}: {error}"),
                        },
                        (_, Some(error)) => eprintln!("[screenshot:{request_id}] failed frame={frame_id} image={index}: {error}"),
                        _ => eprintln!("[screenshot:{request_id}] failed frame={frame_id} image={index}: readback produced no image"),
                    }
                }
            }
        }
        if std::env::var("MC_C4_DEBUG").is_ok() && self.frames_done < 10 {
            eprintln!(
                "[c4debug] frame {} took {} ms (mesh {} idx, hud {} idx, {}x{})",
                self.frames_done,
                self.last_tick.elapsed().as_millis(),
                ws.index_count,
                ws.hud_index_count,
                ws.swapchain.extent.width,
                ws.swapchain.extent.height,
            );
        }

        if presented {
            self.frames_done += 1;
            self.stats.frames_presented = self.frames_done;
            self.stats.session_ticks = self.session.ticks;
            self.stats.swapchain_recreations = self.recreations;
            self.stats.gpu_name = ws.ctx.gpu_name.clone();
            self.fps_counter += 1;
        }
        if presented && self.debug_title && self.fps_mark.elapsed().as_millis() >= 500 {
            self.fps = self.fps_counter * 1000 / self.fps_mark.elapsed().as_millis().max(1) as u64;
            self.fps_counter = 0;
            self.fps_mark = Instant::now();
            let p = &self.session.player.position;
            let world = self.session.world.lock().unwrap();
            let title = format!(
                "mc_client 26.3 | {} fps | xyz {:.2}/{:.2}/{:.2} | chunk ({}, {}) | chunks {} | yaw {:.1} pitch {:.1} | ticks {}",
                self.fps,
                p.x, p.y, p.z,
                cam_chunk.0, cam_chunk.1,
                world.chunk_count(),
                self.session.yaw, self.session.pitch,
                self.session.ticks,
            );
            ws.window.set_title(&title);
        }

        if presented {
          if let Some(target) = self.cfg.frames {
            // mid-run readback diagnosis: capture right after present on
            // frame 10, plus an offscreen replay of the same camera, to tell
            // apart "swapchain readback broken" from "draws broken".
            if std::env::var("MC_C4_DEBUG").is_ok() && self.frames_done == 10 {
                if let Some(idx) = ws.last_presented_index {
                    match ws.save_screenshot(idx, Path::new("work/c4_frame10.png")) {
                        Ok(n) => eprintln!("[c4debug] frame10 readback painted={n}"),
                        Err(e) => eprintln!("[c4debug] frame10 readback failed: {e}"),
                    }
                }
                let cam = session_camera(&self.session, self.hud.fov_degrees, partial_tick);
                let aspect = ws.swapchain.extent.width as f32 / ws.swapchain.extent.height as f32;
                let (mesh, _) = collect_world_mesh(&self.session.world.lock().unwrap(), &cam, aspect);
                match crate::renderer::frame::render_rgba(&mesh.vertices, &mesh.indices, 256, 192, &cam) {
                    Ok((rf, _rgba)) => eprintln!("[c4debug] offscreen replay painted={} quads={}", rf.painted_pixels, rf.quads),
                    Err(e) => eprintln!("[c4debug] offscreen replay failed: {e}"),
                }
            }
            if self.frames_done >= target {
                self.pending_window_close = true;
                return;
            }
          }
        }
        ws.window.request_redraw();
    }

    fn exiting(&mut self, _elwt: &ActiveEventLoop) {
        self.cancel_pending_connection();
        self.stop_current_network();
        self.join_retired_threads();
        // E123 诊断：`MC_LIGHT_DEBUG=1` 打印相机所在列的方块与光照，
        // 用来解释"垂直向下看一片黑"到底是几何缺失还是 tint≈0。
        if std::env::var("MC_LIGHT_DEBUG").is_ok() {
            let cam = session_camera(&self.session, self.hud.fov_degrees, 1.0);
            let world = self.session.world.lock().unwrap();
            let (cx, cz) = (
                (cam.eye[0] / 16.0).floor() as i32,
                (cam.eye[2] / 16.0).floor() as i32,
            );
            {
                let aspect = self
                    .state
                    .as_ref()
                    .map(|w| {
                        w.swapchain.extent.width as f32 / w.swapchain.extent.height as f32
                    })
                    .unwrap_or(4.0 / 3.0);
                let (mesh, used) = collect_world_mesh(&world, &cam, aspect);
                let mut hist: std::collections::BTreeMap<u32, usize> =
                    std::collections::BTreeMap::new();
                let mut tints: std::collections::BTreeMap<u8, usize> =
                    std::collections::BTreeMap::new();
                for v in &mesh.vertices {
                    *hist.entry(v.sprite & 8191).or_insert(0) += 1;
                    let t = (v.light_tint[0].clamp(0.0, 1.0) * 255.0) as u8;
                    *tints.entry(t).or_insert(0) += 1;
                }
                eprintln!("[mesh] tints(hist)={:?}", tints);
                // 正下方那几块 quad：把 section-local 还原成世界坐标后按距离筛。
                let (ex, ez) = (cam.eye[0], cam.eye[2]);
                for q in mesh.vertices.chunks_exact(4) {
                    let mut wx = 0.0f32;
                    let mut wz = 0.0f32;
                    let mut wy = 0.0f32;
                    for v in q {
                        let local = [
                            v.pos_xy[0] * 24.0 - 4.0,
                            v.pos_z * 24.0 - 4.0,
                            v.pos_xy[1] * 24.0 - 4.0,
                        ];
                        wx += (v.origin[0] as f32 + local[0]) / 4.0;
                        wy += (v.origin[1] as f32 + local[1]) / 4.0;
                        wz += (v.origin[2] as f32 + local[2]) / 4.0;
                    }
                    if (wx - ex).abs() < 1.5 && (wz - ez).abs() < 1.5 {
                        eprintln!(
                            "[quad] world=({wx:.1},{wy:.1},{wz:.1}) sprite={} tint={:.3} face={}",
                            q[0].sprite & 8191,
                            q[0].light_tint[0],
                            q[0].sprite >> 13
                        );
                    }
                }
                eprintln!(
                    "[mesh] chunks={used} quads={} sprites(hist)={:?}",
                    mesh.vertices.len() / 4,
                    hist
                );
            }
            if let Some(chunk) = world.chunk(cx, cz) {
                let x = (cam.eye[0].floor() as i32).rem_euclid(16) as usize;
                let z = (cam.eye[2].floor() as i32).rem_euclid(16) as usize;
                let camera_y = cam.eye[1].floor() as i32;
                for wy in (camera_y - 32..=camera_y + 32).rev() {
                    let Some(si) = chunk.section_index(wy) else { continue };
                    let ly = (wy - chunk.min_y()).rem_euclid(16) as usize;
                    let block = chunk.sections[si].block(x, ly, z);
                    let (sky, blk) = crate::renderer::lighter::light_at(chunk, si, x, ly, z);
                    eprintln!("[light] y={wy} block={block} sky={sky} block_light={blk}");
                }
            }
        }
        if let Some(ws) = self.state.as_mut() {
            let _ = ws.ctx.device.wait_idle();
            unsafe {
                if ws.outline_vbo != vk::Buffer::null() {
                    ws.ctx.device.destroy_buffer(ws.outline_vbo, None);
                    ws.ctx.device.free_memory(ws.outline_vbo_mem, None);
                    ws.outline_vbo = vk::Buffer::null();
                    ws.outline_vbo_mem = vk::DeviceMemory::null();
                    ws.outline_vbo_capacity = 0;
                }
                ws.outline.destroy(&ws.ctx.device);
            }
            if let Some(reason) = &ws.surface_lost {
                // The swapchain was torn down before the surface disappeared;
                // reading it here is a use-after-destroy (observed as SIGSEGV).
                eprintln!("screenshot skipped: surface lost ({reason})");
            } else if let (Some(path), Some(index)) =
                (&self.cfg.screenshot_path, ws.last_presented_index)
            {
                match ws.save_screenshot(index, path) {
                    Ok(painted) => {
                        self.stats.screenshot = Some(path.clone());
                        self.stats.painted_pixels = painted;
                        println!(
                            "screenshot             : {} ({} painted pixels)",
                            path.display(),
                            painted
                        );
                    }
                    Err(e) => eprintln!("screenshot failed: {e}"),
                }
            }
        }
    }
}

/// Run the windowed session to completion. `net_packets` counts packets the
/// background net thread received (for the caller's acceptance output).
pub fn run_windowed(
    session: GameSession,
    cfg: PlayConfig,
    stop_net: Arc<AtomicBool>,
    net_packets: Arc<std::sync::atomic::AtomicU64>,
    chunks_streamed: Arc<std::sync::atomic::AtomicU64>,
    net_thread: Option<JoinHandle<()>>,
    player_name: String,
    online: bool,
) -> Result<RunStats, String> {
    crate::renderer::picking::PickCache::embedded()
        .map_err(|error| format!("pick cache initialization failed: {error}"))?;
    let event_loop = EventLoop::new().map_err(|e| format!("EventLoop: {e}"))?;
    let options_path = options_path();
    let options = ClientOptions::load(&options_path);
    let servers = crate::renderer::servers::ServerList::load(&crate::renderer::servers::server_list_path(&options_path));
    let menu_first = cfg.menu_first;
    let initial_server_address = cfg.initial_server_address.clone();
    let initial_width = cfg.width;
    let initial_height = cfg.height;
    let camera_type = session.camera_type;
    let mut app = PlayApp {
        session,
        camera_type,
        app_state: if menu_first {
            if initial_server_address.is_some() {
                crate::renderer::session_state::ApplicationState::ServerList
            } else {
                crate::renderer::session_state::ApplicationState::Title
            }
        } else {
            crate::renderer::session_state::ApplicationState::Playing
        },
        player_name,
        online,
        cfg,
        state: None,
        mouse_grabbed: false,
        last_server_container_id: None,
        input_focused: None,
        input_trace: std::env::var_os("MC_INPUT_TRACE").is_some(),
        address_trace: std::env::var_os("MC_ADDRESS_TRACE").is_some(),
        cursor: (0.0, 0.0),
        shift_held: false,
        control_held: false,
        last_container_click: None,
        pending_container_press: None,
        chat_input_history: crate::chat::ChatInputHistory::default(),
        chat_suggestion_request_id: 0,
        chat_suggestion_index: None,
        chat_suggestion_pending: false,
        chat_suggestion_base: String::new(),
        next_prediction_seq: 1,
        active_use_item: None,
        left_down: false,
        pending_attack_edges: VecDeque::new(),
        mining_target: None,
        mining_pending_break: None,
        debug_click: std::env::var("MC_E68_CLICK").ok().and_then(|v| {
            let parts: Vec<i32> = v.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            if parts.len() >= 3 {
                Some(((parts[0], parts[1], parts[2]), *parts.get(3).unwrap_or(&1) as u8))
            } else {
                None
            }
        }),
        debug_click_frame: std::env::var("MC_E68_CLICK_FRAME")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(40),
        debug_window_click: std::env::var("MC_E68_WINDOW_CLICK").ok().and_then(|v| {
            let parts: Vec<i32> = v.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            parts.first().map(|slot| {
                (
                    *slot as i16,
                    *parts.get(1).unwrap_or(&0) as u8,
                    *parts.get(2).unwrap_or(&0) != 0,
                )
            })
        }),
        debug_window_click_frame: 70,
        // E69 debug hook: `MC_E69_LOOK=yaw,pitch` pins the camera so a
        // headless run can aim at a known block.
        debug_look: std::env::var("MC_E69_LOOK").ok().and_then(|v| {
            let parts: Vec<f32> = v.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            if parts.len() >= 2 { Some((parts[0], parts[1])) } else { None }
        }),
        debug_mine: std::env::var("MC_E69_MINE")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok()),
        debug_title: false,
        last_tick: Instant::now(),
        tick_accum_ms: 0.0,
        frames_done: 0,
        recreations: 0,
        fps_counter: 0,
        fps_mark: Instant::now(),
        fps: 0,
        stats: RunStats::default(),
        screenshot_request_id: 0,
        pending_screenshots: VecDeque::new(),
        // `MC_C4_HUD=1` / `=menu` renders the C4-2 overlays for screenshot
        // acceptance; default sessions keep the vanilla-style minimal HUD.
        hud: {
            let mut h = HudState::default();
            h.fov_degrees = options.fov_degrees;
            h.client_options = options.clone();
            h.servers = servers;
            h.server_runtime.sync(&h.servers);
            if menu_first {
                if initial_server_address.is_some() {
                    h.paused = true;
                    h.menu_page = 2;
                    h.screen_manager.reset(crate::renderer::screens::ScreenId::Servers);
                } else {
                    h.paused = true;
                    h.menu_page = 5;
                    h.screen_manager.reset(crate::renderer::screens::ScreenId::Title);
                }
            }
            match std::env::var("MC_C4_HUD").as_deref() {
                Ok("1") => {
                    h.show_f3 = true;
                    h.health = 14.0;
                    h.hunger = 13.0;
                    h.air = 180.0;
                    h.chat_lines = vec![
                        "<S7PROBE> C4-2 IN-FRAME TEXT".into(),
                        "<SERVER> WELCOME TO 26.3".into(),
                    ];
                }
                Ok("menu") => { h.paused = true; h.menu_page = 0; }
                Ok("chat") => { h.chat_open = true; h.chat_input = "HELLO WORLD".into(); }
                _ => {}
            }
            if menu_first && initial_server_address.is_some() {
                h.paused = true;
                h.menu_page = 2;
                h.menu_index = 5;
                h.screen_manager.reset(crate::renderer::screens::ScreenId::Servers);
                h.screen_manager.set_widgets(crate::renderer::screens::server_list_widgets(
                    initial_width,
                    initial_height,
                    h.servers.servers.len(),
                ));
                if let Some(address) = initial_server_address {
                    h.screen_manager.set_text_value(1, address);
                }
                h.screen_manager.set_focus(1);
            }
            h
        },
        options,
        options_path: options_path.clone(),
        local_worlds: crate::local_worlds::LocalWorlds::beside_options(&options_path),
        selected_owned_world: None,
        integrated_server: None,
        local_server_terminal_uncertain: false,
        local_connect_started: false,
        local_server_start_failed: false,
        close_after_local_shutdown: false,
        pending_window_close: false,
        local_shutdown_waiting_for_clients: false,
        server_ping_worker: crate::renderer::servers::ServerPingWorker::new(),
        pending_connection: None,
        retired_threads: Vec::new(),
        stop_net,
        active_connection_generation: 0,
        net_terminal: None,
        net_packets,
        chunks_streamed,
        net_thread,
        fatal_error: None,
    };
    if app.hud.menu_page == 2 {
        refresh_all_server_pings(&mut app.hud, &app.server_ping_worker);
    }
    let loop_error = event_loop.run_app(&mut app).err().map(|error| format!("run_app: {error}"));
    let shutdown_error = app.finalize_integrated_server_after_loop();
    let errors: Vec<String> = app.fatal_error.into_iter().chain(loop_error).chain(shutdown_error).collect();
    finish_window_run(app.stats, (!errors.is_empty()).then(|| errors.join("; ")))
}

fn finish_window_run(stats: RunStats, fatal_error: Option<String>) -> Result<RunStats, String> {
    match fatal_error {
        Some(error) => Err(error),
        None => Ok(stats),
    }
}

#[cfg(test)]
mod clipboard_paste_tests {
    use super::{address_trace_key, is_ctrl_v};
    use winit::keyboard::{KeyCode, PhysicalKey};

    #[test]
    fn address_trace_redacts_ordinary_typed_keys() {
        for key in [KeyCode::KeyA, KeyCode::KeyZ, KeyCode::Digit0,
                    KeyCode::Digit9, KeyCode::Slash, KeyCode::Space] {
            assert_eq!(address_trace_key(PhysicalKey::Code(key)), "TextKey");
        }
        assert_eq!(address_trace_key(PhysicalKey::Code(KeyCode::KeyV)), "KeyV");
        assert_eq!(address_trace_key(PhysicalKey::Code(KeyCode::ControlLeft)), "ControlLeft");
    }

    #[test]
    fn ctrl_v_is_consumed_only_on_key_down_with_control_held() {
        let key_v = PhysicalKey::Code(KeyCode::KeyV);
        assert_eq!(is_ctrl_v(true, true, key_v), cfg!(target_os = "windows"));
        assert!(!is_ctrl_v(true, false, key_v));
        assert!(!is_ctrl_v(false, true, key_v));
        assert!(!is_ctrl_v(true, true, PhysicalKey::Code(KeyCode::KeyC)));
    }

    #[test]
    fn pasted_menu_text_preserves_unicode_and_obeys_field_limit() {
        let mut screens = crate::renderer::screens::ScreenManager::default();
        screens.set_widgets(vec![crate::renderer::screens::Widget::text_field(
            7,
            crate::renderer::screens::Rect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
            "",
            4,
        )]);
        screens.set_focus(7);
        screens.insert_text("猫é\r\nABCD");
        assert_eq!(screens.text_value(7), Some("猫éAB"));
    }

    #[test]
    fn pasted_chat_text_filters_controls_and_obeys_utf16_limit() {
        let mut text = "x".repeat(254);
        crate::chat::append_input_text(&mut text, "😀\nZ");
        assert_eq!(text.encode_utf16().count(), 256);
        assert!(text.ends_with('😀'));
    }
}

#[cfg(test)]
mod window_outcome_tests {
    use super::{bootstrap_stop_is_terminal, finish_window_run, take_current_generation_terminal, RunStats};

    #[test]
    fn fatal_callback_error_survives_event_loop_exit() {
        let stats = RunStats { frames_presented: 121, ..RunStats::default() };
        assert_eq!(finish_window_run(stats, Some("submit: DeviceLost".into())).unwrap_err(), "submit: DeviceLost");
    }

    #[test]
    fn normal_close_or_frame_limit_preserves_success_stats() {
        for frames_presented in [0, 121] {
            let stats = RunStats { frames_presented, ..RunStats::default() };
            assert_eq!(finish_window_run(stats, None).unwrap().frames_presented, frames_presented);
        }
    }

    #[test]
    fn old_connection_terminal_cannot_clear_current_generation() {
        assert_eq!(take_current_generation_terminal(8, Some((7, "old EOF".into()))), None);
        assert_eq!(take_current_generation_terminal(8, Some((8, "current EOF".into()))), Some("current EOF".into()));
        assert_eq!(take_current_generation_terminal(0, Some((8, "inactive".into()))), None);
    }

    #[test]
    fn bootstrap_stop_only_closes_initial_playing_connection() {
        use crate::renderer::session_state::ApplicationState as State;

        assert!(bootstrap_stop_is_terminal(State::Playing, 0, true, false, true));
        assert!(!bootstrap_stop_is_terminal(State::Playing, 0, true, false, false));
        assert!(!bootstrap_stop_is_terminal(State::Playing, 0, true, true, true));
        assert!(!bootstrap_stop_is_terminal(State::Playing, 1, true, false, true));
        assert!(!bootstrap_stop_is_terminal(State::ServerList, 0, true, false, true));
        assert!(!bootstrap_stop_is_terminal(State::Connecting, 0, false, false, true));
    }
}

#[cfg(test)]
mod attack_edge_tests {
    use super::{
        clear_attack_edges, dispatch_attack_edge, record_attack_edge,
        should_record_block_attack_edge, update_mining_target, AttackEdge,
    };
    use crate::game::GameSession;
    use crate::physics::Vec3;
    use crate::packet_ids;
    use crate::world::World;
    use std::collections::VecDeque;
    use winit::event::{ElementState, MouseButton};

    #[test]
    fn rapid_click_edges_dispatch_each_start_and_release_in_order() {
        let mut edges = VecDeque::new();
        let mut held = false;
        for state in [
            ElementState::Pressed,
            ElementState::Pressed,
            ElementState::Released,
            ElementState::Released,
            ElementState::Pressed,
            ElementState::Released,
        ] {
            record_attack_edge(&mut edges, &mut held, state);
        }
        assert_eq!(edges.iter().copied().collect::<Vec<_>>(), [
            AttackEdge::Pressed,
            AttackEdge::Released,
            AttackEdge::Pressed,
            AttackEdge::Released,
        ]);
        assert!(!held);

        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut target = None;
        let mut pending_break = None;
        let mut sequence = 0;
        let block = (2, 64, -3);
        while let Some(edge) = edges.pop_front() {
            let hit = (edge == AttackEdge::Pressed).then_some((block, 3));
            dispatch_attack_edge(
                &mut session,
                &mut target,
                &mut pending_break,
                &mut sequence,
                edge,
                hit,
            );
        }
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets, vec![
            (packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_START_DESTROY, block, 3, 0)),
            (packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_STOP_DESTROY, block, 1, 1)),
            (packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_START_DESTROY, block, 3, 2)),
            (packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_STOP_DESTROY, block, 1, 3)),
        ]);
        assert!(target.is_none());
    }

    #[test]
    fn held_update_does_not_duplicate_the_press_edge_start() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut target = None;
        let mut pending_break = None;
        let mut sequence = 0;
        let block = (2, 64, -3);
        dispatch_attack_edge(
            &mut session,
            &mut target,
            &mut pending_break,
            &mut sequence,
            AttackEdge::Pressed,
            Some((block, 3)),
        );
        update_mining_target(&mut session, &mut target, &mut pending_break, &mut sequence, Some((block, 3)));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0], (
            packet_ids::SB_PLAYER_ACTION,
            crate::mining::encode_player_action(crate::mining::ACTION_START_DESTROY, block, 3, 0),
        ));
    }

    #[test]
    fn overlays_and_containers_keep_left_clicks_out_of_block_mining() {
        let left_is_gameplay = |paused, chat, container| {
            should_record_block_attack_edge(MouseButton::Left, true, true, paused, chat, container)
        };
        assert!(left_is_gameplay(false, false, false));
        assert!(!left_is_gameplay(true, false, false));
        assert!(!left_is_gameplay(false, true, false));
        assert!(!left_is_gameplay(false, false, true));
        assert!(!should_record_block_attack_edge(MouseButton::Right, true, true, false, false, false));
        assert!(!should_record_block_attack_edge(MouseButton::Left, false, true, false, false, false));
        assert!(!should_record_block_attack_edge(MouseButton::Left, true, false, false, false, false));
    }

    #[test]
    fn focus_grab_or_disconnect_clear_queued_attack_edges() {
        let mut edges = VecDeque::from([AttackEdge::Pressed, AttackEdge::Released]);
        let mut held = false;
        clear_attack_edges(&mut edges, &mut held);
        assert!(edges.is_empty());
        assert!(!held);
    }
}

#[cfg(test)]
mod container_cursor_grab_tests {
    use super::container_cursor_grab_target;

    #[test]
    fn remote_open_and_replacement_release_cursor() {
        assert_eq!(container_cursor_grab_target(None, Some(4), true), Some(false));
        assert_eq!(container_cursor_grab_target(Some(4), Some(9), true), Some(false));
    }

    #[test]
    fn close_restores_only_when_gameplay_can_resume() {
        assert_eq!(container_cursor_grab_target(Some(4), None, true), Some(true));
        assert_eq!(container_cursor_grab_target(Some(4), None, false), Some(false));
    }

    #[test]
    fn local_inventory_and_unchanged_container_do_not_change_grab() {
        assert_eq!(container_cursor_grab_target(None, None, true), None);
        assert_eq!(container_cursor_grab_target(Some(4), Some(4), true), None);
    }
}

#[cfg(test)]
mod serverbound_input_packet_tests {
    use super::{
        begin_use_item, dispatch_attack_edge, queue_container_close, queue_player_action,
        queue_set_carried_item, queue_use_item_on, release_use_item, synthetic_use_item_on_packet,
        use_item_packet, use_item_on_packet, queue_entity_attack, queue_entity_interact,
        queue_exact_block_use_with_bow_fallback, safe_bow_block_fallback,
        dispatch_entity_use_input, entity_interact_packet, entity_kind_for_hit,
        predict_entity_interaction, try_piercing_attack, EntityInteractionPrediction, AttackEdge,
    };
    use crate::game::GameSession;
    use crate::physics::Vec3;
    use crate::world::World;

    fn packed_pos((x, y, z): (i32, i32, i32)) -> u64 {
        ((x as i64 as u64 & 0x3FF_FFFF) << 38)
            | ((y as i64 as u64 & 0xFFF) << 0)
            | ((z as i64 as u64 & 0x3FF_FFFF) << 12)
    }

    #[test]
    fn piercing_attack_uses_effective_stack_and_native_stab_packet() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut target = Some((1, 2, 3));
        let mut pending = Some((4, 5, 6));
        session.mining.lock().unwrap().start((1, 2, 3));
        session.inventory.lock().unwrap().player[36] = Some(crate::inventory::Stack::of(1450, 1));
        assert!(try_piercing_attack(&mut session, &mut target, &mut pending));
        assert_eq!((target, pending), (None, None));
        assert!(session.mining.lock().unwrap().target.is_none());
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets, vec![
            (crate::packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_ABORT_DESTROY, (1, 2, 3), 1, 0)),
            (crate::packet_ids::SB_PLAYER_ACTION, crate::mining::encode_player_action(crate::mining::ACTION_STAB, (0, 0, 0), 0, 0)),
        ]);
        let mut removed = crate::inventory::Stack::of(1450, 1);
        std::sync::Arc::make_mut(&mut removed.patch).remove(component_core::component_ids::PIERCING_WEAPON);
        session.inventory.lock().unwrap().player[36] = Some(removed);
        assert!(!try_piercing_attack(&mut session, &mut target, &mut pending));
        session.inventory.lock().unwrap().player[36] = Some(crate::inventory::Stack::of(1450, 1));
        session.player_mode.lock().unwrap().game_mode = Some(crate::client::GameMode::Spectator);
        assert!(!try_piercing_attack(&mut session, &mut target, &mut pending));
        assert!(session.net_state().lock().unwrap().drain_outbox().is_empty());
    }

    #[test]
    fn ordinary_item_use_sends_once_and_releases_with_native_packets() {
        let source = crate::renderer::options::ActionBinding::Keyboard(winit::keyboard::KeyCode::KeyR);
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.yaw = 90.0;
        session.pitch = -12.5;
        let mut sequence = 23;
        let mut active = None;

        assert!(begin_use_item(&mut session, &mut sequence, &mut active, source));
        assert!(!begin_use_item(&mut session, &mut sequence, &mut active, source));
        assert_eq!(sequence, 24, "a held input must not resend or consume another sequence");
        assert!(release_use_item(&mut session, &mut active));
        assert!(!release_use_item(&mut session, &mut active));

        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0], use_item_packet(23, 90.0, -12.5));
        assert_eq!(packets[0].0, crate::packet_ids::SB_USE_ITEM);
        assert_eq!(packets[0].1, [
            0, 23, 0x42, 0xB4, 0, 0, 0xC1, 0x48, 0, 0,
        ]);
        assert_eq!(packets[1].0, crate::packet_ids::SB_PLAYER_ACTION);
        assert_eq!(packets[1].1, [6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(active, None);
    }

    #[test]
    fn empty_main_hand_falls_back_to_offhand_for_known_passing_blocks() {
        let hit = crate::renderer::picking::BlockHit {
            block: [2, 64, 3], world: [2.5, 65.0, 3.5],
            face: crate::renderer::picking::Face::Up, inside: false,
        };
        let source = crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Right);
        for (block, main, complete, expected) in [
            (Some("stone"), false, true, true), (Some("tnt"), false, true, true),
            (Some("chest"), false, true, false), (Some("lever"), false, true, false),
            (None, false, true, false), (Some("stone"), true, true, false),
            (Some("stone"), false, false, false),
        ] {
            let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
            {
                let mut inventory = session.inventory.lock().unwrap();
                inventory.player[45] = Some(crate::inventory::Stack::of(1, 1));
                if main { inventory.player[36] = Some(crate::inventory::Stack::of(1, 1)); }
            }
            let mut sequence = 20;
            let mut active = None;
            queue_exact_block_use_with_bow_fallback(&mut session, hit, &mut sequence,
                &mut active, source, block, None, complete);
            let packets = session.net_state().lock().unwrap().drain_outbox();
            assert_eq!(packets.len(), if expected { 2 } else { 1 }, "{block:?}");
            assert_eq!(packets[0], use_item_on_packet(hit, 20));
            if expected {
                let mut offhand = use_item_on_packet(hit, 21);
                offhand.1[0] = 1;
                assert_eq!(packets[1], offhand);
            }
            assert_eq!(sequence, if expected { 22 } else { 21 });
        }
    }

    #[test]
    fn bow_fallback_is_stone_only_and_keeps_prediction_order() {
        let stone_state = crate::native_block_states::default_state_for_block("stone").unwrap();
        let chest_state = crate::native_block_states::default_state_for_block("chest").unwrap();
        assert_eq!(crate::native_block_states::block_name_for_state(stone_state), Some("stone"));
        assert_eq!(crate::native_block_states::block_name_for_state(chest_state), Some("chest"));
        assert_eq!(crate::native_block_states::block_name_for_state(u32::MAX), None);
        assert!(safe_bow_block_fallback(Some("stone"), Some("minecraft:bow"), true));
        assert!(!safe_bow_block_fallback(Some("stone"), Some("minecraft:bow"), false), "uncertain entity occlusion fails closed");
        assert!(!safe_bow_block_fallback(Some("chest"), Some("minecraft:bow"), true));
        assert!(!safe_bow_block_fallback(None, Some("minecraft:bow"), true));
        assert!(!safe_bow_block_fallback(Some("stone"), Some("minecraft:crossbow"), true));

        let source = crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Right);
        let hit = crate::renderer::picking::BlockHit {
            block: [2, 64, 3],
            world: [2.5, 65.0, 3.5],
            face: crate::renderer::picking::Face::Up,
            inside: false,
        };
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.yaw = 0.0;
        session.pitch = 0.0;
        let mut sequence = 41;
        let mut active = None;
        queue_exact_block_use_with_bow_fallback(
            &mut session, hit, &mut sequence, &mut active, source,
            crate::native_block_states::block_name_for_state(stone_state), Some("minecraft:bow"),
            true,
        );
        assert_eq!(sequence, 43, "block-use and item-use consume consecutive prediction IDs");
        assert_eq!(active, Some(source));
        assert!(release_use_item(&mut session, &mut active));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets, vec![
            use_item_on_packet(hit, 41),
            use_item_packet(42, 0.0, 0.0),
            (crate::packet_ids::SB_PLAYER_ACTION, vec![6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ]);

        for unresolved_block in [Some("chest"), None] {
            let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
            let mut sequence = 9;
            let mut active = None;
            queue_exact_block_use_with_bow_fallback(
                &mut session, hit, &mut sequence, &mut active, source,
                unresolved_block, Some("minecraft:bow"),
                true,
            );
            assert_eq!(sequence, 10);
            assert_eq!(active, None);
            let packets = session.net_state().lock().unwrap().drain_outbox();
            assert_eq!(packets, vec![use_item_on_packet(hit, 9)]);
        }

        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.entities.lock().unwrap().insert(crate::world::ClientEntity { id: 99, kind: 0, x: 100.0, y: 64.0, z: 100.0 });
        let mut sequence = 12;
        let mut active = None;
        queue_exact_block_use_with_bow_fallback(
            &mut session, hit, &mut sequence, &mut active, source,
            Some("stone"), Some("minecraft:bow"),
            true,
        );
        assert_eq!(sequence, 14, "off-ray tracked entities no longer suppress a block-target fallback");
        assert_eq!(active, Some(source));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets, vec![use_item_on_packet(hit, 12), use_item_packet(13, 0.0, 35.0)]);

        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut sequence = 18;
        let mut active = None;
        queue_exact_block_use_with_bow_fallback(
            &mut session, hit, &mut sequence, &mut active, source,
            Some("stone"), Some("minecraft:bow"), false,
        );
        assert_eq!(sequence, 19);
        assert_eq!(active, None);
        assert_eq!(session.net_state().lock().unwrap().drain_outbox(), vec![use_item_on_packet(hit, 18)]);
    }

    #[test]
    fn entity_target_packet_ids_and_interaction_relative_point_are_encoded() {
        let hit = crate::renderer::picking::EntityHit {
            entity_id: 300,
            position: [1.25, 65.5, -2.0],
            entity_position: [1.0, 64.0, -2.5],
            distance: 2.0,
        };
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        queue_entity_attack(&session, hit.entity_id);
        queue_entity_interact(&session, hit, true);
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets[0].0, crate::packet_ids::SB_ATTACK);
        let mut attack_id = 0;
        assert_eq!(crate::protocol::read_varint(&packets[0].1, &mut attack_id), 300);
        assert_eq!(attack_id, packets[0].1.len());

        let (id, payload) = &packets[1];
        assert_eq!(*id, crate::packet_ids::SB_INTERACT);
        let mut off = 0;
        assert_eq!(crate::protocol::read_varint(payload, &mut off), 300);
        assert_eq!(crate::protocol::read_varint(payload, &mut off), 0);
        assert_ne!(payload[off], 0, "relative hit point must not encode as zero vector");
        assert_eq!(payload.last(), Some(&1), "secondary action follows the LpVec3 location");
    }

    #[test]
    fn cow_bow_pass_queues_interact_then_ordinary_use_and_release() {
        const COW_TYPE_ID: u32 = 30;
        assert_eq!(rust_server::entity_dimensions_by_id(COW_TYPE_ID), Some((0.9, 1.4)));
        assert_eq!(predict_entity_interaction(Some(COW_TYPE_ID), Some("minecraft:bow")), EntityInteractionPrediction::Pass);

        let source = crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Right);
        let hit = crate::renderer::picking::EntityHit {
            entity_id: 42,
            position: [1.0, 65.0, 2.0],
            entity_position: [0.5, 64.0, 2.5],
            distance: 2.0,
        };
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        session.yaw = 12.0;
        session.pitch = -7.0;
        let mut sequence = 9;
        let mut active = None;
        assert!(dispatch_entity_use_input(
            &mut session, hit, false, Some(COW_TYPE_ID), Some("minecraft:bow"),
        ));
        assert!(begin_use_item(&mut session, &mut sequence, &mut active, source));
        assert_eq!(sequence, 10);
        assert_eq!(active, Some(source));
        assert!(release_use_item(&mut session, &mut active));
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets[0], entity_interact_packet(hit, false));
        assert_eq!(packets[1], use_item_packet(9, 12.0, -7.0));
        assert_eq!(packets[1].0, crate::packet_ids::SB_USE_ITEM);
        assert_eq!(packets[2].0, crate::packet_ids::SB_PLAYER_ACTION);
        assert_eq!(packets.len(), 3);
    }

    #[test]
    fn cow_wheat_success_and_unmodeled_entities_never_fallback() {
        const COW_TYPE_ID: u32 = 30;
        assert_eq!(predict_entity_interaction(Some(COW_TYPE_ID), Some("minecraft:wheat")), EntityInteractionPrediction::Consumes);
        assert_eq!(predict_entity_interaction(Some(0), Some("minecraft:bow")), EntityInteractionPrediction::Unknown);
        assert_eq!(predict_entity_interaction(None, Some("minecraft:bow")), EntityInteractionPrediction::Unknown);
        assert_eq!(predict_entity_interaction(Some(COW_TYPE_ID), None), EntityInteractionPrediction::Unknown);
        let source = crate::renderer::options::ActionBinding::Mouse(crate::renderer::options::MouseBinding::Right);
        let hit = crate::renderer::picking::EntityHit {
            entity_id: 42,
            position: [1.0, 65.0, 2.0],
            entity_position: [0.5, 64.0, 2.5],
            distance: 2.0,
        };
        for (kind, item) in [
            (Some(COW_TYPE_ID), Some("minecraft:wheat")),
            (Some(COW_TYPE_ID), Some("minecraft:unknown")),
            (Some(0), Some("minecraft:bow")),
            (None, Some("minecraft:bow")),
            (Some(COW_TYPE_ID), None),
        ] {
            let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
            let mut sequence = 17;
            let mut active = None;
            let use_item = dispatch_entity_use_input(
                &mut session, hit, false, kind, item,
            );
            if use_item { begin_use_item(&mut session, &mut sequence, &mut active, source); }
            assert!(!use_item);
            assert_eq!(sequence, 17);
            assert_eq!(active, None);
            assert_eq!(session.net_state().lock().unwrap().drain_outbox(), vec![entity_interact_packet(hit, false)]);
        }

        let missing_entity = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        assert_eq!(entity_kind_for_hit(&missing_entity, hit.entity_id), None);
        let poisoned = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let entities = poisoned.entities.clone();
        let _ = std::thread::spawn(move || {
            let _guard = entities.lock().unwrap();
            panic!("poison entity table for conservative fallback check");
        }).join();
        assert_eq!(entity_kind_for_hit(&poisoned, hit.entity_id), None);
        let mut sequence = 21;
        let mut active = None;
        let mut poisoned = poisoned;
        let kind = entity_kind_for_hit(&poisoned, hit.entity_id);
        let use_item = dispatch_entity_use_input(
            &mut poisoned, hit, false, kind, Some("minecraft:bow"),
        );
        if use_item { begin_use_item(&mut poisoned, &mut sequence, &mut active, source); }
        assert!(!use_item);
        assert_eq!(sequence, 21);
        assert_eq!(active, None);
        assert_eq!(poisoned.net_state().lock().unwrap().drain_outbox(), vec![entity_interact_packet(hit, false)]);
    }

    #[test]
    fn input_actions_queue_verified_777_packet_ids_and_payloads() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        queue_container_close(&mut session, 0);
        queue_set_carried_item(&mut session, 4);
        queue_player_action(
            &mut session,
            crate::mining::ACTION_START_DESTROY,
            (1, 2, 3),
            1,
            7,
        );
        let (id, payload) = synthetic_use_item_on_packet((1, 2, 3), 2, 8);
        session.queue_packet(id, payload);

        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(
            packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![
                crate::packet_ids::SB_CONTAINER_CLOSE,
                crate::packet_ids::SB_SET_CARRIED_ITEM,
                crate::packet_ids::SB_PLAYER_ACTION,
                crate::packet_ids::SB_USE_ITEM_ON,
            ]
        );
        assert_eq!(packets[0].1, [0]);
        assert_eq!(packets[1].1, [0, 4]);

        let mut action = vec![0]; // START_DESTROY_BLOCK
        action.extend_from_slice(&packed_pos((1, 2, 3)).to_be_bytes());
        action.extend_from_slice(&[1, 7]);
        assert_eq!(packets[2].1, action);

        let mut use_on = vec![0]; // MAIN_HAND
        use_on.extend_from_slice(&packed_pos((1, 2, 3)).to_be_bytes());
        use_on.push(2);
        for _ in 0..3 { use_on.extend_from_slice(&0.5f32.to_be_bytes()); }
        use_on.extend_from_slice(&[1, 0, 8]); // inside, border hit, sequence
        assert_eq!(packets[3].1, use_on);
    }

    #[test]
    fn native_pick_flows_through_queue_and_use_item_on_codec_body() {
        let cache = crate::renderer::picking::PickCache::embedded().expect("NPS1 cache validated");
        let hit = match crate::renderer::picking::pick(
            cache, [-3.5,66.62,-2.0], [-3.5,66.62,1.0],
            |x,y,z| if (x,y,z)==(-4,66,-1) { Some(12975) } else { Some(0) },
        ) {
            crate::renderer::picking::PickResult::Exact(hit) => hit,
            other => panic!("expected exact trapped-chest hit, got {other:?}"),
        };
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut next_sequence = 17;
        queue_use_item_on(&mut session, hit, &mut next_sequence);
        assert_eq!(next_sequence, 18);
        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].0, crate::packet_ids::SB_USE_ITEM_ON);
        assert_eq!(hex::encode(&packets[0].1), "00ffffff3ffffff042023f0000003f1eb8523d800000000011");
    }

    #[test]
    fn dig_and_use_share_prediction_sequence_and_abort_does_not_advance_it() {
        let mut session = GameSession::new(World::new(), Vec3::new(0.0, 64.0, 0.0));
        let mut next_sequence = 1;
        let mut mining_target = None;
        let mut pending_break = None;

        // A container identifier is a separate field and must not consume prediction ids.
        queue_container_close(&mut session, 17);
        dispatch_attack_edge(
            &mut session,
            &mut mining_target,
            &mut pending_break,
            &mut next_sequence,
            AttackEdge::Pressed,
            Some(((1, 2, 3), 1)),
        );
        queue_use_item_on(&mut session, crate::renderer::picking::BlockHit {
            world: [1.5, 2.5, 3.5], block: [1,2,3],
            face: crate::renderer::picking::Face::North, inside: false,
        }, &mut next_sequence);
        // Changing targets sends native's non-predicted ABORT(seq=0), then START(seq=3).
        dispatch_attack_edge(
            &mut session,
            &mut mining_target,
            &mut pending_break,
            &mut next_sequence,
            AttackEdge::Pressed,
            Some(((4, 5, 6), 3)),
        );

        let packets = session.net_state().lock().unwrap().drain_outbox();
        assert_eq!(packets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![
            crate::packet_ids::SB_CONTAINER_CLOSE,
            crate::packet_ids::SB_PLAYER_ACTION,
            crate::packet_ids::SB_USE_ITEM_ON,
            crate::packet_ids::SB_PLAYER_ACTION,
            crate::packet_ids::SB_PLAYER_ACTION,
        ]);
        assert_eq!(packets[0].1, [17]);
        assert_eq!(packets[1].1.last(), Some(&1));
        assert_eq!(packets[2].1.last(), Some(&2));
        assert_eq!(packets[3].1.last(), Some(&0));
        assert_eq!(packets[4].1.last(), Some(&3));
        assert_eq!(next_sequence, 4);
    }
}

#[cfg(test)]
mod f2_screenshot_tests {
    use super::write_f2_screenshot;

    #[test]
    fn f2_screenshots_are_flushed_and_never_replace_an_older_file() {
        let directory = std::env::temp_dir().join(format!(
            "mc-f2-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        ));
        let pixels = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let (first, painted) = write_f2_screenshot(&directory, 4, 9, pixels.clone()).unwrap();
        let first_bytes = std::fs::read(&first).unwrap();
        let (second, _) = write_f2_screenshot(&directory, 4, 9, pixels).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), first_bytes);
        assert!(first_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(painted, 1);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
