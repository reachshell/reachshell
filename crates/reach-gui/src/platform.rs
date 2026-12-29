//! What differs between the systems.

/// Named in the manifest for its feature alone: `eframe` draws through it.
#[cfg(windows)]
use wgpu as _;
