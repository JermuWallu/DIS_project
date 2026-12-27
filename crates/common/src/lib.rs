//! Shared code for every WOAH service and tool.
//!
//! - [`topology`]: which database node holds which fragment (`topology.toml`)
//! - [`static_data`]: skills, entity templates and zones copied to every realm DB
//! - [`game`]: XP curve and training rules
//! - [`db`]: connection pools, sync-standby wait, static-data checksum
//! - [`backup`]: encrypted backups of a database, and restoring them
//! - [`cluster`]: a primary and its standby, and the failover between them
//! - [`characters`]: deleting the characters of accounts that are gone
//! - [`password`]: Argon2 password hashing
//! - [`auth`]: roles, the strictly-higher rule, JWT, email masking, sign-up validation
//! - [`extract`]: the `AuthUser` axum extractor
//! - [`error`]: `AppError`, the HTTP error type of every service
//! - [`api`]: JSON request/response bodies shared with the client
//! - [`map`]: the 2D town's tiles
//! - [`packet`]: the packets with everybody's positions
//! - [`world_msg`]: the other messages of the 2D world
//! - [`udp`]: the player's end of the UDP line
//! - [`world_client`]: the player's side of the connection

pub mod api;
pub mod auth;
pub mod backup;
pub mod characters;
pub mod cluster;
pub mod db;
pub mod error;
pub mod extract;
pub mod game;
pub mod map;
pub mod packet;
pub mod password;
pub mod static_data;
pub mod topology;
pub mod udp;
pub mod world_client;
pub mod world_msg;
