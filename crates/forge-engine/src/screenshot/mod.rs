//! Screenshots of Forge routes and app instances in a headless browser (docs/screenshots.md,
//! docs/design/screenshots-and-app-instances.md part A).
//!
//! Imports only `types`, `util` and `process`: callers give a URL, the one allowed origin, the extra
//! headers for that origin, the capture marker and the options.

pub mod policy;
pub mod ws;

#[cfg(test)]
mod tests;
