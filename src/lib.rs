//! What the terminal client (`src/main.rs`) and the desktop app (`desktop/`)
//! share: configuration and sign-in, the REST and streaming clients, and the
//! local execution of an agent's commands. Nothing in here draws a UI.

pub mod api;
pub mod auth;
pub mod browser;
pub mod cache;
pub mod config;
pub mod hooks;
pub mod jobs;
pub mod local;
pub mod local_models;
pub mod local_work;
pub mod model_servers;
pub mod mcp;
pub mod mcp_auth;
pub mod own_tools;
pub mod pack;
pub mod project;
pub mod pulse;
pub mod wsync;
