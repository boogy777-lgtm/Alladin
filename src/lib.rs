//! Offline Alladin reference implementation. Input data must be confirmed.
pub mod analysis;
pub mod archive;
pub use archive::market::engine;
pub mod frames;
pub mod plan;
pub mod portfolio;
pub mod risk;
