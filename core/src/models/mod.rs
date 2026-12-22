//! Everything the proxy knows about models: ranking, versions, routing and retirement.

pub mod priority;
pub mod reasoning_effort;
pub mod replacement;
pub mod resolver;
pub mod retired;
pub mod successor;

const SEPARATORS: [char; 5] = ['-', '_', ':', '/', ' '];
