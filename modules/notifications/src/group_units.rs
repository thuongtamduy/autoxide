//! Một lần gửi về nhiều đơn vị (`Recipient::HoldersAcross`): mỗi người MỘT tin, số liệu cộng trên đúng các đơn vị người đó
//! với tới, link của đơn vị khi chỉ với tới một.
//!
//! - Ai với tới đơn vị nào: `PermissionHolders::reach` trả từng trang người kèm các đơn vị, số câu mỗi trang cố định — không
//!   hỏi từng đơn vị, không gom cả nhóm vào bộ nhớ. Đọc lại ở mỗi trang (bản vừa commit), nên người mất quyền trước khi tới
//!   trang của họ không nhận, và số liệu của đơn vị họ vừa mất không được cộng.
//! - Nội dung từng người chỉ dựng ở `HolderUnits::content_for`; dòng tin chỉ lưu tổng của người đó. Danh sách đơn vị đủ số
//!   liệu chỉ nằm trong payload của job (không API nào trả payload; xoá khi job xong).
//! - Ghi trang, chống trùng, trang kế, trần số người: như gửi một đơn vị (`crate::group`).

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::ReachQuery;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{HolderUnits, Notification, NotificationKind, Reason, Recipient, units_content};
use crate::group::{Addressed, PAGE, SendOf, group_unavailable, hashed_id, permission_unknown};
use crate::service::NotificationsService;

/// Job gửi một trang của một lần gửi về nhiều đơn vị. Loại job riêng, không thêm trường vào `GroupSend`: worker bản cũ
/// (triển khai cuốn chiếu) sẽ bỏ qua trường lạ và gửi sai người; loại lạ thì nó trả lỗi và job được thử lại.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UnitsSend {
    pub kind: String,
    #[serde(with = "stored")]
    pub to: HolderUnits,
    pub params: Value,
    /// Link chung của thông báo.
    pub link: Option<String>,
    pub locale: Option<String>,
    pub reason: Reason,
    /// User id cuối của trang trước; `None`: trang đầu.
    pub after: Option<Uuid>,
    /// Số người các trang trước đã xét (để dừng ở trần).
    pub reached: u32,
    /// Mã lần gửi ([`units_send_id`]).
    pub send: String,
    pub page: u32,
}

/// Dạng JSON của `HolderUnits` trong payload. Tách khỏi kiểu công khai: dạng này là của job, không phải hợp đồng với
/// module khác. Job đang chờ lúc nâng cấp vẫn phải đọc được, nên trường thêm sau này cần `#[serde(default)]`.
mod stored {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use uuid::Uuid;

    use crate::api::{HolderUnits, UnitShare};

    #[derive(Serialize, Deserialize)]
    struct Units {
        permission: String,
        inherited: bool,
        below: bool,
        members: bool,
        units: Vec<Share>,
    }

    #[derive(Serialize, Deserialize)]
    struct Share {
        unit: Uuid,
        numbers: BTreeMap<String, i64>,
        link: Option<String>,
    }

    pub(super) fn serialize<S: Serializer>(to: &HolderUnits, out: S) -> Result<S::Ok, S::Error> {
        let HolderUnits { permission, inherited, below, members, units } = to.clone();
        let units = units
            .into_iter()
            .map(|UnitShare { unit, numbers, link }| Share { unit, numbers, link })
            .collect();
        Units { permission, inherited, below, members, units }.serialize(out)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<HolderUnits, D::Error> {
        let Units { permission, inherited, below, members, units } = Units::deserialize(from)?;
        let units = units
            .into_iter()
            .map(|Share { unit, numbers, link }| UnitShare { unit, numbers, link })
            .collect();
        Ok(HolderUnits { permission, inherited, below, members, units })
    }
}

impl Job for UnitsSend {
    const KIND: &'static str = "notifications.units_send";
}

/// Mã của lần gửi loại `kind` khoá `dedupe_key` tới `to`. Cách chọn người nằm trong mã, danh sách đơn vị thì KHÔNG: đó là
/// nội dung của lần gửi (như tham số). Bên gọi chạy lại việc của mình thường đếm lại từ đầu và ra danh sách hơi khác; tính
/// cả danh sách vào mã thì mỗi người nhận tin thứ hai.
pub(crate) fn units_send_id(kind: &str, dedupe_key: &str, to: &HolderUnits) -> String {
    let selector = if to.members {
        format!("across members\n{}", to.below)
    } else {
        format!("across holders\n{}\n{}\n{}", to.permission, to.inherited, to.below)
    };
    hashed_id(kind, dedupe_key, &selector)
}

impl NotificationsService {
    /// Câu hỏi "ai với tới đơn vị nào" của `to`; `None`: permission không module nào khai.
    fn reach_query(&self, to: &HolderUnits) -> Option<ReachQuery> {
        let units = to.units.iter().map(|share| OrgId::from_uuid(share.unit));
        let mut query = if to.members {
            ReachQuery::members(units)
        } else {
            ReachQuery::holders(self.declared_permission(&to.permission)?, units)
        };
        if !to.inherited {
            query = query.not_inherited();
        }
        if to.below {
            query = query.including_below();
        }
        Some(query)
    }

