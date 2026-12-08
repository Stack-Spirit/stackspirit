//! Session capsules and harness switching.

pub mod asif;
pub mod bridge;
pub mod bundle;
pub mod capsule;
pub mod compaction;
pub mod context_telemetry;
pub mod importer;
pub mod recovery;
pub mod remote;
pub mod seed;
pub mod service;
pub mod switch;

pub use crate::surface::ResumeContext;
