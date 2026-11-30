//! Contracts between modules: traits that one module provides through `StartContext::provide` and other
//! modules obtain through `require` (AI, mail sending, file storage, personal data, the object registry).
//!
//! Step 33+ adds more here: `payment`, `einvoice`, `identity`, `sms`, `entitlement`.

pub mod accounts;
pub mod ai;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod analytics;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod blocks;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod einvoice;
pub mod identity;
pub mod mail;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod moderation;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod payment;
pub mod privacy;
pub mod provider;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod push;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod report;
pub mod resource;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod sms;
pub mod storage;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod store;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod voice;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod zns;
