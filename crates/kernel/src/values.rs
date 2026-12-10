//! Shared value types: currency codes, email, the API's public URL, a template builder, time.

pub mod currency;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod email;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod phone;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod public_url;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod template;
pub mod time;
