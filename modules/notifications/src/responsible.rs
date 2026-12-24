//! Báo người phụ trách một việc: chọn theo permission (không theo role — luật kiến trúc 7) và phạm vi đơn vị, tra qua trait
//! kernel `PermissionHolders` (`auth` cung cấp), gửi từng người ngay trong lượt nhận event (không qua job nền: biết chắc có
//! ai nhận trước khi bỏ đường rơi về quản trị viên).
//!
//! Rơi về mọi quản trị viên của khách (`Recipient::TenantAdmins`) khi: không có bên tra người giữ quyền, permission không còn
//! khai, không ai giữ, mọi người giữ đều bị bỏ (tài khoản vừa xoá…), hay bên tra từ chối (khách tạm khoá, đơn vị đã mất). Lỗi tạm
//! (database, bảo trì) trả về để event giao lại. Giao lại không gửi trùng: khoá tin mỗi người là `<khoá của tin>:<user id>`,
//! cùng dạng với nhánh quản trị viên; riêng khi nhóm vừa đổi từ có người sang không ai giữa hai lần giao, quản trị viên nhận
//! thêm một tin (thừa còn hơn mất). Tối đa [`MAX_HOLDERS`] người (hay `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` nếu nhỏ
//! hơn).

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Delivered;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::{HolderKind, HolderQuery, ReachQuery};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Notification, Recipient};
use crate::group::PAGE;
use crate::service::NotificationsService;

/// Trần số người giữ quyền nhận một tin (thấp hơn nữa nếu `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` thấp hơn).
/// Gửi ngay trong lượt nhận event, mà mọi bên nhận một event dùng chung quỹ thời gian của bộ phát: giữ nhỏ để không
/// làm trễ webhook / audit. Người phụ trách một việc quản trị của một khách thường chỉ vài người.
const MAX_HOLDERS: u32 = 100;

/// Ai phụ trách: người giữ `permission` ở một đơn vị. Tên permission viết thẳng (không phụ thuộc phần riêng của module
/// khai nó): tên đổi mà quên sửa thì permission không còn khai → rơi về quản trị viên, không mất tin.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Responsible {
    permission: &'static str,
    place: Place,
}

/// Grant ở đâu thì tính.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// Chỉ từ membership ở chính nút gốc (kèm role toàn quyền).
    Root,
    /// Như phép kiểm quyền ở đơn vị này (`None`: gốc) cho qua. Permission không theo nút thì mọi grant trong khách đều tính.
    Unit(Option<Uuid>),
    /// Chỉ từ membership ở đơn vị này hay một đơn vị trên nó (kèm role toàn quyền), kể cả với permission không theo nút.
    Line(Option<Uuid>),
}

impl Responsible {
    /// Việc mà module đòi permission ở chính nút gốc (`require_at_root`): grant ở chi nhánh không đủ, người giữ ở đó mà
    /// nhận tin thì mở việc ra bị 403.
    pub(crate) const fn at_root(permission: &'static str) -> Self {
        Responsible { permission, place: Place::Root }
    }

    /// Việc của cả khách mà module chỉ hỏi "có permission không" (`Principal::require`, permission không theo nút).
    pub(crate) const fn in_tenant(permission: &'static str) -> Self {
        Responsible { permission, place: Place::Unit(None) }
    }

    /// Việc của đơn vị `unit` (`None`: của cả khách): đúng những người mà `require_at` cho qua ở đơn vị đó, kể cả người giữ
    /// ở đơn vị cha.
    pub(crate) const fn at(permission: &'static str, unit: Option<Uuid>) -> Self {
        Responsible { permission, place: Place::Unit(unit) }
    }

    /// Việc ở đơn vị `unit` mà permission không theo nút, nhưng module nguồn còn xét người đó với tới đơn vị ấy không: người
    /// giữ permission nhờ membership ở đơn vị hay đơn vị trên nó, không phải người của nhánh khác.
    pub(crate) const fn in_line(permission: &'static str, unit: Option<Uuid>) -> Self {
        Responsible { permission, place: Place::Line(unit) }
    }
}

