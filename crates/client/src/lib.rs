//! WOAH desktop client (Part 1 §2.2: "the game is used through a desktop client").
//!
//! - [`api`]: blocking HTTP calls to the account service and game servers
//! - [`task`]: runs those calls on worker threads so the UI never blocks
//! - [`theme`]: colours and the "database badge" from the mock-ups
//! - [`screens`]: the screens of Figures 1–4; [`player_search`]: finding a player in Figure 3
//! - [`emails`]: the emails offered on the login screen; [`logo`]: the game's logo and icon
//! - [`sprites`], [`world_view`]: the 2D town; [`entities`]: the people and monsters in it;
//!   [`town_map`]: all of it at once, for the world editor;
//!   [`crystals`], [`sparks`]: its databases, for admins; [`requests`]: what others ask the player
//! - [`friends`]: the friends and who of them is online; [`guild`]: the character's guild
//! - [`app`]: the eframe application that switches between screens

pub mod api;
pub mod app;
pub mod crystals;
pub mod emails;
pub mod entities;
pub mod friends;
pub mod guild;
pub mod logo;
pub mod player_search;
pub mod requests;
pub mod screens;
pub mod sparks;
pub mod sprites;
pub mod task;
pub mod theme;
pub mod town_map;
#[cfg(test)]
mod ui_test;
pub mod world_view;
