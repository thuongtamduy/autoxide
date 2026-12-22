//! The experimental part around [`SpamGuard`](super::SpamGuard): its plug-in points (the challenge a browser solves, the
//! content classifier; the defaults ask for nothing), the token it issues and a hash to detect duplicates.

use crate::error::Error;
use crate::http::ClientInfo;
use crate::time::Timestamp;

/// Result of a challenge (proof-of-work, CAPTCHA…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChallengeOutcome {
    Passed,
    /// No solution was sent although the challenge is required.
    Missing,
    Failed,
    /// The provider could not be reached.
    Unavailable,
}

/// Plug-in point for an anti-bot challenge. There is no challenge by default (`NoChallenge`).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait ChallengeVerifier: Send + Sync {
    /// Challenge parameters sent to the browser along with the form token; `None` when there is no challenge.
    /// `binding` (the form token's nonce) ties the challenge to exactly that token, so one solution cannot be
    /// reused.
    async fn challenge(
        &self,
        scope: &str,
        binding: &str,
    ) -> Result<Option<serde_json::Value>, Error>;
    /// Verifies the challenge `solution` for `scope` and the form token with nonce `binding`.
    async fn verify(
        &self,
        scope: &str,
        binding: &str,
        solution: Option<&str>,
    ) -> Result<ChallengeOutcome, Error>;
}

/// No challenge: every submission passes this step.
pub(crate) struct NoChallenge;

#[async_trait::async_trait]
impl ChallengeVerifier for NoChallenge {
    async fn challenge(&self, _: &str, _: &str) -> Result<Option<serde_json::Value>, Error> {
        Ok(None)
    }

    async fn verify(
        &self,
        _scope: &str,
        _binding: &str,
        _solution: Option<&str>,
    ) -> Result<ChallengeOutcome, Error> {
        Ok(ChallengeOutcome::Passed)
    }
}

/// Conclusion of the content classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Classification {
    Ham,
    Spam,
    /// The classifier could not be reached.
    Unavailable,
}

/// Plug-in point for a content classifier (e.g. Akismet). None by default (`NoClassifier`).
#[async_trait::async_trait]
pub trait ContentClassifier: Send + Sync {
    async fn classify(
        &self,
        scope: &str,
        content: &str,
        email: Option<&str>,
        client: &ClientInfo,
    ) -> Result<Classification, Error>;
}

/// No classification: all content is "not spam".
pub(crate) struct NoClassifier;

#[async_trait::async_trait]
impl ContentClassifier for NoClassifier {
    async fn classify(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &ClientInfo,
    ) -> Result<Classification, Error> {
        Ok(Classification::Ham)
    }
}

/// A form token just issued to the website.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IssuedToken {
    pub token: String,
    pub expires_at: Timestamp,
    /// A submission sent earlier than this is held back.
    pub submit_after: Timestamp,
    /// Challenge parameters, if there is a challenge.
    pub challenge: Option<serde_json::Value>,
}

/// Hashes content so a module can detect duplicates on its own table: strips extra whitespace, lowercases, then
/// SHA-256.
pub fn content_hash(text: &str) -> String {
    let normalized: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    crate::secret::sha256(&normalized.join(" "))
}
