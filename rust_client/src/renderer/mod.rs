//! C3 rendering surface. C3-1 Vulkan RHI (instance + device + swapchain +
//! render pass); C3-2 pipeline + shaders; C3-3 greedy meshing + lighting +
//! textures; C3-4 integration (connect to rust_server, render chunk,
//! screenshot to work/). See work/FINDINGS_LEDGER.md E50/E51/E52.

pub mod rhi;
pub mod pipeline;
pub mod atlas;
pub mod lighter;
pub mod mesher;
pub mod faces;
pub mod shapes;
pub mod skip;
pub mod frame;
pub mod hud;
pub mod font;
pub mod font_atlas;
pub mod item_icons;
pub mod item_tints;
mod font_gpu;
pub mod screens;
pub mod options;
pub mod servers;
pub mod session_state;
pub mod window;
pub mod visual_shapes;
pub mod picking;
pub mod selection_outline;
