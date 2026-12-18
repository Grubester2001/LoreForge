//! Core library for LoreForge.
//!
//! Every LoreForge binary (desktop app, CLI, content server) depends on this crate so that they
//! share one implementation of each service. Phase 0 provides [`telemetry`]; the library
//! database, metadata and job services land here in later phases.

pub mod telemetry;