    /// Xếp lần gửi (giá trị đã kiểm: `service::check_notification`): permission có thật, mọi đơn vị thuộc khách, số người
    /// ≤ trần. Gọi lại cùng loại, khoá và cách chọn người không xếp thêm.
    pub(crate) async fn queue_units(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
    ) -> Result<bool, Error> {
        let Recipient::HoldersAcross(to) = notification.recipient else {
            return Err(Error::internal("queue_units needs a recipient of several units"));
        };
        let holders = self.holders.as_ref().ok_or_else(group_unavailable)?;
        let query = self.reach_query(&to).ok_or_else(permission_unknown)?;
        let first = PageRequest::first(1, Order::Asc).counted();
        let count = self.within_limit(&holders.reach(tenant, &query, &first).await?)?;
        let units = to.units.len();
        let job = UnitsSend {
            kind: kind.key().to_owned(),
            send: units_send_id(kind.key(), &notification.dedupe_key, &to),
            to,
            params: notification.params,
            link: notification.link,
            locale: notification.locale,
            reason: notification.reason.unwrap_or(Reason::Role),
            after: None,
            reached: 0,
            page: 0,
        };
        let queued = self.queue_first_page(tenant, &job, &job.send).await?;
        tracing::info!(
            kind = kind.key(),
            recipients = count,
            units,
            queued,
            "notification about several units queued"
        );
        Ok(queued)
    }

    /// Một lượt của job: một trang người, mỗi người một tin với nội dung của riêng họ.
    pub(crate) async fn send_units_page(
        &self,
        tenant: &TenantContext,
        job: &UnitsSend,
    ) -> Result<(), Error> {
        // Loại, bên tra hay permission bị gỡ giữa lúc xếp và lúc chạy: không còn gì để gửi.
        let (Some(kind), Some(holders), Some(query)) =
            (self.kinds.get(&job.kind), self.holders.as_ref(), self.reach_query(&job.to))
        else {
            tracing::warn!(kind = %job.kind, "notification about several units dropped: its kind, permission or holder list is gone");
            return Ok(());
        };
        let left = self.config.group_max_recipients.saturating_sub(job.reached);
        if left == 0 {
            return Ok(());
        }
        let mut request = PageRequest::first(PAGE.min(left), Order::Asc);
        if let Some(after) = job.after {
            request = request.after(after);
        }
        let page = match holders.reach(tenant, &query, &request).await {
            // Một đơn vị rời khách sau lúc xếp hàng (tách khách): bỏ đơn vị đó, người của các đơn vị còn lại vẫn nhận. Lúc
            // xếp hàng thì vẫn là lỗi 404 cho bên gọi.
            Err(error) if error.code() == ORG_NOT_FOUND => {
                let query = still_here(tenant, query).await?;
                tracing::warn!(
                    kind = %job.kind,
                    units = query.units.len(),
                    of = job.to.units.len(),
                    "notification about several units: some units are gone, sending for the others"
                );
                holders.reach(tenant, &query, &request).await?
            }
            other => other?,
        };
        let people = page
            .data
            .iter()
            .filter_map(|person| {
                let reached: Vec<Uuid> = person.units.iter().map(|unit| unit.as_uuid()).collect();
                let (params, link) =
                    units_content(&job.to, &reached, &job.params, job.link.as_deref())?;
                Some(Addressed { user: person.user_id, params, link })
            })
            .collect();
        let next = self
            .next_page(&job.kind, &page, |person| person.user_id, job.reached, job.page)
            .map(|next| {
                let job = UnitsSend {
                    after: Some(next.after),
                    reached: next.reached,
                    page: next.page,
                    ..job.clone()
                };
                (job, next.page)
            });
        let send = SendOf {
            kind: &kind,
            send: &job.send,
            locale: job.locale.as_deref(),
            reason: job.reason,
        };
        self.write_page(tenant, &send, people, next).await
    }
}

/// Mã lỗi của kernel khi một đơn vị không thuộc khách.
const ORG_NOT_FOUND: &str = "org_not_found";

/// `query` chỉ còn các đơn vị vẫn thuộc khách (một câu cho mọi đơn vị).
async fn still_here(tenant: &TenantContext, mut query: ReachQuery) -> Result<ReachQuery, Error> {
    let read = tenant.db().read_latest();
    let known: HashSet<OrgId> = OrgTree::ancestors_of(&read, tenant.id(), &query.units)
        .await?
        .into_iter()
        .map(|(unit, _)| unit)
        .collect();
    let root = root_of(tenant.id());
    query.units.retain(|unit| *unit == root || known.contains(unit));
    Ok(query)
}

/// Bộ chạy job `notifications.units_send`.
pub(crate) struct UnitsSendRunner(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for UnitsSendRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let Ok(send) = serde_json::from_value::<UnitsSend>(job.payload.clone()) else {
            return Ok(());
        };
        self.0.send_units_page(tenant, &send).await
    }
}
