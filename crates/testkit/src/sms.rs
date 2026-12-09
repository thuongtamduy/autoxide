//! Fake SMS provider for tests.

use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::sms::{SmsMessage, SmsReceipt, SmsSender};

/// Fake SMS sender: keeps every message in memory. Needs the feature `unstable`.
#[derive(Default)]
#[non_exhaustive]
pub struct FakeSmsSender {
    pub sent: Mutex<Vec<SmsMessage>>,
}

impl FakeSmsSender {
    pub fn new() -> Self {
        FakeSmsSender::default()
    }

    /// Body of the last message sent to number `to` (E.164).
    pub fn last_text(&self, to: &str) -> Option<String> {
        self.sent
            .lock()
            .ok()?
            .iter()
            .rev()
            .find(|message| message.to.as_str() == to)
            .map(|message| message.text.clone())
    }
}

#[async_trait::async_trait]
impl SmsSender for FakeSmsSender {
    fn provider(&self) -> &'static str {
        "fake"
    }

    async fn send(&self, message: SmsMessage) -> Result<SmsReceipt, Error> {
        let reference = format!("fake_sms_{}", message.reference);
        if let Ok(mut sent) = self.sent.lock() {
            sent.push(message);
        }
        Ok(SmsReceipt::new(reference))
    }
}
