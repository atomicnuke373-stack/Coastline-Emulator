//! Exercises the production CSV state and its failure handling without compiling
//! the Windows D3D12 crate. It does not claim GPU event-attribution validation.
//!
//! rustc --edition=2024 --test crates/victory-gpu/tests/render_health_portable.rs

#[path = "../src/render_health.rs"]
mod render_health;
