//! Tests the production texture-content state without compiling the Windows
//! D3D12 crate on a different host. The cases are defined beside that state;
//! this harness intentionally contains no duplicate implementation.
//!
//! rustc --edition=2024 --test crates/victory-gpu/tests/texture_content_portable.rs
//! Run the resulting executable. This checks CPU-side state, not GPU uploads.

#[path = "../src/texture/content.rs"]
mod content;
