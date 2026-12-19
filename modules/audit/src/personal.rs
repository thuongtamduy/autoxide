//! Phần của `audit` trong bản xuất dữ liệu cá nhân (`GET /auth/me/export`, yêu cầu "xem" / "cung cấp" của module
//! `privacy`): chủ thể có quyền biết dữ liệu nào về mình đang được xử lý (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15
//! Điều 4 khoản 1), và nhật ký audit giữ ít nhất 12 tháng việc họ đã làm và thay đổi về tài khoản của họ.
//!
//! - `actions`: dòng họ là người làm (`actor_user_id`) — chỉ ai / làm gì / với bản ghi nào / lúc nào. KHÔNG xuất
//!   trước / sau: đó là dữ liệu của bản ghi họ đã sửa, có thể của người khác.
//! - `about_you`: dòng về chính tài khoản của họ (`subject = auth.user:<id>`), kèm trước / sau (dữ liệu của chính họ:
//!   email, tên, role). Không xuất cột người làm (`actor_user_id`). Nhưng trước / sau xuất nguyên, nên có thể mang ID
//!   của nhân sự khác ghi trong payload: người xem thay (`auth.view_as_started`), người duyệt (`approved_by` của
//!   `auth.role_activated`). Chỉ là ID, không kèm thông tin khác của họ; chủ thể có quyền biết ai đã truy cập hay
//!   quyết định về tài khoản của mình.
//!
//! Đọc theo lô keyset (id tăng dần) qua index `(tenant_id, actor_user_id, id)` và `(tenant_id, subject, id)`: không
//! cắt — bản xuất thiếu là trả thiếu dữ liệu cho chủ thể. Hợp đồng `PersonalData::export` của kernel trả một giá trị
//! JSON nên tổng vẫn nằm trong bộ nhớ, như phần của mọi module.
//!
//! Xoá: không có ở đây. Chuỗi băm chống sửa không cho xoá dòng giữa chuỗi; khi tài khoản bị xoá, bộ ghi đã bỏ phần dữ
//! liệu (`before` / `after` / `details`) của mọi dòng về tài khoản đó (`recorder.rs`), dòng còn lại tự hết hạn theo
//! thời hạn lưu.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::AuditEntry;

/// Số dòng đọc mỗi lô.
const BATCH: u64 = if cfg!(test) { 3 } else { 1000 };

/// Phần dữ liệu cá nhân của `audit`. Không giữ gì: database đi theo khách.
pub(crate) struct AuditPersonalData;

#[autoxide_kernel::async_trait]
impl PersonalData for AuditPersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let actions = rows(tenant, Filter::Actor(user_id)).await?;
        let about = rows(tenant, Filter::Subject(format!("auth.user:{user_id}"))).await?;
        let json_of = |text: &Option<String>| -> Value {
            text.as_deref().and_then(|text| serde_json::from_str(text).ok()).unwrap_or(Value::Null)
        };
        Ok(json!({
            // Nguồn request (IP, cổng nguồn) của chính các thao tác của người đó: dữ liệu cá nhân của họ mà audit giữ.
            // Không kèm ở `about_you` (thao tác của người khác).
            "actions": actions.iter().map(|row| json!({
                "id": row.id, "module": row.module, "action": row.action, "subject": row.subject,
                "actor_kind": row.actor_kind, "occurred_at": row.occurred_at,
                "origin": row.request_id.as_ref().map(|request_id| json!({
                    "request_id": request_id, "client_ip": row.client_ip, "client_port": row.client_port,
                })),
            })).collect::<Vec<_>>(),
            "about_you": about.iter().map(|row| json!({
                "id": row.id, "module": row.module, "action": row.action,
                "before": json_of(&row.before), "after": json_of(&row.after), "occurred_at": row.occurred_at,
            })).collect::<Vec<_>>(),
        }))
    }
}

/// Dòng nào cần.
enum Filter {
    Actor(Uuid),
    Subject(String),
}

/// Mọi dòng khớp `filter`, cũ trước, đọc theo lô.
async fn rows(tenant: &TenantContext, filter: Filter) -> Result<Vec<AuditEntry>, Error> {
    let read = tenant.db().read();
    let mut found: Vec<AuditEntry> = Vec::new();
    loop {
        let mut select = read.find::<AuditEntry>();
        select = match &filter {
            Filter::Actor(user) => select.filter(AuditEntry::ACTOR_USER_ID.eq(Some(*user))),
            Filter::Subject(subject) => {
                select.filter(AuditEntry::SUBJECT.eq(Some(subject.clone())))
            }
        };
        if let Some(last) = found.last() {
            select = select.filter(AuditEntry::ID.gt(last.id));
        }
        let batch = select.order_asc(AuditEntry::ID).limit(BATCH).all().await?;
        let done = (batch.len() as u64) < BATCH;
        found.extend(batch);
        if done {
            return Ok(found);
        }
    }
}
