//! `privacy_consent.proof_until`: once a person's data is erased, the proof kept with their consents (`guardian_name`,
//! `evidence`) stays only until this moment, then the hourly job clears it; the entry stays under the bare id. A data
//! step gives the people already erased the same period, counted from the upgrade.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;

/// Ba năm (mỗi năm 366 ngày), hạn đang hiệu lực khi viết migration (`consents` trong `rules/vn.json`). Viết cứng: bước
/// dữ liệu của một migration không đổi theo bảng sau này.
const KEEP_DAYS: i64 = 3 * 366;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_consent_proof"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("privacy_consent")
                .add_column(schema::timestamp_with_time_zone_null("proof_until")),
        );
        // Job dọn quét mọi khách theo hạn (như `privacy_request_closed_sweep_idx`).
        plan.create_index(
            Index::new("privacy_consent_proof_sweep_idx")
                .on("privacy_consent", ["proof_until", "id"]),
        );
        plan.data(ErasedPeople);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("privacy_consent_proof_sweep_idx", "privacy_consent");
        plan.alter_table(Alter::table("privacy_consent").drop_column("proof_until"));
    }
}

/// Người đã bị xoá trước bản này mà module còn biết: chủ thể không tài khoản đã xoá, và người từng gửi yêu cầu rồi bị xoá
/// tài khoản. Tài khoản đã xoá mà chưa từng gửi yêu cầu thì module không có dấu nào để biết.
struct ErasedPeople;

#[autoxide_kernel::async_trait]
impl DataStep for ErasedPeople {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let until = Timestamp::now() + Duration::from_days(KEEP_DAYS);
        for (erased, person, at) in [
            ("privacy_subject", "subject_id", "erased_at"),
            ("privacy_request", "user_id", "subject_deleted_at"),
        ] {
            // Mọi khách cùng lúc, so theo từng khách: tách khách chép tài khoản cùng ID, người đã xoá ở khách này có thể
            // còn tài khoản ở khách kia. Chỉ dòng ghi trước lúc xoá: gộp khách có thể đưa dấu "đã xoá" của khách kia về cạnh
            // người còn tài khoản, câu trả lời họ đưa ra sau đó không được đụng. (`{at}` trống thì so sánh không đúng.)
            let gone = format!(
                "(guardian_name IS NOT NULL OR evidence IS NOT NULL) AND EXISTS (SELECT 1 FROM {erased} gone \
                 WHERE gone.tenant_id = privacy_consent.tenant_id \
                 AND gone.{person} = privacy_consent.user_id AND privacy_consent.recorded_at <= gone.{at})"
            );
            // Như `consent_proof::limit`: lần đồng ý có hạn, lần rút bỏ ngay (trừ mã do hệ thống ghi).
            let limit = format!(
                "UPDATE privacy_consent SET proof_until = :until WHERE granted = :granted AND {gone}"
            );
            db.sql(&limit).bind("until", until).bind("granted", true).execute().await?;
            let clear = format!(
                "UPDATE privacy_consent SET guardian_name = NULL, evidence = NULL \
                 WHERE granted = :granted AND channel NOT IN ('request', 'voided') AND {gone}"
            );
            db.sql(&clear).bind("granted", false).execute().await?;
        }
        Ok(())
    }
}
