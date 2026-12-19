//! Hash và kiểm mật khẩu bằng Argon2id.
//!
//! Tham số theo khuyến nghị của OWASP cho Argon2id: 19 MiB bộ nhớ, 2 lượt, 1 luồng
//! song song — khoảng vài chục mili giây một lần hash trên máy thường. Hash lưu dạng
//! chuỗi PHC (`$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>`), tự mang tham số
//! của nó: đổi tham số sau này thì hash cũ vẫn kiểm được, và được hash lại theo
//! tham số mới ở lần đăng nhập đúng kế tiếp.
//!
//! Hash cố tình chậm và tốn bộ nhớ, nên:
//!
//! - chạy trên thread riêng cho việc chặn (`spawn_blocking`), không chặn thread
//!   async đang phục vụ request khác;
//! - số lần hash chạy cùng lúc bị giới hạn bằng số nhân CPU, để một loạt request
//!   đăng nhập không ăn hết bộ nhớ của máy.
//!
//! Mật khẩu được chuẩn hoá Unicode NFKC trước khi hash (NIST SP 800-63B-4 §3.1.1.2): cùng chữ "mật khẩu" gõ
//! trên macOS (dấu tách rời, NFD) và trên Windows / điện thoại (dấu dựng sẵn, NFC) là hai chuỗi byte khác nhau,
//! nhưng phải là cùng một mật khẩu. Hash lưu trước khi có chuẩn hoá được tính trên chuỗi thô: lúc kiểm thử cả
//! hai dạng, khớp dạng thô thì báo `rehash` để hash lại theo dạng chuẩn.

use crate::policy::TenantPolicy;
use std::num::NonZero;
use std::sync::Arc;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};
use argon2::{Algorithm, Argon2, Params, Version};
use autoxide_kernel::error::{Error, FieldError};
use tokio::sync::Semaphore;
use unicode_normalization::UnicodeNormalization as _;

/// Bộ nhớ dùng cho một lần hash, theo KiB.
const MEMORY_KIB: u32 = 19 * 1024;
/// Số lượt đi qua bộ nhớ.
const PASSES: u32 = 2;
/// Số luồng song song trong một lần hash.
const LANES: u32 = 1;

/// Độ dài tối thiểu của mật khẩu, tính theo ký tự (code point). 15: NIST SP 800-63B-4 §3.1.1.2 buộc mật khẩu dùng
/// làm yếu tố duy nhất dài ít nhất 15 ký tự, và ở đây mật khẩu một mình đăng nhập được.
pub(crate) const MIN_LENGTH: usize = 15;
/// Độ dài tối đa: đủ cho cụm từ dài và trình quản lý mật khẩu, nhưng chặn việc gửi
/// mật khẩu khổng lồ để làm máy chủ hash mãi.
pub(crate) const MAX_LENGTH: usize = 128;

/// Hash của một mật khẩu ngẫu nhiên không ai biết, cùng tham số với hash thật. Khi
/// email không tồn tại, vẫn kiểm mật khẩu với hash này để thời gian trả lời giống hệt
/// trường hợp email có thật — kẻ tấn công không dò được email nào đã đăng ký.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$KX6rM7yQDDCBNPvfwr74AQ$\
                          Wx0cTW03FPozUVKh0CcLHMLCwXPUDepEC5CCluyuRX4";

/// Kết quả kiểm một mật khẩu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verification {
    /// Đúng mật khẩu. `rehash`: hash đang lưu dùng tham số cũ, nên hash lại.
    Valid { rehash: bool },
    /// Sai mật khẩu (hoặc tài khoản không có mật khẩu).
    Invalid,
}

/// Bộ hash mật khẩu dùng chung của module. Clone rẻ: các bản clone dùng chung giới
/// hạn số lần hash chạy cùng lúc.
#[derive(Debug, Clone)]
pub(crate) struct Passwords {
    // `Semaphore`: một chồng vé. Mỗi lần hash lấy một vé, xong thì trả; hết vé thì
    // lần hash sau chờ tới khi có vé.
    permits: Arc<Semaphore>,
    /// Chính sách theo khách (độ dài tối thiểu).
    policy: TenantPolicy,
}

