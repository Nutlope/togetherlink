//! Pure-Rust `TogetherLink` CLI/gateway integration, progressive-disclosure Together AI skills
//! engine, validator, and stdio MCP server for Antigravity (`agy`), Cursor, Claude Code,
//! Codex, `OpenCode`, and Pi.

#![forbid(unsafe_code)]

pub mod config;
pub mod doctor;
pub mod gateway;
pub mod install;
pub mod launcher;
pub mod mcp;
pub mod skills;
pub mod validate;
