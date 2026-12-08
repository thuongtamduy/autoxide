//! Permission của module `content`.
//!
//! `content.write_own` / `content.publish_own` cho AI agent: chỉ làm trên mục do chính bên gọi
//! tạo — cùng người dùng **và** cùng API key (hai agent dùng hai key của một người không đụng
//! bài của nhau).

use autoxide_kernel::access::{OrgTarget, Permission, Principal, Risk, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};

use crate::entries::Entry;

pub(crate) const CONTENT_READ: ScopedPermission = ScopedPermission::new(
    "content.read",
    "Read drafts, revisions and schedules of posts and pages.",
);
pub(crate) const CONTENT_WRITE: ScopedPermission = ScopedPermission::new(
    "content.write",
    "Create posts and pages, edit drafts, add translations, restore revisions, make preview links.",
);
pub(crate) const CONTENT_WRITE_OWN: ScopedPermission = ScopedPermission::new(
    "content.write_own",
    "Like content.write, but only on entries the caller created (same user and same API key). \
     Meant for AI agents.",
);
pub(crate) const CONTENT_PUBLISH: ScopedPermission = ScopedPermission::new(
    "content.publish",
    "Publish, unpublish, archive and schedule posts and pages; move published pages; change the \
     terms and authors of published entries.",
);
pub(crate) const CONTENT_PUBLISH_OWN: ScopedPermission = ScopedPermission::new(
    "content.publish_own",
    "Publish and unpublish only entries the caller created (same user and same API key); no \
     archive, delete, move or schedule. Meant for AI agents.",
);
pub(crate) const CONTENT_DELETE: ScopedPermission =
    ScopedPermission::new("content.delete", "Delete posts and pages for good.")
        .with_risk(Risk::Destructive);
pub(crate) const CONTENT_MANAGE: Permission =
    Permission::new("content.manage", "Manage categories, tags, authors and redirects.");

pub(crate) const CONTENT_BANNERS: ScopedPermission = ScopedPermission::new(
    "content.banners",
    "Create, edit, schedule, order and archive banners of display placements, for the \
     organization units in reach.",
);

pub(crate) const CONTENT_THEMES: ScopedPermission = ScopedPermission::new(
    "content.themes.manage",
    "Change the look of websites (colors, fonts, spacing, logo) for the organization units in reach.",
);

pub(crate) const CONTENT_TYPES: ScopedPermission = ScopedPermission::new(
    "content.types.manage",
    "Create, change and delete the tenant's own content types (team, projects, branches…).",
);

// Theo nút (bước 34): đọc, viết, đăng, xoá áp theo độ sâu — người của một cửa hàng chỉ làm
// trên bài của cửa hàng mình. `content.manage` (danh mục, thẻ, tác giả, chuyển hướng) giữ cấp khách.

pub(crate) fn all() -> Vec<Permission> {
    vec![
        CONTENT_READ.permission(),
        CONTENT_WRITE.permission(),
        CONTENT_WRITE_OWN.permission(),
        CONTENT_PUBLISH.permission(),
        CONTENT_PUBLISH_OWN.permission(),
        CONTENT_DELETE.permission(),
        CONTENT_MANAGE,
        CONTENT_BANNERS.permission(),
        CONTENT_THEMES.permission(),
        CONTENT_TYPES.permission(),
    ]
}

/// Mục `entry` do chính `principal` tạo: cùng người dùng và cùng credential uỷ quyền — API key hay grant OAuth
/// (hay cùng không có). Cột `created_by_api_key_id` giữ ID credential đó.
pub(crate) fn owns(principal: &Principal, entry: &Entry) -> bool {
    entry.created_by == Some(principal.user_id())
        && entry.created_by_api_key_id == principal.credential_id()
}

/// Có `content.write` hoặc `content.write_own` không (được tạo mục mới; kiểm trước khi đọc mục
/// để người không có quyền nhận 403 chứ không phải 404). Thiếu cả hai: lỗi nêu `content.write`.
pub(crate) fn require_create(principal: &Principal) -> Result<(), Error> {
    if holds(principal, &CONTENT_WRITE_OWN) {
        Ok(())
    } else {
        principal.may_attempt(&CONTENT_WRITE)
    }
}

/// Có `content.publish` hoặc `content.publish_own` không (kiểm trước khi đọc mục).
pub(crate) fn require_some_publish(principal: &Principal) -> Result<(), Error> {
    if holds(principal, &CONTENT_PUBLISH_OWN) {
        Ok(())
    } else {
        principal.may_attempt(&CONTENT_PUBLISH)
    }
}

