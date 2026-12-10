//! The program's TLS: rustls with the `ring` crypto provider.
//!
//! The HTTP client (`reqwest`, used by the OTLP exporter and the S3 file store) is built with rustls WITHOUT a
//! provider, so that a second crypto library (aws-lc-rs) is not pulled in. Therefore the provider must be
//! installed for the whole process before the first client is built; wherever a client is built, call
//! [`install_crypto_provider`] first.

/// Installs `ring` as rustls's default provider for the process. Safe to call many times, from many
/// threads; when a provider already exists it is left unchanged.
pub fn install_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // `ClientConfig::builder()` cài provider mà feature của rustls chỉ đích danh (ở đây chỉ bật `ring`) làm mặc
        // định của tiến trình; mất lượt với thread khác thì giữ provider của thread kia — đều là `ring`.
        // Không gọi `rustls::crypto::ring::default_provider()`: hàm đó deprecated từ rustls 0.23.48 (lý do: `ring`
        // không có thuật toán hậu lượng tử). Test dưới chặn trường hợp feature của rustls thôi chỉ đích danh `ring`.
        drop(rustls::ClientConfig::builder());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cai_provider_ring_mot_lan() {
        install_crypto_provider();
        install_crypto_provider();
        let provider = rustls::crypto::CryptoProvider::get_default().expect("provider installed");
        // Bộ cipher suite của provider `ring` của rustls.
        assert_eq!(provider.cipher_suites.len(), rustls::crypto::ring::DEFAULT_CIPHER_SUITES.len());
    }
}
