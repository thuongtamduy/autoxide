//! Contracts between modules: traits that one module provides through `StartContext::provide` and other
//! modules obtain through `require` (mail sending, file storage, personal data, the object registry).

pub mod accounts;
pub mod content;
pub mod inbound;
pub mod mail;
pub mod privacy;
pub mod provider;
pub mod push;
pub mod resource;
pub mod sms;
pub mod storage;