/// `principal` giữ `permission` ở một nút nào đó (lời hỏi sớm, chưa xét nút của mục): chọn giữa bản thường và bản
/// `_own`. Không đủ để chạm một mục — nút của mục kiểm sau bằng [`require_org`] / [`require_write_in`].
pub(crate) fn holds(principal: &Principal, permission: &ScopedPermission) -> bool {
    principal.may_attempt(permission).is_ok()
}

/// Được sửa `entry` không: `content.write`, hoặc `content.write_own` trên mục của mình.
pub(crate) fn require_write(principal: &Principal, entry: &Entry) -> Result<(), Error> {
    scoped(principal, entry, &CONTENT_WRITE, &CONTENT_WRITE_OWN)
}

/// Được đăng / gỡ `entry` không: `content.publish`, hoặc `content.publish_own` trên mục của
/// mình.
pub(crate) fn require_publish(principal: &Principal, entry: &Entry) -> Result<(), Error> {
    scoped(principal, entry, &CONTENT_PUBLISH, &CONTENT_PUBLISH_OWN)
}

fn scoped(
    principal: &Principal,
    entry: &Entry,
    any: &ScopedPermission,
    own: &ScopedPermission,
) -> Result<(), Error> {
    if holds(principal, any) {
        return Ok(());
    }
    if holds(principal, own) {
        return if owns(principal, entry) { Ok(()) } else { Err(not_owner()) };
    }
    principal.may_attempt(any)
}

/// Quyền viết của `principal` chỉ là `content.write_own` (không có `content.write`). Gọi sau
/// `require_create`/`require_write`. Người như vậy (thường là AI agent) bị giới hạn thêm: mục
/// luôn mang `ai_generated`, trang cha phải là của mình, chỉ gắn hồ sơ tác giả của chính mình.
pub(crate) fn write_own_only(principal: &Principal) -> bool {
    !holds(principal, &CONTENT_WRITE)
}

/// Quyền đăng của `principal` chỉ là `content.publish_own` (không có `content.publish`). Người
/// như vậy không đăng lại mục đã lưu trữ, không tự đặt `published_at`, không đăng đè lên chuyển
/// hướng làm tay.
pub(crate) fn publish_own_only(principal: &Principal) -> bool {
    !holds(principal, &CONTENT_PUBLISH)
}

/// Được đặt mục dưới trang cha `parent` không: có `content.write`, hoặc trang cha là của mình.
/// Không thì trang con của người chỉ có `content.write_own` sẽ chặn chủ trang cha gỡ hay xoá nó.
pub(crate) fn require_parent(principal: &Principal, parent: &Entry) -> Result<(), Error> {
    if !write_own_only(principal) || owns(principal, parent) { Ok(()) } else { Err(not_owner()) }
}

pub(crate) fn not_owner() -> Error {
    Error::forbidden(
        "content.not_owner",
        "This entry was created by someone else (or with another API key); your permission only \
         covers entries you created.",
    )
}

