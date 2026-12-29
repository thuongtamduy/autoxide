//! Dời nút không được nới quyền của chính người dời.
//!
//! Dời nhánh `id` sang dưới cha mới làm grant ở tổ tiên của cha mới phủ thêm nhánh đó. Người dời đã phải ghi được cây ở
//! cả hai nơi, nhưng ngoài ra có thể giữ quyền khác chỉ ở một nhánh (vd quản lý cửa hàng ở vùng R2): dời một cửa hàng
//! của vùng khác vào R2 là tự cấp cho mình quyền đó trên cửa hàng ấy. Luật: sau khi dời, mọi permission của người dời
//! phủ được nhánh dời đi thì trước khi dời cũng đã phủ — không nhận thêm phạm vi nhờ dời.
//!
//! Xét hai mức, khớp luật của kernel (`access::decision`):
//! - **mọi bản ghi** của nhánh: grant `tenant`, `subtree` ở nút hay tổ tiên, `unit` ở đúng nút khi nút không có con;
//! - **bản ghi của chính mình**: thêm grant `own` ở nút hay tổ tiên — kernel cho GHI bản ghi của mình trong cả nhánh của
//!   nút giữ `own`, nên `own` ở cha mới cũng nới. Có `own` ở nút rồi mà nhận thêm `subtree` thì là nới (từ bản ghi của
//!   mình thành mọi bản ghi), nên hai mức phải xét riêng.
//!
//! Nút tổ chức không có chủ: với permission của module này `own` chỉ là `unit`. Bảng của module khác thì không biết có
//! chủ hay không, nên xét theo phía chặt.
//!
//! API key hay client OAuth chỉ mang một phần quyền của người chủ, nhưng nút dời đi rồi thì chính người đó được thêm quyền:
//! xét cả quyền đầy đủ của họ ([`person_behind`]), không chỉ phần credential mang. Người có mọi permission ở độ sâu `tenant` không nhận thêm được gì.

use autoxide_kernel::access::{Principal, Recheck, Scope};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};

/// Quyền đầy đủ hiện tại của người đứng sau `principal`. `None`: phiên đăng nhập của người mà khách này không có tài khoản
/// (nhân sự nền tảng vào hỗ trợ) — phiên mang sẵn mọi quyền của họ ở đây. Credential hẹp quyền (API key, OAuth…) mà không tra
/// được người chủ thì từ chối: không biết dời có nới quyền của họ hay không.
pub(crate) async fn person_behind(
    recheck: Option<&Recheck>,
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<Option<Principal>, Error> {
    let authenticator = match recheck {
        Some(recheck) => recheck.authenticator()?,
        None => None,
    };
    let person = match authenticator {
        Some(authenticator) => authenticator.principal_of(tenant, principal.user_id()).await?,
        None => None,
    };
    if person.is_none() && !principal.is_session() {
        return Err(Error::forbidden(
            "organizations.move_needs_session",
            "The full permissions of the person behind this API key or app cannot be read, so the server cannot tell \
             whether the move would widen them. Move the unit while signed in as a person.",
        ));
    }
    Ok(person)
}

/// `Ok` nếu dời nút `id` sang dưới `parent` không cho `principal` thêm permission nào trên nút `id` (và nhánh của nó);
/// không thì 403 `organizations.move_widens_access`. Chạy trong transaction của lệnh dời, TRƯỚC khi đổi cây.
pub(crate) async fn require_no_widening(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    id: OrgId,
    parent: OrgId,
) -> Result<(), Error> {
    // Toàn quyền: mọi permission đã ở độ sâu `tenant`, dời không thêm gì.
    let Some(map) = principal.grant_map() else { return Ok(()) };
    let mut before = OrgTree::ancestors(transaction, tenant.id(), id).await?;
    before.push(id);
    let mut after = OrgTree::ancestors(transaction, tenant.id(), parent).await?;
    after.extend([parent, id]);
    // Nút con dời theo: grant `unit` ở đúng nút `id` không phủ chúng, nên chỉ grant phủ cả nhánh mới tính.
    let branch = transaction
        .find::<crate::entity::Unit>()
        .filter(crate::entity::Unit::PARENT_ID.eq(Some(id.as_uuid())))
        .exists()
        .await?;
    for (permission, grants) in map {
        // Nút không có chủ: `own` trên permission của module này là `unit` (`permissions.rs`).
        let unowned = permission.starts_with("organizations.");
        let covers = |chain: &[OrgId], own_records: bool| {
            grants.iter().any(|grant| match grant.scope {
                Scope::Tenant => true,
                Scope::Subtree => chain.contains(&grant.org),
                Scope::Own if !unowned => own_records && chain.contains(&grant.org),
                // Chỉ đúng nút đó (dời không đổi), không phủ nút con.
                _ => !branch && grant.org == id,
            })
        };
        let gains =
            |own_records: bool| covers(&after, own_records) && !covers(&before, own_records);
        if gains(false) || gains(true) {
            tracing::warn!(%permission, unit = %id.as_uuid(), "unit move refused: it would widen the mover's access");
            return Err(Error::forbidden(
                "organizations.move_widens_access",
                "Moving this unit there would give you `{permission}` on it, which you do not have now. Ask \
                 someone who already has that permission on the unit, or on the whole tenant, to move it.",
            )
            .with_param("permission", permission));
        }
    }
    Ok(())
}
