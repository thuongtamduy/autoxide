//! The program's TLS: rustls with the `ring` crypto provider.
//!
//! The HTTP client (`reqwest`, used by the OTLP exporter and the S3 file store) is built with rustls WITHOUT a
//! provider, so that a second crypto library (aws-lc-rs) is not pulled in. Therefore the provider must be
//! installed for the whole process before the first client is built; wherever a client is built, call
//! [`install_crypto_provider`] first.

use rustls::SignatureScheme;
use rustls::crypto::ring::{DEFAULT_CIPHER_SUITES, DEFAULT_KX_GROUPS, sign};
use rustls::crypto::{
    CryptoProvider, GetRandomFailed, KeyProvider, SecureRandom, WebPkiSupportedAlgorithms,
};
use rustls::pki_types::PrivateKeyDer;
use rustls::sign::SigningKey;
use std::sync::Arc;
use webpki::ring as alg;
use zeroize::Zeroizing;

/// Installs `ring` as rustls's default provider for the process. Safe to call many times, from many
/// threads; when a provider already exists it is left unchanged.
pub fn install_crypto_provider() {
    if CryptoProvider::get_default().is_none() {
        // Mất lượt với thread khác thì `install_default` trả `Err` và giữ provider của thread kia — đều là `ring` —
        // nên bỏ qua lỗi là đúng (rustls cũng làm vậy khi tự cài).
        let _ = ring_provider().install_default();
    }
}

// Provider `ring` ghép từ các mảnh công khai của rustls, giống hệt `rustls::crypto::ring::default_provider()` (rustls
// 0.23.49, `src/crypto/ring/mod.rs`). Vì sao tự ghép: rustls deprecated `ring::default_provider()` từ 0.23.48 (lý do:
// `ring` không có thuật toán hậu lượng tử) và `ClientConfig::builder()` / `ServerConfig::builder()` từ 0.23.49 (đường
// cài provider theo feature) — không còn hàm công khai nào dựng sẵn provider `ring` mà không deprecated. Đổi sang
// aws-lc-rs là đổi thư viện mật mã (thêm crate C lớn), nên giữ `ring` và tự ghép. Nâng rustls thì đối chiếu lại với
// nguồn của `default_provider()` ở bản mới.
fn ring_provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: DEFAULT_CIPHER_SUITES.to_vec(),
        kx_groups: DEFAULT_KX_GROUPS.to_vec(),
        signature_verification_algorithms: SUPPORTED_SIG_ALGS,
        secure_random: &Ring,
        key_provider: &Ring,
    }
}

// Nguồn ngẫu nhiên và nạp khoá riêng bằng `ring`, chép từ kiểu `Ring` (riêng tư) của rustls.
#[derive(Debug)]
struct Ring;

impl SecureRandom for Ring {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        // `use … as _`: chỉ cần method `fill` của trait, không cần tên trait (trùng tên `SecureRandom` của rustls).
        use ring::rand::SecureRandom as _;
        ring::rand::SystemRandom::new().fill(buf).map_err(|_| GetRandomFailed)
    }
}

