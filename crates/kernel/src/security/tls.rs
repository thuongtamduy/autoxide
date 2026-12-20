//! The program's TLS: rustls with the `aws-lc-rs` crypto provider, the only provider compiled in.
//!
//! `aws-lc-rs` offers the post-quantum hybrid key exchange X25519MLKEM768 first, then P-384, X25519 and P-256. The
//! HTTP client and SMTP use the process-wide default provider and fall back to `aws-lc-rs` when none is installed; the
//! database driver always builds its own `aws-lc-rs` provider. [`install_crypto_provider`] is therefore optional: it
//! pins the process default explicitly, and calling it again is cheap.

use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::default_provider;

/// Installs `aws-lc-rs` as rustls's default provider for the process. Safe to call many times, from many threads;
/// when a provider already exists it is left unchanged.
pub fn install_crypto_provider() {
    if CryptoProvider::get_default().is_none() {
        // Mất lượt với thread khác thì `install_default` trả `Err` và giữ provider của thread kia — đều là `aws-lc-rs`
        // (bản dựng chỉ có một provider) — nên bỏ qua lỗi là đúng (rustls cũng làm vậy khi tự cài).
        let _ = default_provider().install_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::NamedGroup;
    use rustls::crypto::aws_lc_rs::{DEFAULT_CIPHER_SUITES, DEFAULT_KX_GROUPS};
    use std::sync::Arc;

    #[test]
    fn cai_provider_aws_lc_rs_mot_lan() {
        install_crypto_provider();
        install_crypto_provider();
        let provider = CryptoProvider::get_default().expect("provider installed");
        // Provider đã cài là `aws-lc-rs`: đúng bộ cipher suite và nhóm trao đổi khoá mặc định của nó, cùng thứ tự.
        assert_eq!(
            provider.cipher_suites.iter().map(|s| s.suite()).collect::<Vec<_>>(),
            DEFAULT_CIPHER_SUITES.iter().map(|s| s.suite()).collect::<Vec<_>>()
        );
        assert_eq!(
            provider.kx_groups.iter().map(|g| g.name()).collect::<Vec<_>>(),
            DEFAULT_KX_GROUPS.iter().map(|g| g.name()).collect::<Vec<_>>()
        );
        // Trao đổi khoá hậu lượng tử đứng đầu (client gửi key share của nhóm này trước), các nhóm cổ điển vẫn còn
        // cho máy chủ chưa hỗ trợ.
        assert_eq!(
            provider.kx_groups.iter().map(|g| g.name()).collect::<Vec<_>>(),
            [
                NamedGroup::X25519MLKEM768,
                NamedGroup::secp384r1,
                NamedGroup::X25519,
                NamedGroup::secp256r1
            ]
        );
        // Bản dựng thường, không phải FIPS: chế độ FIPS cần feature `fips` của rustls; khi đó aws-lc-rs link
        // `aws-lc-fips-sys` (dựng bằng CMake + Go) thay `aws-lc-sys` (docs/DECISIONS.md, mục TLS). Bật feature đó thì
        // test này đỏ, nhắc sửa cả chỗ này.
        assert!(!provider.fips());
        // Cấu hình hợp lệ: rustls dựng được client với cả TLS 1.2 và 1.3 (phiên bản mặc định).
        rustls::ClientConfig::builder_with_provider(Arc::clone(provider))
            .with_protocol_versions(rustls::DEFAULT_VERSIONS)
            .expect("provider hợp với TLS 1.2 và 1.3");
    }

    #[test]
    fn trao_doi_khoa_hau_luong_tu_chay_that() {
        let provider = default_provider();
        let group = provider
            .kx_groups
            .iter()
            .find(|g| g.name() == NamedGroup::X25519MLKEM768)
            .expect("X25519MLKEM768 có trong provider");
        // Client mở trao đổi khoá, máy chủ đóng gói (ML-KEM là KEM: phần của máy chủ phụ thuộc phần của client), client
        // hoàn tất: hai bên ra cùng một bí mật chung — chứng minh `aws-lc-rs` làm được ML-KEM trên máy này.
        let client = group.start().expect("client key share");
        let server = group.start_and_complete(client.pub_key()).expect("server key share");
        assert_eq!(server.group, NamedGroup::X25519MLKEM768);
        let client_secret = client.complete(&server.pub_key).expect("client completes");
        assert_eq!(client_secret.secret_bytes(), server.secret.secret_bytes());
        // Bí mật lai = ML-KEM-768 (32 byte) nối X25519 (32 byte).
        assert_eq!(client_secret.secret_bytes().len(), 64);
    }
}