/// Người gọi có thấy trang cha `parent` không: trang đang công khai (ai cũng thấy; vd trang của nút cấp
/// trên hiện trên website của người gọi), trang của chính họ, hay trong phạm vi `content.read` theo nút
/// (không có `content.read`: phạm vi viết của họ).
pub(crate) async fn parent_visible(
    principal: &Principal,
    tenant: &TenantContext,
    parent: &Entry,
) -> Result<bool, Error> {
    if parent.status == "published" || owns(principal, parent) {
        return Ok(true);
    }
    // Không có `content.read`: thấy được thứ mình viết được (phạm vi của chính việc viết quyết, theo luật ĐỌC —
    // thấy không phải ghi). Nút đang khoá không đổi việc thấy: việc viết báo lỗi riêng.
    let need = if holds(principal, &CONTENT_READ) { Need::Read } else { Need::Write };
    match require_visible(principal, tenant, parent, need).await {
        Ok(()) => Ok(true),
        Err(error)
            if error.code() == "content.not_found"
                || error.code() == "org_out_of_scope"
                || error.code() == "content.not_owner" =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Kiểm trang cha `parent` khi đặt một trang dưới nó: `Ok(false)` khi người gọi không được thấy nó (báo
/// như không có, không lộ nó tồn tại), `Err(not_owner)` khi thấy mà không được đặt trang dưới nó.
pub(crate) async fn check_parent_access(
    principal: &Principal,
    tenant: &TenantContext,
    parent: &Entry,
) -> Result<bool, Error> {
    if !parent_visible(principal, tenant, parent).await? {
        return Ok(false);
    }
    match require_parent(principal, parent) {
        Ok(()) => Ok(true),
        // Người không có `content.read` chỉ thấy bài của mình và bài đang công khai: bản nháp của
        // người khác như không có.
        Err(_) if !holds(principal, &CONTENT_READ) && parent.status != "published" => Ok(false),
        Err(error) => Err(error),
    }
}

/// Việc cần làm trên một mục, để chọn permission khi kiểm phạm vi theo nút.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    Read,
    Write,
    Publish,
    Delete,
}

/// Đích kiểm quyền của mục: nút sở hữu và người tạo. Mục là loại CÓ chủ: mục mất người tạo (tài khoản bị xoá,
/// `created_by` NULL) là của không ai — độ sâu `own` không với tới, khớp điều kiện danh sách (lọc theo cột
/// `created_by`), không như `unit` ở nút của grant.
pub(crate) fn target(tenant: &TenantContext, entry: &Entry) -> OrgTarget {
    let org = entry.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
    OrgTarget::owned(org, entry.created_by)
}

/// Nút của website nút `org` và các nút cấp trên (gần nhất trước): thứ một trang của nút `org` được dùng
/// (trang cha, khu dùng chung). Nút không còn trong cây: rỗng.
pub(crate) async fn website_lineage(
    tenant: &TenantContext,
    org: OrgId,
) -> Result<Vec<uuid::Uuid>, Error> {
    match autoxide_kernel::unstable::tenancy::Site::of(tenant, org).await {
        Ok(site) => Ok(site.lineage_ids()),
        Err(error) if error.code() == "site_not_found" => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Permission dùng cho việc `need` của `principal` (bản `_own` khi chỉ có bản đó).
fn permission_for(principal: &Principal, need: Need) -> &'static ScopedPermission {
    match need {
        Need::Read => &CONTENT_READ,
        Need::Write if holds(principal, &CONTENT_WRITE) => &CONTENT_WRITE,
        Need::Write => &CONTENT_WRITE_OWN,
        Need::Publish if holds(principal, &CONTENT_PUBLISH) => &CONTENT_PUBLISH,
        Need::Publish => &CONTENT_PUBLISH_OWN,
        Need::Delete => &CONTENT_DELETE,
    }
}

/// Phạm vi theo nút của `principal` phủ mục `entry` cho việc `need` (bước 34). Gọi SAU kiểm
/// permission thường (`require_write`, `require_publish`…). Không đọc được mục → 404
/// `content.not_found` (không lộ mục tồn tại); đọc được mà không ghi được → 403
/// `org_out_of_scope`. Việc ghi còn từ chối nút đang khoá (`org_frozen`).
///
/// Đọc và ghi theo hai luật của kernel: ĐỌC mục của mình (độ sâu `own`) được ở mọi nút; GHI (sửa, đăng, gỡ, xoá…)
/// mục của mình chỉ khi nút của mục nằm trong nhánh của nút được cấp `own`. Kiểm này chạy trên kết nối đọc, không
/// khoá (chỗ gọi có thể đang giữ transaction ghi; SQLite chỉ một kết nối ghi): service tự mở transaction ghi thì
/// kiểm lại bên trong bằng [`require_write_in`].
pub(crate) async fn require_org(
    principal: &Principal,
    tenant: &TenantContext,
    entry: &Entry,
    need: Need,
) -> Result<(), Error> {
    require_visible(principal, tenant, entry, need).await?;
    if need == Need::Read {
        return Ok(());
    }
    let permission = permission_for(principal, need);
    principal
        .require_write_at_unlocked(&tenant.db().read(), permission, target(tenant, entry))
        .await
}

/// Như [`require_org`] nhưng theo luật ĐỌC, không xét nút khoá: lệnh chỉ đọc mà đòi permission của việc `need`
/// (link xem trước bản nháp cần `content.write`). Mục của mình ở nút ngoài nhánh grant `own` vẫn xem được, như đọc nó
/// qua API.
pub(crate) async fn require_org_reading(
    principal: &Principal,
    tenant: &TenantContext,
    entry: &Entry,
    need: Need,
) -> Result<(), Error> {
    require_visible(principal, tenant, entry, need).await?;
    let permission = permission_for(principal, need);
    principal.require_at(&tenant.db().read(), permission, target(tenant, entry)).await
}

/// Phần "thấy được" của [`require_org`] (luật ĐỌC): không thấy → 404 `content.not_found`. Người có `content.read`
/// thấy theo phạm vi của nó; người không có thấy theo phạm vi của chính việc `need` — và nếu việc đó chỉ là bản
/// `_own` (`content.write_own`, `content.publish_own`), chỉ thấy mục do chính mình tạo: mục của người khác như không
/// có (không phải 403 `content.not_owner`, lộ mục tồn tại).
async fn require_visible(
    principal: &Principal,
    tenant: &TenantContext,
    entry: &Entry,
    need: Need,
) -> Result<(), Error> {
    require_visible_on(principal, &tenant.db().read(), tenant, entry, need).await
}

/// [`require_visible`] trên kết nối `db` (transaction ghi: bản mới nhất).
async fn require_visible_on<D: autoxide_kernel::db::Executor>(
    principal: &Principal,
    db: &D,
    tenant: &TenantContext,
    entry: &Entry,
    need: Need,
) -> Result<(), Error> {
    let reads = holds(principal, &CONTENT_READ);
    let permission =
        if need == Need::Read || !reads { permission_for(principal, need) } else { &CONTENT_READ };
    principal.require_at(db, permission, target(tenant, entry)).await.map_err(|error| {
        if error.code() == "org_out_of_scope" {
            crate::service::entry_not_found(entry.id)
        } else {
            error
        }
    })?;
    let own_only = !reads
        && match need {
            Need::Write => write_own_only(principal),
            Need::Publish => publish_own_only(principal),
            Need::Read | Need::Delete => false,
        };
    if own_only && !owns(principal, entry) {
        return Err(crate::service::entry_not_found(entry.id));
    }
    Ok(())
}

/// Luật GHI của việc `need` (không phải `Read`) trên mục `entry`, TRONG transaction ghi `transaction` (khoá nút,
/// thấy bản mới nhất): độ sâu `own` chỉ trong nhánh của nút grant (403 `org_out_of_scope`), nút đang khoá → 403
/// `org_frozen`. Tạo mục kiểm nút do người tạo nêu; lệnh sửa / đăng / xoá kiểm lại sau [`require_org`].
pub(crate) async fn require_write_in<C: autoxide_kernel::db::Executor>(
    principal: &Principal,
    transaction: &C,
    tenant: &TenantContext,
    entry: &Entry,
    need: Need,
) -> Result<(), Error> {
    let permission = permission_for(principal, need);
    principal.require_write_at(transaction, permission, target(tenant, entry)).await
}

/// Khoá dòng mục `seen` trong `transaction` để đổi liên kết của nó (term, tác giả) và kiểm luật ghi: `content.write`
/// ở nút của mục, thêm `content.publish` khi mục đang công khai (thay đổi người đọc thấy ngay). Kiểm nút TRƯỚC khi
/// khoá dòng — thứ tự khoá chung của module (`publishing::paths`), không deadlock với lệnh đăng / dời đang giữ nút —
/// rồi kiểm lại trên bản đã khoá nếu nó khác bản đã kiểm ở chỗ quyết định quyền (vừa dời nút, đổi trạng thái).
pub(crate) async fn lock_for_links(
    principal: &Principal,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    seen: &Entry,
) -> Result<Entry, Error> {
    check_links(principal, transaction, tenant, seen).await?;
    let entry = crate::entries::lock_entry(transaction, seen.id).await?;
    if decides(&entry) != decides(seen) {
        // Mục vừa dời ra ngoài tầm thấy của người gọi: 404 như mọi lệnh khác, không lộ nó còn tồn tại.
        require_visible_on(principal, transaction, tenant, &entry, Need::Write).await?;
        check_links(principal, transaction, tenant, &entry).await?;
    }
    Ok(entry)
}

async fn check_links(
    principal: &Principal,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    entry: &Entry,
) -> Result<(), Error> {
    require_write(principal, entry)?;
    require_write_in(principal, transaction, tenant, entry, Need::Write).await?;
    if crate::entries::Status::of(entry) == crate::entries::Status::Published {
        require_publish(principal, entry)?;
        require_write_in(principal, transaction, tenant, entry, Need::Publish).await?;
    }
    Ok(())
}

/// Những gì của mục quyết định luật ghi (nút, người tạo, credential, trạng thái): kiểm trên bản đã đọc trước khi khoá
/// dòng, rồi kiểm lại trên bản đã khoá chỉ khi các giá trị này đổi.
pub(crate) fn decides(
    entry: &Entry,
) -> (Option<uuid::Uuid>, Option<uuid::Uuid>, Option<uuid::Uuid>, crate::entries::Status) {
    (entry.org_id, entry.created_by, entry.created_by_api_key_id, crate::entries::Status::of(entry))
}
