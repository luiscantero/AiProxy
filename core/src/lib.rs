//! The AiProxy engine: a local proxy that offers GitHub Copilot and OpenAI-compatible providers
//! through OpenAI- and Ollama-shaped APIs.
//!
//! Both front ends, the command line and the desktop app, are thin layers over [`server::App`].

pub mod auth;
pub mod error;
pub mod logging;
pub mod models;
pub mod options;
pub mod pipeline;
pub mod server;
