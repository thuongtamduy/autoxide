//! Bằng chứng đồng ý của bài gửi không còn giữ bản sao dấu vết IP: bài cũ chép `ip_fingerprint` vào JSON
//! `consent`, nên hạn lưu IP (`AUTOXIDE_FORMS_IP_RETENTION_DAYS`, chỉ xoá cột) không xoá được bản sao đó. Nay bằng
//! chứng đọc dấu vết từ cột của bài; bước dữ liệu này gỡ bản sao khỏi các bài cũ, một lần.

use autoxide_kernel::db::{MigrationDb, Queries};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataStep, Plan};
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

use crate::entity::submission;

pub(crate) struct Migration;

/// Số bài sửa mỗi lô.
const BATCH: u64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_consent_fingerprint"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(StripConsentFingerprints);
    }

    // Bản sao đã gỡ không dựng lại được (và không cần: bản cũ đọc bằng chứng không có trường này vẫn chạy).
    fn down(&self, _: &mut Plan) {}
}

/// Gỡ khoá `ip_fingerprint` khỏi JSON `consent` của mọi bài (mọi khách), theo lô, con trỏ theo `id`.
struct StripConsentFingerprints;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for StripConsentFingerprints {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after: Option<Uuid> = None;
        loop {
            // tenant-scope: migration sửa bài cũ của mọi khách.
            let mut query = db
                .find::<submission::Model>()
                .filter(submission::Model::CONSENT.contains_verbatim("\"ip_fingerprint\""));
            if let Some(last) = after {
                query = query.filter(submission::Model::ID.gt(last));
            }
            let rows = query.order_asc(submission::Model::ID).limit(BATCH).all().await?;
            let full = rows.len() as u64 == BATCH;
            after = rows.last().map(|row| row.id);
            for row in rows {
                let Some(text) = row.consent.as_deref() else { continue };
                // JSON không đọc được (không do module ghi): để nguyên, không chặn cả lần nâng cấp.
                let Ok(serde_json::Value::Object(mut consent)) = serde_json::from_str(text) else {
                    continue;
                };
                if consent.remove("ip_fingerprint").is_none() {
                    continue;
                }
                // tenant-scope: migration sửa bài cũ của mọi khách.
                db.sql("UPDATE forms_submissions SET consent = :consent WHERE id = :id")
                    .bind("consent", serde_json::Value::Object(consent).to_string())
                    .bind("id", row.id)
                    .execute()
                    .await?;
            }
            if !full {
                return Ok(());
            }
        }
    }
}
