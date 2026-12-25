//! Tin cho việc của kernel: job người dùng yêu cầu đã xong (bản xuất, thao tác hàng
//! loạt), lượt nhập / xuất file đã xong hay hỏng — báo người bấm (`requested_by`; event ghi trước khi có trường đó thì
//! thôi). Chỉ tin trong ứng dụng, không email: việc vận hành
//! hằng ngày. Event giao lại thì `dedupe_key` (ID của event) chặn tin thứ hai.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use serde_json::json;

use crate::api::{Notification, Recipient};
use crate::registry::{self, EMERGENCY_SIGN_IN as EMERGENCY_KIND, JOB_FINISHED as JOB_KIND};
use crate::responsible::{tell_person, token, uuid_of};
use crate::service::NotificationsService;

pub(crate) const JOB_FINISHED: &str = "kernel.job_finished";
/// Event của kernel: một lượt nhập file xong hay hỏng.
pub(crate) const IMPORT_FINISHED: &str = "kernel.import_finished";
/// Event của kernel: một lượt xuất file xong hay hỏng.
pub(crate) const EXPORT_FINISHED: &str = "kernel.export_finished";
/// Event của module `auth`: tài khoản khẩn cấp (break-glass) vừa đăng nhập.
pub(crate) const EMERGENCY_SIGN_IN: &str = "auth.emergency_sign_in";

pub(crate) struct KernelListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for KernelListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        if event.name != JOB_FINISHED {
            return Ok(());
        }
        let Some(user) = uuid_of(&payload["requested_by"]) else {
            return Ok(());
        };
        let notification = Notification::new(
            JOB_KIND.key(),
            Recipient::User(user),
            json!({"label": payload["label"], "status": payload["status"]}),
            format!("job_finished:{}", event.id),
        );
        tell_person(&self.0, &event.tenant, user, notification).await
    }
}

/// Lượt nhập / xuất file xong hay hỏng: báo người bấm. Mỗi kết quả một loại tin riêng, để câu chữ nói đúng việc phải làm.
pub(crate) struct FileRunListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for FileRunListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        let Some(user) = uuid_of(&payload["requested_by"]) else {
            return Ok(());
        };
        let count = |name: &str| payload[name].as_i64().unwrap_or_default();
        let error = token(&payload["error_code"], 100);
        let failed = payload["status"] != "succeeded";
        let (kind, params) = match (event.name.as_str(), failed) {
            (IMPORT_FINISHED, false) => (
                registry::IMPORT_FINISHED,
                json!({
                    "importer": token(&payload["importer"], 100),
                    "read": count("rows_read"),
                    "valid": count("rows_valid"),
                    "failed": count("rows_failed"),
                    "written": count("rows_written"),
                }),
            ),
            (IMPORT_FINISHED, true) => (
                registry::IMPORT_FAILED,
                json!({
                    "importer": token(&payload["importer"], 100),
                    "error": error,
                    "written": count("rows_written"),
                }),
            ),
            (EXPORT_FINISHED, false) => (
                registry::EXPORT_FINISHED,
                json!({
                    "exporter": token(&payload["exporter"], 100),
                    "rows": count("rows_written"),
                }),
            ),
            (EXPORT_FINISHED, true) => (
                registry::EXPORT_FAILED,
                json!({"exporter": token(&payload["exporter"], 100), "error": error}),
            ),
            _ => return Ok(()),
        };
        let notification = Notification::new(
            kind.key(),
            Recipient::User(user),
            params,
            format!("file_run_finished:{}", event.id),
        );
        tell_person(&self.0, &event.tenant, user, notification).await
    }
}

/// Tài khoản khẩn cấp đăng nhập: mỗi quản trị viên đang hoạt động của khách nhận một tin bảo mật (trong ứng
/// dụng và email). Tài khoản nêu bằng email nếu đọc được, không thì bằng ID. Event giao lại thì `dedupe_key` (ID của
/// event, kèm người nhận) chặn tin thứ hai.
pub(crate) struct EmergencySignInListener(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl EventHandler for EmergencySignInListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = event.actor.user_id else {
            return Ok(());
        };
        let account = match &self.0.users {
            Some(users) => users
                .find(&event.tenant, user)
                .await?
                .filter(|found| !found.email.is_empty())
                .map_or_else(|| user.to_string(), |found| found.email),
            None => user.to_string(),
        };
        let method = event.payload["after"]["method"].as_str().unwrap_or("unknown");
        let notification = Notification::new(
            EMERGENCY_KIND.key(),
            Recipient::TenantAdmins,
            json!({"account": account, "method": method}),
            format!("emergency_sign_in:{}", event.id),
        );
        self.0.notify(&event.tenant, notification).await?;
        Ok(())
    }
}