impl Passwords {
    pub(crate) fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, NonZero::get);
        Passwords { permits: Arc::new(Semaphore::new(cores)), policy: TenantPolicy::default() }
    }

    /// Độ dài tối thiểu theo khách (`auth.password_min_length`).
    pub(crate) fn with_policy(mut self, policy: TenantPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Chính sách đăng nhập theo khách.
    pub(crate) fn policy(&self) -> &TenantPolicy {
        &self.policy
    }

    /// Lỗi của trường `field` nếu `password` không đạt luật của khách `tenant`: độ dài (xem [`check_length`])
    /// rồi danh sách mật khẩu phổ biến / đã lộ (xem [`check_common`]).
    /// `context`: chữ gắn với tài khoản (email, tên) — mật khẩu chứa chúng cũng bị chặn, cùng tên khách và tên dịch
    /// vụ (xem [`check_context`]).
    pub(crate) async fn problem(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        field: &str,
        password: &str,
        context: &[&str],
    ) -> Result<Option<FieldError>, Error> {
        let min = self.policy.password_min_length(tenant).await?;
        Ok(check_length(field, password, min).or_else(|| check_common(field, password)).or_else(
            || {
                let tenant = [tenant.slug(), tenant.name()];
                check_context(field, password, context.iter().copied(), tenant)
            },
        ))
    }

    /// Hash `password` với salt ngẫu nhiên; trả chuỗi PHC để lưu.
    pub(crate) async fn hash(&self, password: String) -> Result<String, Error> {
        self.run(move || {
            let hash = argon2()?
                .hash_password(normalize(&password).as_bytes())
                .map_err(|error| Error::internal(format!("argon2: cannot hash: {error}")))?;
            Ok(hash.to_string())
        })
        .await
    }

    /// Kiểm `password` với `stored` (chuỗi PHC đã lưu). `stored` là `None` (không có
    /// tài khoản, hoặc tài khoản chưa đặt mật khẩu) thì vẫn tốn đúng một lần kiểm
    /// rồi trả [`Verification::Invalid`].
    pub(crate) async fn verify(
        &self,
        password: String,
        stored: Option<String>,
    ) -> Result<Verification, Error> {
        self.run(move || {
            let known = stored.is_some();
            let stored = stored.as_deref().unwrap_or(DUMMY_HASH);
            let parsed = PasswordHash::new(stored).map_err(|error| {
                Error::internal(format!("argon2: stored password hash is malformed: {error}"))
            })?;
            let argon2 = argon2()?;
            let normalized = normalize(&password);
            if argon2.verify_password(normalized.as_bytes(), &parsed).is_ok() {
                return Ok(if known {
                    Verification::Valid { rehash: is_outdated(&parsed) }
                } else {
                    Verification::Invalid
                });
            }
            // Hash cũ tính trên chuỗi thô (trước khi chuẩn hoá). Chỉ thử khi hai dạng khác nhau — mật khẩu ASCII
            // không tốn thêm lần kiểm nào; khác nhau thì luôn thử, kể cả hash giả, để thời gian không lộ email.
            if normalized != password
                && argon2.verify_password(password.as_bytes(), &parsed).is_ok()
                && known
            {
                return Ok(Verification::Valid { rehash: true });
            }
            Ok(Verification::Invalid)
        })
        .await
    }

    /// Chạy `work` trên thread dành cho việc chặn, sau khi lấy được một vé.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        // `_permit` giữ vé tới hết hàm (khi biến bị huỷ thì vé tự trả lại).
        let _permit = self.permits.acquire().await.map_err(Error::internal)?;
        tokio::task::spawn_blocking(work).await.map_err(Error::internal)?
    }
}

/// Dạng chuẩn NFKC của `password`: dạng được hash và tra danh sách chặn.
pub(crate) fn normalize(password: &str) -> String {
    password.nfkc().collect()
}

/// Bộ Argon2id với tham số hiện hành.
fn argon2() -> Result<Argon2<'static>, Error> {
    let params = Params::new(MEMORY_KIB, PASSES, LANES, None)
        .map_err(|error| Error::internal(format!("argon2: invalid parameters: {error}")))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Hash `parsed` không dùng đúng thuật toán và tham số hiện hành.
fn is_outdated(parsed: &PasswordHash) -> bool {
    if parsed.algorithm.as_str() != Algorithm::Argon2id.as_str() {
        return true;
    }
    match Params::try_from(parsed) {
        Ok(params) => {
            (params.m_cost(), params.t_cost(), params.p_cost()) != (MEMORY_KIB, PASSES, LANES)
        }
        Err(_) => true,
    }
}

/// Lỗi của trường `field` nếu `password` không đạt luật của server: độ dài, rồi danh sách mật khẩu phổ biến /
/// đã lộ.
///
/// Không bắt buộc chữ hoa, số hay ký tự đặc biệt: theo NIST SP 800-63B-4 §3.1.1.2, luật ghép ký tự làm
/// mật khẩu dễ đoán hơn chứ không khó hơn; thay vào đó chặn mật khẩu nằm trong danh sách đã lộ.
pub(crate) fn check_rules(field: &str, password: &str) -> Option<FieldError> {
    check_length(field, password, MIN_LENGTH).or_else(|| check_common(field, password))
}

