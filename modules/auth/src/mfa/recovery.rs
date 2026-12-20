//! Recovery code: mã dùng một lần để đăng nhập (hay tắt MFA) khi mất thiết bị TOTP.
//!
//! Mỗi lần bật MFA sinh [`COUNT`] mã, mỗi mã 80 bit ngẫu nhiên viết thành 16 ký tự
//! base32 chữ thường chia nhóm (`abcd-efgh-ijkl-mnop`). Database chỉ lưu SHA-256 của
//! mã: 80 bit ngẫu nhiên thì băm nhanh vẫn không đoán ngược được.

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::RecoveryCodeRow;
use crate::token;

/// Số mã mỗi bộ.
pub(crate) const COUNT: usize = 10;
/// Số byte ngẫu nhiên của một mã: 80 bit = đúng 16 ký tự base32.
const CODE_BYTES: usize = 10;
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// Thay bộ mã của `user_id` bằng [`COUNT`] mã mới; trả về các mã (chỉ lần này).
pub(crate) async fn replace(
    transaction: &TenantTx,
    tenant: TenantKey,
    user_id: Uuid,
    now: Timestamp,
) -> Result<Vec<String>, Error> {
    remove(transaction, user_id).await?;
    let mut codes = Vec::with_capacity(COUNT);
    for _ in 0..COUNT {
        let code = generate()?;
        transaction
            .insert(RecoveryCodeRow {
                id: Uuid::now_v7(),
                tenant_id: tenant,
                user_id,
                code_hash: hash(&code),
                used_at: None,
                created_at: now,
            })
            .exec()
            .await?;
        codes.push(code);
    }
    Ok(codes)
}

/// Dùng mã `code` của `user_id`: `true` nếu mã đúng và chưa dùng. Có điều kiện trong
/// một câu `UPDATE`: hai request dùng cùng mã thì chỉ một bên được nhận.
pub(crate) async fn redeem(
    transaction: &TenantTx,
    user_id: Uuid,
    code: &str,
    now: Timestamp,
) -> Result<bool, Error> {
    let Some(normalized) = normalize(code) else {
        return Ok(false);
    };
    let used = transaction
        .update::<RecoveryCodeRow>()
        .set(RecoveryCodeRow::USED_AT, Some(now))
        .filter(RecoveryCodeRow::USER_ID.eq(user_id))
        .filter(RecoveryCodeRow::CODE_HASH.eq(hash(&normalized)))
        .filter(RecoveryCodeRow::USED_AT.is_null())
        .exec()
        .await?;
    Ok(used == 1)
}

/// `code` là một mã dự phòng chưa dùng của `user_id` (đọc bản vừa commit, không mở transaction ghi). Lọc trước
/// [`redeem`]: mã sai — kể cả đoán liên tục lúc ô TOTP đang khoá, nơi lần sai không bị đếm — không chiếm quyền ghi
/// (trên SQLite là quyền ghi của cả database). [`redeem`] vẫn là lần kiểm quyết định (hai lần dùng đồng thời: một thắng).
pub(crate) async fn is_unused(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    user_id: Uuid,
    code: &str,
) -> Result<bool, Error> {
    let Some(normalized) = normalize(code) else {
        return Ok(false);
    };
    tenant
        .db()
        .read_latest()
        .find::<RecoveryCodeRow>()
        .filter(RecoveryCodeRow::USER_ID.eq(user_id))
        .filter(RecoveryCodeRow::CODE_HASH.eq(hash(&normalized)))
        .filter(RecoveryCodeRow::USED_AT.is_null())
        .exists()
        .await
}

/// Số mã chưa dùng của `user_id`.
pub(crate) async fn remaining(transaction: &TenantTx, user_id: Uuid) -> Result<u64, Error> {
    let count = transaction
        .find::<RecoveryCodeRow>()
        .filter(RecoveryCodeRow::USER_ID.eq(user_id))
        .filter(RecoveryCodeRow::USED_AT.is_null())
        .count()
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

pub(crate) async fn remove(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .delete::<RecoveryCodeRow>()
        .filter(RecoveryCodeRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    Ok(())
}

/// Trông giống một recovery code (để phân biệt với mã TOTP 6 chữ số).
pub(crate) fn looks_like_code(code: &str) -> bool {
    normalize(code).is_some()
}

fn generate() -> Result<String, Error> {
    let mut bytes = [0u8; CODE_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
    let raw = base32(&bytes);
    let groups: Vec<&str> =
        raw.as_bytes().chunks(4).filter_map(|c| std::str::from_utf8(c).ok()).collect();
    Ok(groups.join("-"))
}

/// Mã người dùng gõ về dạng chuẩn: bỏ khoảng trắng và `-`, chữ thường. `None` nếu
/// không phải 16 ký tự base32.
fn normalize(code: &str) -> Option<String> {
    let normalized: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (normalized.len() == 16 && normalized.bytes().all(|b| ALPHABET.contains(&b)))
        .then_some(normalized)
}

fn hash(code: &str) -> String {
    token::sha256(&code.replace('-', ""))
}

/// Base32 (RFC 4648, chữ thường, không đệm) cho đúng 10 byte → 16 ký tự.
fn base32(bytes: &[u8; CODE_BYTES]) -> String {
    let mut output = String::with_capacity(16);
    let mut buffer: u64 = 0;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u64::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let index = usize::try_from((buffer >> bits) & 0x1f).unwrap_or(0);
            output.push(char::from(ALPHABET[index]));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_sinh_ra_dung_dang_va_khac_nhau() {
        let first = generate().unwrap();
        let second = generate().unwrap();

        assert_eq!(first.len(), 19);
        assert_eq!(first.matches('-').count(), 3);
        assert!(looks_like_code(&first));
        assert_ne!(first, second);
    }

    #[test]
    fn base32_dung_chuan() {
        // Vector thử của RFC 4648: "fooba" → "MZXW6YTB"; ghép hai lần cho đủ 10 byte.
        assert_eq!(base32(b"foobafooba"), "mzxw6ytbmzxw6ytb");
    }

    #[test]
    fn chuan_hoa_ma_go_tay() {
        assert_eq!(normalize(" ABCD-efgh ijkl-mnop ").as_deref(), Some("abcdefghijklmnop"));
        assert_eq!(normalize("123456"), None);
        assert_eq!(normalize("abcd-efgh-ijkl-mno1"), None);
    }
}
