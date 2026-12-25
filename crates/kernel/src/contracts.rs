//! Contracts between modules: traits that one module provides through `StartContext::provide` and other
//! modules obtain through `require` (mail sending, file storage, personal data, the object registry).

#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod accounts;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod content;
pub mod mail;
pub mod privacy;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod provider;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod push;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod resource;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod sms;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod storage;
