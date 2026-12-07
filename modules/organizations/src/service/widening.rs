//! Dời nút không được nới quyền của chính người dời.
//!
//! Dời nhánh `id` sang dưới cha mới làm mọi grant độ sâu `subtree` ở tổ tiên của cha mới phủ thêm nhánh đó. Người dời
//! đã phải ghi được cây ở cả hai nơi, nhưng ngoài ra có thể giữ quyền khác chỉ ở một nhánh (vd quản lý cửa hàng ở vùng
//! R2): dời một cửa hàng của vùng khác vào R2 là tự cấp cho mình quyền đó trên cửa hàng ấy. Luật: sau khi dời, mọi
//! permission của người dời phủ được nhánh dời đi thì trước khi dời cũng đã phủ — không nhận thêm phạm vi nhờ dời. Nút
//! có nút con thì xét cả nhánh: grant `unit` / `own` ở chính nút không phủ nút con, còn grant `subtree` ở tổ tiên mới
//! thì phủ. Người có mọi permission ở độ sâu `tenant` không nhận thêm được gì.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};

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
    // Nút con dời theo: grant ở đúng nút `id` không phủ chúng, nên chỉ grant phủ cả nhánh mới tính.
    let branch = transaction
        .find::<crate::entity::Unit>()
        .filter(crate::entity::Unit::PARENT_ID.eq(Some(id.as_uuid())))
        .exists()
        .await?;
    for (permission, grants) in map {
        let covers =
            |chain: &[OrgId]| grants.iter().any(|grant| reaches(*grant, id, chain, branch));
        if covers(&after) && !covers(&before) {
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

/// Grant `grant` có phủ nút `id` (`branch`: cả nhánh của nó) khi chuỗi tổ tiên của nút (gồm chính nó) là `chain` không.
fn reaches(grant: Grant, id: OrgId, chain: &[OrgId], branch: bool) -> bool {
    match grant.scope {
        Scope::Tenant => true,
        Scope::Subtree => chain.contains(&grant.org),
        // `unit` / `own` chỉ ở đúng nút đó (dời không đổi), không phủ nút con.
        _ => !branch && grant.org == id,
    }
}
