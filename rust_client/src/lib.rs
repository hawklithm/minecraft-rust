//! Minecraft 26.3 (protocol 777) client protocol/network surface, replicated 1:1
//! from the rust_server codec (A1 decision, CLIENT_SERVER_TASKLIST.md §1). The
//! client now speaks the same 26.3 line format as rust_server so it can connect
//! to the real 26.3 server and receive world data.
//!
//! Modules:
//!  - `protocol`: 26.3 varint-framed packets, varint-UTF8 strings, byte arrays,
//!    varint/varint64, persistent CFB8, zlib compression.
//!  - `client`:   26.3 connection state machine (handshake -> login ->
//!                encryption -> compression -> finished -> acknowledged ->
//!                configuration -> finish_configuration -> game phase first
//!                batch + chunk batch + entity sync).
//!  - `mock_server`: a 26.3 mock server that verifies the client byte-for-byte.

pub mod cfb8;
mod session_auth;
pub mod client;
pub mod chat;
pub mod game;
pub mod statistics;
pub mod maps;
pub mod packet_ids;
pub mod inventory;
pub(crate) mod native_block_states;
pub mod creative_catalog;
pub mod item_damage_data;
pub mod lang;
pub mod integrated_server;
pub mod local_worlds;
pub mod lang_data;
pub mod mining;
pub mod level_loading;
pub mod physics;
pub mod protocol;
pub mod world;
pub mod renderer;
pub mod audio;

// pyronyx 0.5 declares vkGetInstanceProcAddr as an external symbol but only
// links the Windows Vulkan import library when VULKAN_SDK is set. Resolve the
// real system loader export at runtime so Windows builds don't require the
// SDK's import library to be present on the developer machine.
#[cfg(target_os = "windows")]
mod vulkan_loader;

pub use client::MinecraftClient;
