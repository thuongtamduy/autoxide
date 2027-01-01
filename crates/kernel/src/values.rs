//! Shared value types: currency codes, email, the API's public URL, a template builder, time.

pub mod currency;
pub mod email;
#[cfg(feature = "unstable")]
pub mod phone;
pub mod public_url;
pub mod template;
pub mod template_variable;
pub mod time;