/// Mã lỗi của TRƯỜNG (như `length`, không phải `code` của lỗi — lỗi là `validation_failed`) khi mật khẩu nằm
/// trong danh sách mật khẩu phổ biến / đã lộ; hợp đồng với client.
pub(crate) const COMMON_PASSWORD: &str = "common_password";

/// Lỗi của trường `field` nếu `password` là mật khẩu phổ biến hay đã lộ.
/// Lỗi không nhắc lại mật khẩu, và không mật khẩu nào được ghi vào log.
pub(crate) fn check_common(field: &str, password: &str) -> Option<FieldError> {
    crate::breached::is_common(&normalize(password)).then(|| {
        FieldError::new(
            field,
            COMMON_PASSWORD,
            "is a commonly used or breached password; choose one that is harder to guess",
        )
    })
}

/// Chữ ngắn hơn chừng này không xét trong [`check_context`]: tên ba chữ cái ("ada") nằm trong quá nhiều mật khẩu
/// tốt, chặn thì chỉ làm người dùng bực.
const MIN_CONTEXT_WORD: usize = 4;

/// Tên dịch vụ: luôn là chữ theo ngữ cảnh (NIST SP 800-63B-4 §3.1.1.2 nêu tên dịch vụ, tên người dùng).
const SERVICE_NAME: &str = "autoxide";

/// Lỗi của trường `field` nếu `password` chứa một chữ theo ngữ cảnh: tên dịch vụ, hay một trong `account` (email,
/// phần trước `@` của email, tên người dùng) ở bất kỳ đâu; hay một trong `tenant` (tên / slug của khách) ở ĐẦU một cụm
/// chữ-số của mật khẩu — tên khách thường là từ ngắn thông dụng ("other", "home"), so ở mọi vị trí thì chặn nhầm
/// "another…". So sau khi chuẩn hoá NFKC và chữ thường, bỏ khoảng trắng; chữ dưới [`MIN_CONTEXT_WORD`] ký tự bỏ qua.
/// Cùng mã trường `common_password` với danh sách phổ biến: với client hai lỗi như nhau — chọn mật khẩu khó đoán hơn.
pub(crate) fn check_context<'a>(
    field: &str,
    password: &str,
    account: impl IntoIterator<Item = &'a str>,
    tenant: impl IntoIterator<Item = &'a str>,
) -> Option<FieldError> {
    let lower = |text: &str| -> String { normalize(text).to_lowercase() };
    let squash = |text: &str| -> String {
        lower(text).chars().filter(|character| !character.is_whitespace()).collect()
    };
    let long_enough = |word: &String| word.chars().count() >= MIN_CONTEXT_WORD;
    let squashed = squash(password);
    let mut anywhere = vec![SERVICE_NAME.to_owned()];
    for word in account {
        let word = squash(word);
        if let Some((local, _)) = word.split_once('@') {
            anywhere.push(local.to_owned());
        }
        anywhere.push(word);
    }
    let lowered = lower(password);
    let runs: Vec<&str> = lowered.split(|character: char| !character.is_alphanumeric()).collect();
    let found = anywhere
        .iter()
        .filter(|word| long_enough(word))
        .any(|word| squashed.contains(word.as_str()))
        || tenant.into_iter().map(squash).filter(long_enough).any(|word| {
            // Tên khách nhiều chữ ("Acme Corp"): cả cụm bỏ khoảng trắng, ở đầu một cụm hay đầu mật khẩu đã bỏ
            // khoảng trắng.
            squashed.starts_with(word.as_str())
                || runs.iter().any(|run| run.starts_with(word.as_str()))
        });
    found.then(|| {
        FieldError::new(
            field,
            COMMON_PASSWORD,
            "contains your email, your name or the name of this service; choose one that is harder to guess",
        )
    })
}

/// Như [`check_rules`] với độ dài tối thiểu `min` (của khách, không dưới [`MIN_LENGTH`]).
pub(crate) fn check_length(field: &str, password: &str, min: usize) -> Option<FieldError> {
    let length = password.chars().count();
    (!(min..=MAX_LENGTH).contains(&length)).then(|| {
        FieldError::new(
            field,
            "length",
            "must be between {min_length} and {max_length} characters long",
        )
        .with_param("min_length", min)
        .with_param("max_length", MAX_LENGTH)
    })
}

#[cfg(test)]
mod tests;
