//! Checking again, before work that runs later as a person writes anything, that the person may still do it
//! ([`PrincipalSnapshot::recheck`]): a bulk import, a mail sent on someone's behalf.

use super::{Authenticator, Permission, PermissionCatalog, Principal, PrincipalSnapshot};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// Error code when the person a background job acts for can no longer act: the account was deleted or locked, the
/// API key or OAuth grant was revoked, or nothing can check it any more.
pub const ACCESS_REVOKED: &str = "access_revoked";

/// Error code when the person a background job acts for still exists but lost a permission the job needs.
pub const PERMISSION_REVOKED: &str = "permission_revoked";

fn access_revoked() -> Error {
    Error::forbidden(
        "access_revoked",
        "The person this work runs for can no longer act: their account was deleted or locked, the API key or OAuth \
         grant it was started with was revoked, they entered from another tenant, or the server's account module \
         cannot check them again. Start it again as someone who may.",
    )
}

fn permission_revoked(permission: &Permission) -> Error {
    Error::forbidden(
        "permission_revoked",
        "The person this work runs for no longer has permission `{permission}`, which it needs. Grant it again, or \
         start the work as someone who has it.",
    )
    .with_param("permission", permission.name())
}

impl PrincipalSnapshot {
    /// The snapshotted caller as they may act NOW, for work that runs later in their name: the snapshot narrowed to
    /// what the person's current permissions also reach ([`Authenticator::acting_principal_of`]), so a permission
    /// revoked meanwhile is gone and one granted meanwhile does not reach the work. Every other property of the
    /// snapshot stays (credential, node and record fence, read-only).
    ///
    /// Fails with 403 [`ACCESS_REVOKED`] when the account no longer acts (deleted, locked), when the API key or
    /// OAuth grant the snapshot carries was revoked ([`Authenticator::credential_active`]), when the snapshot was
    /// taken in another tenant or by someone who entered from another tenant (delegation, support: their entry
    /// cannot be checked without a request), and when there is no `authenticator` to ask. Fails with 403
    /// [`PERMISSION_REVOKED`] when the result lacks one of `needs`. Any other error comes from the authenticator
    /// (e.g. its database) and is worth retrying.
    ///
    /// Call it before the work starts and again between its batches. It does not see the sign-in session: signing
    /// out does not stop work already started. A membership whose hours do not hold now, or a plan that no longer
    /// allows API keys, also fails it (the work does not wait for them).
    #[autoxide_macros::unstable_pub]
    pub async fn recheck(
        &self,
        tenant: &TenantContext,
        authenticator: Option<&dyn Authenticator>,
        catalog: &PermissionCatalog,
        needs: &[&Permission],
    ) -> Result<Principal, Error> {
        let snapshot = self.restore();
        // Người đi vào từ khách khác (uỷ quyền, hỗ trợ) chỉ có quyền qua lối vào lúc request; job không có request để
        // kiểm lại lối vào đó, nên đóng thay vì tin bản chụp.
        if snapshot.tenant_id() != tenant.id()
            || snapshot.operator_from().is_some()
            || matches!(
                snapshot.access(),
                super::AccessPath::Delegation(_) | super::AccessPath::Support(_)
            )
        {
            return Err(access_revoked());
        }
        // Không có bộ xác thực thì không kiểm lại được: đóng, không tin bản chụp.
        let Some(authenticator) = authenticator else { return Err(access_revoked()) };
        if let Some(credential) = snapshot.credential_id()
            && !authenticator.credential_active(tenant, credential).await?
        {
            return Err(access_revoked());
        }
        let Some(current) = authenticator.acting_principal_of(tenant, self.user_id()).await? else {
            return Err(access_revoked());
        };
        // Thu hẹp BẢN CHỤP theo quyền hiện tại (không phải ngược lại): giữ nguyên key, rào, chỉ-đọc… của bản chụp, chỉ
        // cắt grant. Quyền bị cấm thêm bằng role đã vắng trong grant hiện tại nên cũng bị cắt.
        let mut narrowed = snapshot.bounded_by(tenant, &current, catalog).await?;
        narrowed.narrow_sharing_to(&current);
        if let Some(missing) = needs.iter().find(|permission| !narrowed.has(permission)) {
            return Err(permission_revoked(missing));
        }
        Ok(narrowed)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use uuid::Uuid;

    use super::*;
    use crate::tenancy::TenantHint;

    const WRITE: Permission = Permission::new("lab.write", "x");
    const READ: Permission = Permission::new("lab.read", "x");

    // Bộ xác thực giả: người dùng theo ID, credential đã thu hồi.
    #[derive(Default)]
    struct Fake {
        people: Mutex<Vec<Principal>>,
        revoked: Mutex<HashSet<Uuid>>,
    }

    #[async_trait::async_trait]
    impl Authenticator for Fake {
        async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
            Err(Error::unauthenticated("x", "x"))
        }

        async fn principal_of(
            &self,
            tenant: &TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            let people = self.people.lock().unwrap();
            Ok(people
                .iter()
                .find(|p| p.user_id() == user_id && p.tenant_id() == tenant.id())
                .cloned())
        }

        async fn credential_active(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
            Ok(!self.revoked.lock().unwrap().contains(&id))
        }
    }