/// Báo người phụ trách `who`, trừ `except` (người vừa tự làm việc đó); không tới được ai thì mọi quản trị viên của khách.
/// `notification.recipient` không dùng tới. Đường rơi về quản trị viên không trừ `except`: thừa còn hơn không ai biết.
pub(crate) async fn tell(
    service: &NotificationsService,
    tenant: &TenantContext,
    who: Responsible,
    except: Option<Uuid>,
    mut notification: Notification,
) -> Result<(), Error> {
    if to_holders(service, tenant, who, except, &notification).await? {
        return Ok(());
    }
    notification.recipient = Recipient::TenantAdmins;
    service.notify(tenant, notification).await?;
    Ok(())
}

/// Báo đúng một người `user`: tài khoản đã xoá (hay thuộc khách khác) hoặc tài khoản dịch vụ thì thôi — không còn ai để báo, và
/// lỗi `recipient_unknown` sẽ làm event giao lại mãi. Lỗi khác trả về.
pub(crate) async fn tell_person(
    service: &NotificationsService,
    tenant: &TenantContext,
    user: Uuid,
    mut notification: Notification,
) -> Result<(), Error> {
    if let Some(users) = &service.users
        && users.find(tenant, user).await?.is_none_or(|found| found.service_account)
    {
        return Ok(());
    }
    notification.recipient = Recipient::User(user);
    service.notify(tenant, notification).await?;
    Ok(())
}

/// Câu hỏi gửi bên tra người giữ quyền.
enum Asked {
    At(HolderQuery),
    AtAny(ReachQuery),
}

