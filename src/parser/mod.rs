pub const SUPPORTED_EXTENSIONS: [&str; 6] = ["gp5", "gp4", "gp3", "gpx", "gp", "gtp"];

pub mod gp12;
pub mod gp345;
pub mod gp67;
pub mod model;
mod parse;
#[cfg(test)]
pub(crate) mod song_parser_tests;

// Top-level parsing entry point (dispatches by container format).
pub use parse::parse_gp_data;
