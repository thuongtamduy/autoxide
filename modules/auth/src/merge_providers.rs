//! Gộp khách: nhà cung cấp đăng nhập của khách bị gộp và danh tính liên kết qua chúng (luật ở `merge_access.rs`).

use std::collections::HashSet;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{Narrowed, NarrowedValue, RelocationContext};
use uuid::Uuid;

use crate::merge_access::{ids, list};
use crate::oidc::identity::IdentityRow;
use crate::oidc::provider::ProviderRow;
use crate::passkey::entity::PasskeyRow;
use crate::user::entity::UserRow;

/// Nhà cung cấp đăng nhập của khách bị gộp: những cái chỉ khách đó có, rồi những cái khách nhận cũng có.
async fn providers(
    context: &RelocationContext,
) -> Result<(Vec<ProviderRow>, Vec<ProviderRow>), Error> {
    let theirs = context.source_latest().find::<ProviderRow>().all().await?;
    let ours =
        context.target_latest().find::<ProviderRow>().select((ProviderRow::ID,)).all().await?;
    let ours: HashSet<Uuid> = ids(ours).collect();
    Ok(theirs.into_iter().partition(|row| !ours.contains(&row.id)))
}

/// Từng nhà cung cấp trong `rows` kèm số người (không kể tài khoản `shared`, đang mở) mất đường đăng nhập khi nó không
/// dùng được: không mật khẩu, không passkey. Bỏ nhà cung cấp không ai dựa vào khi `unused` là `false`.
async fn relying(
    context: &RelocationContext,
    rows: &[ProviderRow],
    shared: &[Uuid],
    unused: bool,
) -> Result<Vec<String>, Error> {
    let merged = context.source_latest();
    let mut named = Vec::new();
    for row in rows {
        let through = merged.sub(IdentityRow::USER_ID).filter(IdentityRow::PROVIDER_ID.eq(row.id));
        let people = merged
            .find::<UserRow>()
            .filter(UserRow::PASSWORD_HASH.is_null())
            .filter(UserRow::DISABLED_AT.is_null())
            .filter(UserRow::ID.in_sub(through))
            .filter(!UserRow::ID.in_sub(merged.sub(PasskeyRow::USER_ID)))
            .filter(!UserRow::ID.is_in(shared.iter().copied()))
            .count()
            .await?;
        if people > 0 || unused {
            named.push(format!("`{}` ({people})", row.slug));
        }
    }
    Ok(named)
}

/// Nhà cung cấp mới với khách nhận sang ở trạng thái tắt; danh tính ở nhà cung cấp hai khách cùng có không sang.
pub(crate) async fn narrow_providers(
    context: &RelocationContext,
    shared: &[Uuid],
    narrowed: Narrowed,
) -> Result<Narrowed, Error> {
    let (new, known) = providers(context).await?;
    let keys = |rows: &[ProviderRow]| rows.iter().map(|row| row.id).collect::<Vec<Uuid>>();
    // Chỉ nhà cung cấp trao role mặc định mới có nút mặc định (hai trường đi cùng nhau).
    let unplaced: Vec<Uuid> = new
        .iter()
        .filter(|row| row.default_role_id.is_some() && row.default_org_id.is_none())
        .map(|row| row.id)
        .collect();
    let branch = NarrowedValue::Uuid(context.merged_root().as_uuid());
    let mut narrowed = narrowed
        .write("auth_oidc_provider", "enabled", NarrowedValue::Bool(false), keys(&new))
        .write("auth_oidc_provider", "default_org_id", branch, unplaced)
        // Bảo lãnh nơi phát là việc của người ở khách nhận: họ xác nhận khi bật lại.
        .write("auth_oidc_provider", "configured_by", NarrowedValue::Null, keys(&new))
        .leave_out("auth_identity", "provider_id", keys(&known));
    let on: Vec<ProviderRow> = new.into_iter().filter(|row| row.enabled).collect();
    let closed = relying(context, &on, shared, true).await?;
    if !closed.is_empty() {
        narrowed = narrowed.warn(
            "auth_oidc_provider",
            "auth.merge_providers_off",
            format!(
                "Sign-in providers of the merged tenant come turned off: {}. In brackets: people without a password \
                 or a passkey, who cannot sign in until an administrator of the receiving tenant reviews the \
                 provider (its default role included) and turns it on with `confirm_source`, or they set a password from a reset email.",
                list(closed)
            ),
        );
    }
    let unlinked = relying(context, &known, shared, false).await?;
    if !unlinked.is_empty() {
        narrowed = narrowed.warn(
            "auth_identity",
            "auth.merge_identities_left_out",
            format!(
                "Accounts only the merged tenant has are no longer linked to the sign-in providers both tenants \
                 have: {}. In brackets: people without a password or a passkey, who set one from a reset email and \
                 can then link the provider again.",
                list(unlinked)
            ),
        );
    }
    Ok(narrowed)
}