/// Gửi `notification` tới từng người phụ trách. `true`: ít nhất một người có tin (vừa ghi, hay đã có từ lần giao trước);
/// `false`: không tới được ai, người gọi gửi quản trị viên thay.
async fn to_holders(
    service: &NotificationsService,
    tenant: &TenantContext,
    who: Responsible,
    except: Option<Uuid>,
    notification: &Notification,
) -> Result<bool, Error> {
    let permission = who.permission;
    let Some(holders) = &service.holders else {
        return Ok(false);
    };
    // Permission không còn khai (module nguồn đổi tên mà quên sửa ở đây): không tra được → quản trị viên.
    let Some(declared) = service.declared_permission(permission) else {
        tracing::warn!(
            permission,
            "notice for permission holders: permission not declared, sent to tenant admins"
        );
        return Ok(false);
    };
    let root = root_of(tenant.id());
    let unit = |unit: Option<Uuid>| unit.map_or(root, OrgId::from_uuid);
    let asked = match who.place {
        // Không `not_inherited` thì permission không theo nút (như của `privacy`) tính cả grant ở chi nhánh.
        Place::Root => Asked::At(HolderQuery::new(declared, root).not_inherited()),
        Place::Unit(at) => Asked::At(HolderQuery::new(declared, unit(at))),
        Place::Line(at) => {
            let at = unit(at);
            let above =
                OrgTree::ancestors_of(&tenant.db().read_latest(), tenant.id(), &[at]).await?;
            // Đơn vị và gốc luôn có mặt: cây của khách có thể chưa dựng.
            let mut line: Vec<OrgId> = above.into_iter().map(|(_, ancestor)| ancestor).collect();
            line.extend([at, root]);
            line.sort_unstable_by_key(|id| id.as_uuid());
            line.dedup();
            Asked::AtAny(ReachQuery::holders(declared, line).not_inherited())
        }
    };
    let max = service.config.group_max_recipients.min(MAX_HOLDERS);
    let mut reached: u32 = 0;
    let mut delivered = false;
    let mut request = PageRequest::first(PAGE.min(max), Order::Asc);
    loop {
        let found = match &asked {
            Asked::At(query) => holders
                .holders(tenant, query, &request)
                .await
                .map(|page| page.map(|holder| (holder.user_id, holder.kind == HolderKind::Person))),
            // `reach` chỉ trả người, không trả tài khoản dịch vụ.
            Asked::AtAny(query) => holders
                .reach(tenant, query, &request)
                .await
                .map(|page| page.map(|person| (person.user_id, !person.units.is_empty()))),
        };
        let page = match found {
            Ok(page) => page,
            // Bên tra từ chối hẳn (khách tạm khoá → `tenant_suspended`, khách / đơn vị không có, truy vấn sai):
            // giao lại cũng vậy, nên quản trị viên nhận thay — hạn luật định không được mất.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Validation | ErrorKind::NotFound | ErrorKind::Forbidden
                ) =>
            {
                tracing::warn!(
                    permission,
                    code = error.code(),
                    "notice for permission holders: holder lookup refused, sent to tenant admins"
                );
                return Ok(delivered);
            }
            Err(error) => return Err(error),
        };
        for (user_id, _) in
            page.data.iter().filter(|(user_id, counts)| *counts && Some(*user_id) != except)
        {
            let mut one = notification.clone();
            one.recipient = Recipient::User(*user_id);
            // Cùng dạng khoá với nhánh quản trị viên của `notify`: người vừa là quản trị viên vừa giữ quyền không nhận
            // hai lần khi lần giao lại rơi sang nhánh kia.
            one.dedupe_key = format!("{}:{user_id}", notification.dedupe_key);
            match service.notify(tenant, one).await {
                Ok(outcome) => delivered |= !outcome.message_ids.is_empty(),
                // Lỗi của riêng người này (tài khoản vừa xoá…): bỏ người đó, không kẹt cả nhóm.
                Err(error)
                    if matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound) =>
                {
                    tracing::warn!(
                        user_id = %user_id,
                        code = error.code(),
                        "notice for permission holders skipped a holder"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        reached = reached.saturating_add(u32::try_from(page.data.len()).unwrap_or(u32::MAX));
        let (Some(_), Some(last)) = (&page.pagination.next_cursor, page.data.last()) else {
            return Ok(delivered);
        };
        if reached >= max {
            tracing::warn!(
                permission,
                max,
                "notice for permission holders stopped at its most holders"
            );
            return Ok(delivered);
        }
        request = PageRequest::first(PAGE.min(max - reached), Order::Asc).after(last.0);
    }
}

/// UUID ở `value` (chữ), nếu đọc được.
pub(crate) fn uuid_of(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|raw| raw.parse().ok())
}

/// Phần ID của `event.subject` có dạng `<prefix><id>`.
pub(crate) fn subject_id<'a>(event: &'a Delivered, prefix: &str) -> Option<&'a str> {
    event.subject.as_deref().and_then(|subject| subject.strip_prefix(prefix))
}

/// Mốc thời gian trong payload (RFC 3339) viết cho người đọc: `2026-12-10 08:00` (UTC); đọc không được thì để nguyên.
pub(crate) fn readable(value: &Value) -> String {
    let raw = value.as_str().unwrap_or_default();
    Timestamp::parse_rfc3339(raw).map_or_else(|_| raw.to_owned(), |at| at.format("%Y-%m-%d %H:%M"))
}

/// Chữ tự do người khác gõ (lý do, tên) viết trên một dòng, tối đa `max` ký tự: xuống dòng hay ký tự điều khiển thành
/// dấu cách, để chữ đó không tách thành đoạn riêng trông như câu của hệ thống trong mail.
pub(crate) fn one_line(value: &Value, max: usize) -> String {
    let raw = value.as_str().unwrap_or_default();
    let words: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").chars().take(max).collect()
}

/// Chữ do hệ thống khác đặt (mã, tên mối đe doạ) viết trên một dòng, chỉ ký tự an toàn, tối đa `max` ký tự: không
/// chen được câu hay link vào thư.
pub(crate) fn token(value: &Value, max: usize) -> String {
    let raw = value.as_str().unwrap_or_default();
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '/'))
        .take(max)
        .collect();
    if clean.is_empty() { "-".to_owned() } else { clean }
}