impl KeyProvider for Ring {
    fn load_private_key(
        &self,
        key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn SigningKey>, rustls::Error> {
        // `Zeroizing`: xoá byte khoá khỏi bộ nhớ khi biến ra khỏi phạm vi (drop), như rustls làm.
        sign::any_supported_type(&Zeroizing::new(key_der))
    }
}

// Thuật toán kiểm chữ ký chứng chỉ và ánh xạ từ `SignatureScheme` của TLS — chép nguyên `SUPPORTED_SIG_ALGS` (riêng tư)
// trong `src/crypto/ring/mod.rs` của rustls 0.23.49, cùng thứ tự.
static SUPPORTED_SIG_ALGS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        alg::ECDSA_P256_SHA256,
        alg::ECDSA_P256_SHA384,
        alg::ECDSA_P384_SHA256,
        alg::ECDSA_P384_SHA384,
        alg::ED25519,
        alg::RSA_PSS_2048_8192_SHA256_LEGACY_KEY,
        alg::RSA_PSS_2048_8192_SHA384_LEGACY_KEY,
        alg::RSA_PSS_2048_8192_SHA512_LEGACY_KEY,
        alg::RSA_PKCS1_2048_8192_SHA256,
        alg::RSA_PKCS1_2048_8192_SHA384,
        alg::RSA_PKCS1_2048_8192_SHA512,
        alg::RSA_PKCS1_2048_8192_SHA256_ABSENT_PARAMS,
        alg::RSA_PKCS1_2048_8192_SHA384_ABSENT_PARAMS,
        alg::RSA_PKCS1_2048_8192_SHA512_ABSENT_PARAMS,
    ],
    mapping: &[
        // TLS 1.2 không cố định đường cong theo `SignatureScheme`; TLS 1.3 thì có.
        (SignatureScheme::ECDSA_NISTP384_SHA384, &[alg::ECDSA_P384_SHA384, alg::ECDSA_P256_SHA384]),
        (SignatureScheme::ECDSA_NISTP256_SHA256, &[alg::ECDSA_P256_SHA256, alg::ECDSA_P384_SHA256]),
        (SignatureScheme::ED25519, &[alg::ED25519]),
        (SignatureScheme::RSA_PSS_SHA512, &[alg::RSA_PSS_2048_8192_SHA512_LEGACY_KEY]),
        (SignatureScheme::RSA_PSS_SHA384, &[alg::RSA_PSS_2048_8192_SHA384_LEGACY_KEY]),
        (SignatureScheme::RSA_PSS_SHA256, &[alg::RSA_PSS_2048_8192_SHA256_LEGACY_KEY]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[alg::RSA_PKCS1_2048_8192_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[alg::RSA_PKCS1_2048_8192_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[alg::RSA_PKCS1_2048_8192_SHA256]),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivatePkcs8KeyDer;

    #[test]
    fn cai_provider_ring_mot_lan() {
        install_crypto_provider();
        install_crypto_provider();
        let provider = CryptoProvider::get_default().expect("provider installed");
        let names =
            |p: &CryptoProvider| p.cipher_suites.iter().map(|s| s.suite()).collect::<Vec<_>>();
        // Đúng bộ cipher suite và nhóm trao đổi khoá mặc định của provider `ring` của rustls, cùng thứ tự.
        assert_eq!(
            names(provider),
            DEFAULT_CIPHER_SUITES.iter().map(|s| s.suite()).collect::<Vec<_>>()
        );
        assert_eq!(
            provider.kx_groups.iter().map(|g| g.name()).collect::<Vec<_>>(),
            DEFAULT_KX_GROUPS.iter().map(|g| g.name()).collect::<Vec<_>>()
        );
        assert!(!provider.fips());
    }

    // Tả một thuật toán kiểm chữ ký bằng tên độc lập với bảng ở trên: loại khoá + thuật toán chữ ký (so theo mã định
    // danh ASN.1 của `pki_types::alg_id`) + số bit RSA tối thiểu (lấy từ `Debug` của `ring`). Tráo hay thay một mục
    // trong `SUPPORTED_SIG_ALGS` thì chuỗi đổi và test đỏ. `ring` đổi dạng `Debug` thì test cũng đỏ (không xanh nhầm):
    // khi đó sửa `describe`, không sửa bảng mong đợi.
    fn describe(algorithm: &dyn rustls::pki_types::SignatureVerificationAlgorithm) -> String {
        use rustls::pki_types::alg_id as id;
        let known = [
            ("ECDSA_P256", id::ECDSA_P256),
            ("ECDSA_P384", id::ECDSA_P384),
            ("ECDSA_SHA256", id::ECDSA_SHA256),
            ("ECDSA_SHA384", id::ECDSA_SHA384),
            ("ED25519", id::ED25519),
            ("RSA", id::RSA_ENCRYPTION),
            ("PKCS1_SHA256", id::RSA_PKCS1_SHA256),
            ("PKCS1_SHA384", id::RSA_PKCS1_SHA384),
            ("PKCS1_SHA512", id::RSA_PKCS1_SHA512),
            ("PSS_SHA256", id::RSA_PSS_SHA256),
            ("PSS_SHA384", id::RSA_PSS_SHA384),
            ("PSS_SHA512", id::RSA_PSS_SHA512),
        ];
        let name = |wanted: rustls::pki_types::AlgorithmIdentifier| {
            for (label, known) in &known {
                if **known == *wanted {
                    return (*label).to_owned();
                }
                // Bản "thiếu tham số": mã định danh PKCS#1 bỏ phần NULL (`05 00`) ở cuối.
                if known.strip_suffix(&[0x05, 0x00]) == Some(&*wanted) {
                    return format!("{label}_ABSENT");
                }
            }
            "?".to_owned()
        };
        let debug = format!("{algorithm:?}");
        let bits = debug
            .split("min_bits: BitLength(")
            .nth(1)
            .and_then(|rest| rest.split(')').next())
            .map(|bits| format!("/{bits}"))
            .unwrap_or_default();
        format!(
            "{}+{}{bits}",
            name(algorithm.public_key_alg_id()),
            name(algorithm.signature_alg_id())
        )
    }

    #[test]
    fn provider_ring_giu_dung_cau_hinh() {
        let provider = ring_provider();
        // Cấu hình hợp lệ: rustls dựng được client với cả TLS 1.2 và 1.3 (phiên bản mặc định).
        rustls::ClientConfig::builder_with_provider(Arc::new(ring_provider()))
            .with_protocol_versions(rustls::DEFAULT_VERSIONS)
            .expect("provider hợp với TLS 1.2 và 1.3");
        // Thuật toán kiểm chữ ký chứng chỉ: đúng 14 mục, cùng thứ tự như provider `ring` của rustls 0.23.49.
        let algorithms = &provider.signature_verification_algorithms;
        let all: Vec<String> = algorithms.all.iter().map(|a| describe(*a)).collect();
        assert_eq!(
            all,
            [
                "ECDSA_P256+ECDSA_SHA256",
                "ECDSA_P256+ECDSA_SHA384",
                "ECDSA_P384+ECDSA_SHA256",
                "ECDSA_P384+ECDSA_SHA384",
                "ED25519+ED25519",
                "RSA+PSS_SHA256/2048",
                "RSA+PSS_SHA384/2048",
                "RSA+PSS_SHA512/2048",
                "RSA+PKCS1_SHA256/2048",
                "RSA+PKCS1_SHA384/2048",
                "RSA+PKCS1_SHA512/2048",
                "RSA+PKCS1_SHA256_ABSENT/2048",
                "RSA+PKCS1_SHA384_ABSENT/2048",
                "RSA+PKCS1_SHA512_ABSENT/2048",
            ]
        );
        // Ánh xạ scheme chữ ký của TLS → thuật toán (TLS 1.2 không cố định đường cong nên ECDSA có hai).
        let mapping: Vec<(SignatureScheme, Vec<String>)> = algorithms
            .mapping
            .iter()
            .map(|(scheme, algs)| (*scheme, algs.iter().map(|a| describe(*a)).collect()))
            .collect();
        let expect = |scheme, algs: &[&str]| {
            (scheme, algs.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(
            mapping,
            [
                expect(
                    SignatureScheme::ECDSA_NISTP384_SHA384,
                    &["ECDSA_P384+ECDSA_SHA384", "ECDSA_P256+ECDSA_SHA384"]
                ),
                expect(
                    SignatureScheme::ECDSA_NISTP256_SHA256,
                    &["ECDSA_P256+ECDSA_SHA256", "ECDSA_P384+ECDSA_SHA256"]
                ),
                expect(SignatureScheme::ED25519, &["ED25519+ED25519"]),
                expect(SignatureScheme::RSA_PSS_SHA512, &["RSA+PSS_SHA512/2048"]),
                expect(SignatureScheme::RSA_PSS_SHA384, &["RSA+PSS_SHA384/2048"]),
                expect(SignatureScheme::RSA_PSS_SHA256, &["RSA+PSS_SHA256/2048"]),
                expect(SignatureScheme::RSA_PKCS1_SHA512, &["RSA+PKCS1_SHA512/2048"]),
                expect(SignatureScheme::RSA_PKCS1_SHA384, &["RSA+PKCS1_SHA384/2048"]),
                expect(SignatureScheme::RSA_PKCS1_SHA256, &["RSA+PKCS1_SHA256/2048"]),
            ]
        );
        // Nguồn ngẫu nhiên chạy được.
        let mut buf = [0_u8; 32];
        provider.secure_random.fill(&mut buf).expect("random");
        assert_ne!(buf, [0_u8; 32]);
        // Nạp được khoá riêng (Ed25519, PKCS#8) thành khoá ký.
        let pkcs8 =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .expect("key");
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8.as_ref().to_vec()));
        let signing = provider.key_provider.load_private_key(key).expect("load key");
        assert_eq!(signing.algorithm(), rustls::SignatureAlgorithm::ED25519);
    }
}
