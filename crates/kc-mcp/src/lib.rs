//! MCP (Model Context Protocol): a client, so the agent can use any MCP server's tools, and a server, so
//! Kairos or Claude can drive Kairos Code.

pub mod client;
pub mod config;
pub mod server;
pub mod tools;

pub use client::Client;
pub use config::ServerConfig;
pub use tools::McpSet;
