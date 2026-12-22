mod cache_aligner;
mod caveman;
mod gearbox;
mod json_crusher;
mod log_compressor;
mod logging;
mod model_fallback;
mod model_retirement;
mod pixel_press;

pub use cache_aligner::CacheAligner;
pub use caveman::{Caveman, CavemanDirection, CavemanTransformer, LlmTransformer};
pub use gearbox::{Gearbox, GearboxState, NEUTRAL};
pub use json_crusher::JsonCrusher;
pub use log_compressor::LogCompressor;
pub use logging::Logging;
pub use model_fallback::ModelFallback;
pub use model_retirement::ModelRetirement;
pub use pixel_press::PixelPress;

/// "user" or "system/user", for descriptions.
fn role_names(roles: &[String]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for role in roles {
        if !names.iter().any(|name| name.eq_ignore_ascii_case(role)) {
            names.push(role);
        }
    }
    names.join("/")
}

fn has_role(roles: &[String], role: Option<&str>) -> bool {
    role.is_some_and(|role| roles.iter().any(|r| r.eq_ignore_ascii_case(role)))
}

fn length(text: &str) -> usize {
    text.chars().count()
}
