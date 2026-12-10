//! Shared code for every WOAH service and tool.
//!
//! - [`topology`]: which database node holds which fragment (`topology.toml`)
//! - [`static_data`]: skills, entity templates and zones copied to every realm DB
//! - [`game`]: XP curve and training rules
//! - [`db`]: connection pools, sync-standby wait, static-data checksum
//! - [`password`]: Argon2 password hashing

pub mod db;
pub mod game;
pub mod password;
pub mod static_data;
pub mod topology;
