//! Shared value types: money, decimal numbers for calculation, email, the API's public URL, a template builder, time.

#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod email;
pub mod money;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod phone;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod public_url;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod template;
pub mod time;
