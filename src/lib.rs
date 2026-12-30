//! Offline Alladin reference implementation. Input data must be confirmed.
pub mod analysis;
pub mod archive;
pub mod context;
pub use archive::market::engine;
pub mod bands;
pub mod episodes;
pub mod frames;
pub mod geometry;
pub mod plan;
pub mod portfolio;
pub mod risk;
pub use archive::market::study;
pub mod desk;
pub mod research;
pub mod training;
