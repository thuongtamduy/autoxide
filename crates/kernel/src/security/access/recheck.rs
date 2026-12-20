//! Checking again, before work that runs later as a person writes anything, that the person may still do it
//! ([`PrincipalSnapshot::recheck`]): a bulk import, a mail sent on someone's behalf, a unit's webhook.

use super::{Authenticator, Permission, PermissionCatalog, Principal, PrincipalSnapshot};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// Error code when the person a background job acts for can no longer act: the account was deleted or locked, the
/// sign-in session the work was started from ended, they entered from another tenant, or nothing can check them any
/// more.
pub const ACTOR_REVOKED: &str = "actor_revoked";

/// Error code when the API key or OAuth grant a background job was started with was revoked.
pub const CREDENTIAL_REVOKED: &str = "credential_revoked";

/// Error code when the person a background job acts for still exists but lost a permission the job needs.
pub const PERMISSION_REVOKED: &str = "permission_revoked";

/// Which current permissions of the person [`PrincipalSnapshot::recheck`] narrows the snapshot to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rights {
    /// What they may do at this moment ([`Authenticator::acting_principal_of`]): limits on when they may act (a
    /// membership's hours) apply. For work that writes as them now (a bulk import, a mail sent for them).
    Acting,
    /// Their standing permissions ([`Authenticator::principal_of`]): for something that keeps a reach on their
    /// behalf and would stop for good on a refusal (a unit's webhook pauses), so it must not stop out of hours.
    Standing,
}

fn actor_revoked() -> Error {
    Error::forbidden(
        "actor_revoked",
        "The person this work runs for can no longer act: their account was deleted or locked, the sign-in session it \
         was started from ended, they entered from another tenant, or the server's account module cannot check them \
         again. Start it again as someone who may.",
    )
}

