//! Core library for LoreForge.
//!
//! Every LoreForge binary (desktop app, CLI, content server) depends on this crate so that they
//! share one implementation of each service: [`library`] for books and Calibre libraries,
//! [`text`] and [`dates`] for the rules Calibre applies to metadata values, and [`telemetry`]
//! for logging.

pub mod dates;
pub mod library;
pub mod telemetry;
pub mod text;
