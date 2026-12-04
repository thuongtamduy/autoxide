//! Tin xác nhận khi người nhận từ chối quảng cáo (NĐ 91/2020/NĐ-CP Điều 16 khoản 3–4 cho SMS, Điều 20 khoản 3–4 cho
//! thư điện tử): ngay khi sổ đồng ý ghi một lần rút đồng ý quảng cáo (`compliance.consent_withdrawn`, mục đích
//! `marketing`) gửi MỘT tin cùng kênh, không quảng cáo, nêu lúc nhận yêu cầu và lúc ngừng gửi.
//!
//! - Mọi đường từ chối đều đi qua sổ đồng ý (link huỷ trong thư / SMS, trang huỷ đăng ký của `newsletter`, API
//!   của `compliance`), nên một chỗ nghe event là đủ — `newsletter` không tự gửi, tránh hai thư xác nhận.
//! - Gửi qua `notify` (job + nhật ký của module), không trong transaction của sổ. Khoá chống trùng theo (người nhận,
//!   khung 10 phút của lúc rút): event giao lại không gửi trùng, và rút nhiều danh sách cùng lúc (huỷ mọi danh sách
//!   của bản tin) cũng chỉ một tin.
//! - Khung 10 phút là khung CỐ ĐỊNH (rủi ro đã biết): hai lần rút cách nhau vài giây nhưng nằm hai bên ranh giới khung
//!   có thể ra hai tin; rút, đồng ý lại rồi rút lại trong cùng khung chỉ nhận một tin. Chấp nhận vì ưu tiên không
//!   bao giờ để người nhận bị dồn tin; muốn chặt hơn thì khoá theo `consent_id`.
//! - Ngừng gửi có hiệu lực ngay tại lúc rút: lúc gửi mỗi tin quảng cáo đều hỏi lại sổ (`deliver`).

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Notification, Recipient};
use crate::delivery::SEND_WINDOWS;
use crate::registry::OPT_OUT_CONFIRMED;
use crate::service::NotificationsService;

/// Khung thời gian gom các lần rút của cùng một người thành một tin xác nhận (giây).
const BUCKET_SECONDS: i64 = 600;

impl NotificationsService {
    /// Gửi tin xác nhận cho lần rút đồng ý `consent_id` nếu là quảng cáo (`purpose` = `marketing`) trên email / SMS.
    /// Gọi lại với cùng lần rút vô hại.
    pub(crate) async fn confirm_opt_out(
        &self,
        tenant: &TenantContext,
        consent_id: Uuid,
        purpose: &str,
        was_granted: bool,
    ) -> Result<(), Error> {
        let Some(ledger) = &self.consents else {
            return Ok(());
        };
        // Chỉ xác nhận khi người nhận thật sự đang đồng ý: huỷ đăng ký do quản trị viên hay rút một đồng ý chưa từng cấp
        // thì không có "yêu cầu của bạn" để xác nhận.
        if purpose != "marketing" || !was_granted {
            return Ok(());
        }
        let Some(consent) = ledger.get(tenant.id(), consent_id).await? else {
            return Ok(());
        };
        let Some(withdrawn_at) = consent.withdrawn_at.filter(|_| consent.state == "withdrawn")
        else {
            return Ok(());
        };
        // Kênh của lần rút: `""` là mọi kênh. Email gửi thư, số điện thoại gửi SMS, tài khoản gửi vào email của nó.
        let channel = consent.channel.as_str();
        let (recipient, key_subject) = match (&consent.subject_value, consent.user_id) {
            (Some(value), _) if value.contains('@') && ["", "email"].contains(&channel) => {
                (Recipient::Email(value.clone()), value.trim().to_lowercase())
            }
            (Some(value), _) if !value.contains('@') && ["", "sms"].contains(&channel) => {
                (Recipient::Phone(value.clone()), value.clone())
            }
            (None, Some(user)) if ["", "email"].contains(&channel) => {
                (Recipient::User(user), user.to_string())
            }
            _ => return Ok(()),
        };
        let offset = self
            .rule(tenant, SEND_WINDOWS, withdrawn_at)
            .await?
            .and_then(|body| body.get("utc_offset_minutes").and_then(serde_json::Value::as_i64))
            .unwrap_or(0);
        let when = describe(withdrawn_at, offset);
        let bucket = withdrawn_at.as_unix_seconds().div_euclid(BUCKET_SECONDS);
        let dedupe_key = format!(
            "optout:{}:{bucket}",
            &autoxide_kernel::secret::sha256(&format!("notifications-opt-out|{key_subject}"))[..32]
        );
        let notification = Notification::new(
            OPT_OUT_CONFIRMED.key(),
            recipient,
            // Ngừng gửi có hiệu lực từ chính lúc rút (xem đầu file): hai mốc cùng giá trị.
            json!({"received_at": when, "stopped_at": when}),
            dedupe_key,
        )
        .reason(crate::api::Reason::Activity);
        match self.notify(tenant, notification).await {
            Ok(outcome) => {
                tracing::info!(
                    sent = outcome.message_ids.len(),
                    "opt-out confirmation queued after a marketing consent was withdrawn"
                );
                Ok(())
            }
            // Địa chỉ hỏng không sửa được bằng thử lại: bỏ, không để event kẹt.
            Err(error) if error.kind() == ErrorKind::Validation => {
                tracing::warn!(
                    error_code = error.code(),
                    "opt-out confirmation skipped: the address is not valid"
                );
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// `2026-12-04 10:15 (UTC+07:00)`: giờ theo múi giờ của quy tắc khung giờ, ghi rõ múi giờ.
fn describe(at: Timestamp, offset_minutes: i64) -> String {
    let local = at.checked_add(Duration::from_secs(offset_minutes * 60)).unwrap_or(at);
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let magnitude = offset_minutes.abs();
    format!(
        "{} (UTC{sign}{:02}:{:02})",
        local.format("%Y-%m-%d %H:%M"),
        magnitude / 60,
        magnitude % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gio_theo_mui_gio_cua_quy_tac() {
        let at = Timestamp::from_utc(2026, 12, 4, 3, 15, 0).unwrap();
        assert_eq!(describe(at, 420), "2026-12-04 10:15 (UTC+07:00)");
        assert_eq!(describe(at, 0), "2026-12-04 03:15 (UTC+00:00)");
        assert_eq!(describe(at, -300), "2026-12-03 22:15 (UTC-05:00)");
    }
}