    fn catalog() -> PermissionCatalog {
        PermissionCatalog::new(vec![("lab", vec![WRITE, READ])]).unwrap()
    }

    #[tokio::test]
    async fn kiem_lai_key_nguoi_va_permission() {
        use crate::database::Database;
        use crate::tenancy::{DEFAULT_TENANT, MAIN_PLACEMENT, TenantStatus};
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "acme",
            "Acme",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            Database::detached(),
        );
        let user = Uuid::from_u128(7);
        let key = Uuid::from_u128(9);
        let fake = Fake::default();
        fake.people
            .lock()
            .unwrap()
            .push(Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()]));
        // Key chỉ có `lab.write`: quyền đọc người đó có vẫn không tới job.
        let snapshot = Principal::new(user, ["lab.write".to_owned()]).via_api_key(key).snapshot();
        let catalog = catalog();
        let ok = snapshot.recheck(&tenant, Some(&fake), &catalog, &[&WRITE]).await.unwrap();
        assert_eq!(ok.credential_id(), Some(key), "vẫn là key, không thành phiên của người");
        assert!(!ok.has(&READ));

        // Bản chụp ở khách khác (cùng người): không kiểm lại được lối vào, đóng.
        let other = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xbeef));
        let foreign = Principal::new(user, ["lab.write".to_owned()]).in_tenant(other).snapshot();
        let error = foreign.recheck(&tenant, Some(&fake), &catalog, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACCESS_REVOKED);

        // Người vào từ khách khác (nhân viên nền tảng, uỷ quyền, hỗ trợ): job không kiểm lại được lối vào, đóng.
        let home = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xcafe));
        let entered = [
            Principal::new(user, ["lab.write".to_owned()]).in_tenant(home).operating(tenant.id()),
            Principal::new(user, ["lab.write".to_owned()])
                .with_access(crate::access::AccessPath::Delegation(Uuid::from_u128(1))),
            Principal::new(user, ["lab.write".to_owned()])
                .with_access(crate::access::AccessPath::Support(Uuid::from_u128(2))),
        ];
        for principal in entered {
            let error = principal
                .snapshot()
                .recheck(&tenant, Some(&fake), &catalog, &[])
                .await
                .unwrap_err();
            assert_eq!(error.code(), ACCESS_REVOKED, "{principal:?}");
        }

        // Role bị gỡ khỏi người đó: chia sẻ cho role đó không còn tới job.
        let (sales, ops) = (Uuid::from_u128(0x5a), Uuid::from_u128(0x0b));
        *fake.people.lock().unwrap() = vec![
            Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()]).with_roles([ops]),
        ];
        let with_roles = Principal::new(user, ["lab.write".to_owned()])
            .with_roles([sales, ops])
            .snapshot();
        let ok = with_roles.recheck(&tenant, Some(&fake), &catalog, &[]).await.unwrap();
        assert_eq!(ok.roles(), [ops]);
        *fake.people.lock().unwrap() =
            vec![Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()])];

        // Không có bộ xác thực: đóng.
        let error = snapshot.recheck(&tenant, None, &catalog, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACCESS_REVOKED);

        // Gỡ permission: lỗi nêu permission thiếu.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.read".to_owned()])];
        let error = snapshot.recheck(&tenant, Some(&fake), &catalog, &[&WRITE]).await.unwrap_err();
        assert_eq!(error.code(), PERMISSION_REVOKED);
        assert_eq!(error.kind(), crate::error::ErrorKind::Forbidden);

        // Thu hồi key.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.write".to_owned()])];
        fake.revoked.lock().unwrap().insert(key);
        let error = snapshot.recheck(&tenant, Some(&fake), &catalog, &[&WRITE]).await.unwrap_err();
        assert_eq!(error.code(), ACCESS_REVOKED);

        // Xoá tài khoản.
        fake.revoked.lock().unwrap().clear();
        fake.people.lock().unwrap().clear();
        let error = snapshot.recheck(&tenant, Some(&fake), &catalog, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACCESS_REVOKED);
    }
}
