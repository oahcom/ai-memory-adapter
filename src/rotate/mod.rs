//! Session rotation and durable state-pack recovery.

pub mod fuse;
pub mod handoff;
pub mod policy;
pub mod shard;
pub mod state_pack;
pub mod store;
pub mod trigger;

pub const ROTATION_SCHEMA_VERSION: &str = "0.1";
pub const MAX_STATE_RECORD_BYTES: usize = 8192;
pub const MAX_HANDOFF_BYTES: usize = 2048;
pub const MAX_REQUEST_FRAME_BYTES: usize = 65536;
pub const MAX_METADATA_PROPERTIES: usize = 128;
