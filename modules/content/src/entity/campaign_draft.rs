//! Bảng `content_campaign_drafts`: yêu cầu bộ nháp chiến dịch từ một chương trình khuyến mại (bước 67).

use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_campaign_drafts", scope = tenant)]
pub(crate) struct CampaignDraftRow {
    #[record(primary_key)]
    pub id: Uuid,
    /// Khách sở hữu dòng (bước 33).
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub org_id: Option<Uuid>,
    pub promotion_id: Uuid,
    pub locale: String,
    /// JSON: mảng kênh.
    pub channels: String,
    pub instruction: String,
    pub banner_placement: Option<String>,
    pub newsletter_list_id: Option<Uuid>,
    pub status: String,
    pub tries: i32,
    pub error_code: Option<String>,
    /// JSON: kết quả của từng kênh.
    pub results: Option<String>,
    /// JSON của `PrincipalSnapshot`.
    pub principal: String,
    pub requested_by: Uuid,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}