fn credential_revoked() -> Error {
    Error::forbidden(
        "credential_revoked",
        "The API key or OAuth grant this work was started with was revoked. Start it again with a credential in \
         force.",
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
    /// what the person's current permissions (`rights`) also reach, so a permission or role revoked meanwhile is gone
    /// and one granted meanwhile does not reach the work. Every other property of the snapshot stays (credential,
    /// node and record fence, read-only).
    ///
    /// Fails with 403 [`CREDENTIAL_REVOKED`] when the API key or OAuth grant the snapshot carries was revoked
    /// ([`Authenticator::credential_active`]); with 403 [`ACTOR_REVOKED`] when the account no longer acts (deleted,
    /// locked), when the snapshot was taken in another tenant or by someone who entered from another tenant
    /// (delegation, support, platform staff: their entry cannot be checked without a request) or who views as another
    /// user (read-only), and when there is no `authenticator` to ask; with 403 [`PERMISSION_REVOKED`] when the result lacks one of `needs`. Any other error
    /// comes from the authenticator (e.g. its database) and is worth retrying.
    ///
    /// Call it before the work starts and again between its batches. Work started from a request with a sign-in
    /// session fails with [`ACTOR_REVOKED`] under [`Rights::Acting`] once that session ended, when the authenticator
    /// answers [`Authenticator::session_active`]. With [`Rights::Acting`], a membership whose hours do not hold now
    /// fails it; a plan that no longer allows API keys fails it too (the work does not wait for them).
    #[autoxide_macros::unstable_pub]
    pub async fn recheck(
        &self,
        tenant: &TenantContext,
        authenticator: Option<&dyn Authenticator>,
        catalog: &PermissionCatalog,
        rights: Rights,
        needs: &[&Permission],
    ) -> Result<Principal, Error> {
        let snapshot = self.restore();
        // Người đi vào từ khách khác (uỷ quyền, hỗ trợ, nhân sự nền tảng) chỉ có quyền qua lối vào lúc request; job
        // không có request để kiểm lại lối vào đó, nên đóng thay vì tin bản chụp.
        // "Xem như" (người xem mượn mắt người khác, chỉ đọc) cũng vậy: job ghi thay người bị xem là việc người xem
        // không được làm.
        if snapshot.tenant_id() != tenant.id()
            || snapshot.operator_from().is_some()
            || snapshot.viewer().is_some()
            || matches!(
                snapshot.access(),
                super::AccessPath::Delegation(_) | super::AccessPath::Support(_)
            )
        {
            return Err(actor_revoked());
        }
        // Không có bộ xác thực thì không kiểm lại được: đóng, không tin bản chụp.
        let Some(authenticator) = authenticator else { return Err(actor_revoked()) };
        if let Some(credential) = snapshot.credential_id()
            && !authenticator.credential_active(tenant, credential).await?
        {
            return Err(credential_revoked());
        }
        // Việc ghi ngay thay người (`Acting`) bắt đầu từ một phiên đăng nhập dừng khi phiên đó kết thúc (đăng xuất, bị
        // thu hồi). `Standing` (webhook của một nhánh) giữ quyền thường trực: người cấu hình đăng xuất không tắt nó.
        if rights == Rights::Acting
            && let Some(session) = self.session_id()
            && !authenticator.session_active(tenant, self.user_id(), session).await?
        {
            return Err(actor_revoked());
        }
        let current = match rights {
            Rights::Acting => authenticator.acting_principal_of(tenant, self.user_id()).await?,
            Rights::Standing => authenticator.principal_of(tenant, self.user_id()).await?,
        };
        let Some(current) = current else { return Err(actor_revoked()) };
        // Thu hẹp BẢN CHỤP theo quyền hiện tại (không phải ngược lại): giữ nguyên key, rào, chỉ-đọc… của bản chụp, chỉ
        // cắt grant và role chia sẻ. Quyền bị cấm thêm bằng role đã vắng trong grant hiện tại nên cũng bị cắt.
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
        // Phiên đăng nhập đã kết thúc (đăng xuất, bị thu hồi).
        ended: Mutex<HashSet<Uuid>>,
        // Ngoài khung giờ của membership: lúc này người đó không hành động được, quyền thường trực vẫn còn.
        off_hours: Mutex<bool>,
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

        async fn acting_principal_of(
            &self,
            tenant: &TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            if *self.off_hours.lock().unwrap() {
                return Ok(Some(Principal::new(user_id, Vec::<String>::new())));
            }
            self.principal_of(tenant, user_id).await
        }

        async fn credential_active(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
            Ok(!self.revoked.lock().unwrap().contains(&id))
        }

        async fn session_active(
            &self,
            _: &TenantContext,
            _: Uuid,
            session: Uuid,
        ) -> Result<bool, Error> {
            Ok(!self.ended.lock().unwrap().contains(&session))
        }
    }

    // Việc bắt đầu từ một phiên đăng nhập dừng khi phiên đó kết thúc; việc không mang phiên (key, job hệ thống) không bị
    // ảnh hưởng; bản chụp lưu qua JSON vẫn giữ phiên.
    #[tokio::test]
    async fn dang_xuat_dung_viec_bat_dau_tu_phien_do() {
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
        let session = Uuid::from_u128(0x5e55);
        let fake = Fake::default();
        fake.people.lock().unwrap().push(Principal::new(user, ["lab.write".to_owned()]));
        let snapshot =
            Principal::new(user, ["lab.write".to_owned()]).with_session(session).snapshot();
        let stored: PrincipalSnapshot =
            serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap();
        assert_eq!(stored.session_id(), Some(session));
        let catalog = catalog();
        stored.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE]).await.unwrap();

        fake.ended.lock().unwrap().insert(session);
        let error = stored
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);
        // `Standing` (webhook của một nhánh): người cấu hình đăng xuất không tắt nó.
        stored.recheck(&tenant, Some(&fake), &catalog, Rights::Standing, &[&WRITE]).await.unwrap();
        // Không mang phiên: không hỏi phiên nào.
        let without = Principal::new(user, ["lab.write".to_owned()]).snapshot();
        assert_eq!(without.session_id(), None);
        without.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE]).await.unwrap();
    }

    // Bộ xác thực chỉ cài phần bắt buộc: không nói được key hay phiên còn hiệu lực → việc bắt đầu bằng key / phiên bị
    // từ chối (mặc định đóng); việc không mang key hay phiên vẫn chạy.
    struct Minimal(Principal);

    #[async_trait::async_trait]
    impl Authenticator for Minimal {
        async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
            Err(Error::unauthenticated("x", "x"))
        }

        async fn principal_of(
            &self,
            _: &TenantContext,
            _: Uuid,
        ) -> Result<Option<Principal>, Error> {
            Ok(Some(self.0.clone()))
        }
    }

    #[tokio::test]
    async fn mac_dinh_khong_tin_key_va_phien() {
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
        let person = Principal::new(user, ["lab.write".to_owned()]);
        let minimal = Minimal(person.clone());
        let catalog = catalog();
        let run = async |snapshot: PrincipalSnapshot| {
            snapshot.recheck(&tenant, Some(&minimal), &catalog, Rights::Acting, &[&WRITE]).await
        };
        let key = person.clone().via_api_key(Uuid::from_u128(9)).snapshot();
        assert_eq!(run(key).await.unwrap_err().code(), CREDENTIAL_REVOKED);
        let session = person.clone().with_session(Uuid::from_u128(0x5e55)).snapshot();
        assert_eq!(run(session).await.unwrap_err().code(), ACTOR_REVOKED);
        run(person.snapshot()).await.unwrap();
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
        let ok = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap();
        assert_eq!(ok.credential_id(), Some(key), "vẫn là key, không thành phiên của người");
        assert!(!ok.has(&READ));

        // Bản chụp ở khách khác (cùng người): không kiểm lại được lối vào, đóng.
        let other = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xbeef));
        let foreign = Principal::new(user, ["lab.write".to_owned()]).in_tenant(other).snapshot();
        let error =
            foreign.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);

        // Người vào từ khách khác (nhân viên nền tảng, uỷ quyền, hỗ trợ): job không kiểm lại được lối vào, đóng.
        let home = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xcafe));
        let entered = [
            Principal::new(user, ["lab.write".to_owned()]).in_tenant(home).operating(tenant.id()),
            Principal::new(user, ["lab.write".to_owned()])
                .with_access(crate::access::AccessPath::Delegation(Uuid::from_u128(1))),
            Principal::new(user, ["lab.write".to_owned()])
                .with_access(crate::access::AccessPath::Support(Uuid::from_u128(2))),
            // "Xem như": người xem không ghi thay người bị xem, kể cả qua job.
            Principal::new(user, ["lab.write".to_owned()]).viewed_by(Uuid::from_u128(3)),
        ];
        for principal in entered {
            let error = principal
                .snapshot()
                .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
                .await
                .unwrap_err();
            assert_eq!(error.code(), ACTOR_REVOKED, "{principal:?}");
        }

        // Role bị gỡ khỏi người đó: chia sẻ cho role đó không còn tới job.
        let (sales, ops) = (Uuid::from_u128(0x5a), Uuid::from_u128(0x0b));
        *fake.people.lock().unwrap() = vec![
            Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()]).with_roles([ops]),
        ];
        let with_roles =
            Principal::new(user, ["lab.write".to_owned()]).with_roles([sales, ops]).snapshot();
        let ok =
            with_roles.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[]).await.unwrap();
        assert_eq!(ok.roles(), [ops]);
        *fake.people.lock().unwrap() =
            vec![Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()])];

        // Key gắn nhánh (rào nút): quyền hiện tại của người đó rộng cả khách vẫn không đưa job ra khỏi rào.
        let branch = crate::tenancy::OrgId::from_uuid(Uuid::from_u128(0xa));
        let fenced = Principal::new(user, ["lab.write".to_owned()])
            .via_api_key(key)
            .with_fence(branch)
            .snapshot();
        let ok = fenced.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[]).await.unwrap();
        assert_eq!(ok.fence(), Some(branch));
        // Key "chỉ bản ghi đã chọn" (rào bản ghi): giữ nguyên.
        let selected = Principal::new(user, ["lab.write".to_owned()])
            .via_api_key(key)
            .with_record_fence(["lab.write".to_owned()])
            .snapshot();
        let ok =
            selected.recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[]).await.unwrap();
        assert!(ok.has_record_fence());

        // Ngoài khung giờ: việc ghi lúc này (`Acting`) bị từ chối, việc giữ quyền thường trực (`Standing`) thì không.
        *fake.off_hours.lock().unwrap() = true;
        let error = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), PERMISSION_REVOKED);
        let standing = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Standing, &[&WRITE])
            .await
            .unwrap();
        assert!(standing.has(&WRITE));
        *fake.off_hours.lock().unwrap() = false;

        // Không có bộ xác thực: đóng.
        let error =
            snapshot.recheck(&tenant, None, &catalog, Rights::Acting, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);

        // Gỡ permission: lỗi nêu permission thiếu.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.read".to_owned()])];
        let error = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), PERMISSION_REVOKED);
        assert_eq!(error.kind(), crate::error::ErrorKind::Forbidden);

        // Thu hồi key.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.write".to_owned()])];
        fake.revoked.lock().unwrap().insert(key);
        let error = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), CREDENTIAL_REVOKED);

        // Xoá tài khoản.
        fake.revoked.lock().unwrap().clear();
        fake.people.lock().unwrap().clear();
        let error = snapshot
            .recheck(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);
    }
}
