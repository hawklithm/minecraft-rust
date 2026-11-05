//! Minecraft 1.7.10 (Eldaria) client protocol/network surface, replicated 1:1 from
//! the decompiled source at D:/workspace/client (see work/CLIENT_FINDINGS.md).
//!
//! Modules:
//!  - `protocol`: 3-byte frame, old-style string, blob, varint, persistent CFB8.
//!  - `client`:   connection state machine (handshake -> login -> encryption ->
//!                compression -> login-success -> play + Eldaria custom channel).

pub mod cfb8;
pub mod client;
pub mod protocol;

pub use client::MinecraftClient;
