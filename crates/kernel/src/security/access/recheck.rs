//! Checking again, before work that runs later as a person writes anything, that the person may still do it
//! ([`PrincipalSnapshot::recheck`]): a post scheduled for tomorrow 8:00, a bulk import, a mail sent on someone's behalf,
//! a unit's webhook.

use std::sync::Arc;

use super::{Authenticator, Permission, PermissionCatalog, Principal, PrincipalSnapshot};
use crate::error::Error;
use crate::module::Later;
use crate::tenancy::TenantContext;

/// Error code (403) when the person the work runs for can no longer act: the account was deleted or locked, the
/// sign-in session the work was started from ended, they entered from another tenant, or nothing can check them any
/// more.
pub const ACTOR_REVOKED: &str = "actor_revoked";

/// Error code (403) when the API key or OAuth grant the work was started with was revoked.
pub const CREDENTIAL_REVOKED: &str = "credential_revoked";

/// Error code (403) when the person the work runs for still exists but lost a permission the work needs.
pub const PERMISSION_REVOKED: &str = "permission_revoked";

/// Which current permissions of the person [`PrincipalSnapshot::recheck`] narrows the snapshot to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rights {
    /// What they may do at this moment: limits on when they may act (a membership's hours) apply. For work that
    /// writes as them now (a scheduled post, a bulk import, a mail sent for them).
    Acting,
    /// Their standing permissions: for something that keeps a reach on their behalf and would stop for good on a
    /// refusal (a unit's webhook pauses), so it must not stop out of hours.
    Standing,
}

/// What [`PrincipalSnapshot::recheck`] asks: the account module's view of people, API keys and sign-in sessions, and
/// every permission of the program. A module gets it in `start` with
/// [`StartContext::recheck`](crate::module::StartContext::recheck), keeps it in its service, and uses it while
/// serving or in a job — not during `start`, when the account module may not have started yet. Cloning is cheap.
#[derive(Clone, Debug)]
pub struct Recheck {
    authenticator: Later<dyn Authenticator>,
    catalog: PermissionCatalog,
}

impl Recheck {
    /// From the account module's authenticator and the permission catalog — for tests and binaries that assemble
    /// services themselves; a module uses `StartContext::recheck`.
    #[autoxide_macros::unstable_pub]
    pub fn new(authenticator: Later<dyn Authenticator>, catalog: PermissionCatalog) -> Self {
        Recheck { authenticator, catalog }
    }

    /// The authenticator the account module published: `Ok(None)` when none is installed (or before every module has
    /// started).
    #[autoxide_macros::unstable_pub]
    pub fn authenticator(&self) -> Result<Option<Arc<dyn Authenticator>>, Error> {
        self.authenticator.get()
    }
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

impl Recheck {
    /// Whether `now` still reaches everything `then` did (both the same person): every permission, at every unit and
    /// depth, within the same fences, with the same roles and units for record shares. Compares what they HOLD: a unit moved out
    /// of a branch, or a share that ended, is for the caller to look for. For something made of what `then` could
    /// see, before it is handed to `now`.
    pub(crate) async fn keeps_reach(
        &self,
        tenant: &TenantContext,
        then: &Principal,
        now: &Principal,
    ) -> Result<bool, Error> {
        let both = self.still_held(tenant, then, now).await?;
        Ok(both.is_some_and(|both| both.keeps_units_of(then)))
    }

    /// [`keeps_reach`](Self::keeps_reach) without the units shares go to: whether `now` still holds every permission, fence
    /// and role `then` did. For a request still running, whose person is the same but may be read with their grants at other
    /// units (every permission but a denied one counts at the root only): nothing they were let in with is gone.
    pub(crate) async fn keeps_permissions(
        &self,
        tenant: &TenantContext,
        then: &Principal,
        now: &Principal,
    ) -> Result<bool, Error> {
        Ok(self.still_held(tenant, then, now).await?.is_some())
    }

    // Phần chung của hai bên khi nó còn đủ quyền của `then`; `None` khi đã mất gì đó.
    async fn still_held(
        &self,
        tenant: &TenantContext,
        then: &Principal,
        now: &Principal,
    ) -> Result<Option<Principal>, Error> {
        // Key chỉ-bản-ghi-đã-chọn: hai key cùng chủ có grant và rào y hệt nhau, chỉ khác bản ghi được chia cho từng key.
        let other_key = now.has_record_fence() && then.api_key_id() != now.api_key_id();
        if then.user_id() != now.user_id() || then.tenant_id() != now.tenant_id() || other_key {
            return Ok(None);
        }
        let mut both = then.clone().bounded_by(tenant, now, &self.catalog).await?;
        both.narrow_sharing_to(now);
        Ok(both.covers_grants_of(then).then_some(both))
    }
}

impl PrincipalSnapshot {
    /// The snapshotted caller as they may act NOW, for work that runs later in their name (taken with
    /// [`Principal::snapshot`] when the work is queued, stored as JSON): the snapshot narrowed to what the person's
    /// current permissions (`rights`) also reach, so a permission or role revoked meanwhile is gone and one granted
    /// meanwhile does not reach the work. Every other property of the snapshot stays (credential, node and record
    /// fence, read-only). Check permissions on the result as on a request's caller.
    ///
    /// Errors (403, stable `code`):
    ///
    /// - [`CREDENTIAL_REVOKED`]: the API key or OAuth grant the snapshot carries was revoked;
    /// - [`ACTOR_REVOKED`]: the account no longer acts (deleted, locked); under [`Rights::Acting`], the sign-in session
    ///   the work was started from ended; the snapshot was taken in another tenant, or by someone who entered from
    ///   another tenant (support, platform staff: their entry cannot be checked without a request) or who
    ///   views as another user (read-only); no account module is installed to ask;
    /// - [`PERMISSION_REVOKED`]: the result lacks one of `needs` (under [`Rights::Acting`] also when a membership's
    ///   hours do not hold now).
    ///
    /// Any other error comes from the account module (e.g. its database) and is worth retrying. Call it when the work
    /// starts and again between its batches.
    pub async fn recheck(
        &self,
        tenant: &TenantContext,
        recheck: &Recheck,
        rights: Rights,
        needs: &[&Permission],
    ) -> Result<Principal, Error> {
        let authenticator = recheck.authenticator.get()?;
        self.recheck_with(tenant, authenticator.as_deref(), &recheck.catalog, rights, needs).await
    }

    async fn recheck_with(
        &self,
        tenant: &TenantContext,
        authenticator: Option<&dyn Authenticator>,
        catalog: &PermissionCatalog,
        rights: Rights,
        needs: &[&Permission],
    ) -> Result<Principal, Error> {
        let snapshot = self.restore();
        // Người đi vào từ khách khác (hỗ trợ, nhân sự nền tảng) chỉ có quyền qua lối vào lúc request; job
        // không có request để kiểm lại lối vào đó, nên đóng thay vì tin bản chụp.
        // "Xem như" (người xem mượn mắt người khác, chỉ đọc) cũng vậy: job ghi thay người bị xem là việc người xem
        // không được làm.
        if snapshot.tenant_id() != tenant.id()
            || snapshot.operator_from().is_some()
            || snapshot.viewer().is_some()
            || matches!(snapshot.access(), super::AccessPath::Support(_))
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

    // "Còn với tới mọi thứ đã với tới" chỉ hỏng khi MẤT gì đó: permission, nút, role chia sẻ, hay thêm rào; được thêm thì vẫn
    // còn đủ.
    #[tokio::test]
    async fn con_du_pham_vi_chi_hong_khi_mat_gi_do() {
        use crate::access::{Grant, Scope};
        use crate::database::Database;
        use crate::tenancy::{DEFAULT_TENANT, OrgId, TenantStatus, root_of};
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "acme",
            "Acme",
            TenantStatus::Active,
            Database::detached(),
        );
        let recheck = Recheck::new(Later::empty(), catalog());
        let (user, role) = (Uuid::now_v7(), Uuid::now_v7());
        let unit = Grant::new(OrgId::from_uuid(Uuid::now_v7()), Scope::Unit);
        let whole = Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant);
        let holding = |grants: &[(&str, Grant)]| {
            Principal::with_grants(
                user,
                grants.iter().map(|(name, grant)| ((*name).to_owned(), *grant)),
            )
        };
        let then = holding(&[("lab.read", unit)]).with_roles([role]);
        let more = holding(&[("lab.read", unit), ("lab.write", whole)]);
        for (now, keeps) in [
            (then.clone(), true),
            (more.clone().with_roles([role, Uuid::now_v7()]), true),
            (Principal::with_all_permissions(user).with_roles([role]), true),
            (more, false),
            (holding(&[("lab.write", whole)]).with_roles([role]), false),
            (then.clone().with_fence(OrgId::from_uuid(Uuid::now_v7())), false),
            (then.clone().with_record_fence(["lab.read".to_owned()]), false),
            (Principal::with_all_permissions(Uuid::now_v7()).with_roles([role]), false),
        ] {
            assert_eq!(recheck.keeps_reach(&tenant, &then, &now).await.unwrap(), keeps, "{now:?}");
        }
        // Hai key "chỉ bản ghi đã chọn" của cùng chủ: chỉ chính key đó còn với tới.
        let key = |id: u128| {
            then.clone().via_api_key(Uuid::from_u128(id)).with_record_fence(["lab.read".to_owned()])
        };
        assert!(recheck.keeps_reach(&tenant, &key(1), &key(1)).await.unwrap());
        assert!(!recheck.keeps_reach(&tenant, &key(1), &key(2)).await.unwrap());
        let everything = Principal::with_all_permissions(user);
        assert!(!recheck.keeps_reach(&tenant, &everything, &then).await.unwrap());
        assert!(recheck.keeps_reach(&tenant, &everything, &everything).await.unwrap());
    }

    // Việc bắt đầu từ một phiên đăng nhập dừng khi phiên đó kết thúc; việc không mang phiên (key, job hệ thống) không bị
    // ảnh hưởng; bản chụp lưu qua JSON vẫn giữ phiên.
    #[tokio::test]
    async fn dang_xuat_dung_viec_bat_dau_tu_phien_do() {
        use crate::database::Database;
        use crate::tenancy::{DEFAULT_TENANT, TenantStatus};
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "acme",
            "Acme",
            TenantStatus::Active,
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
        stored
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap();

        fake.ended.lock().unwrap().insert(session);
        let error = stored
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);
        // `Standing` (webhook của một nhánh): người cấu hình đăng xuất không tắt nó.
        stored
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Standing, &[&WRITE])
            .await
            .unwrap();
        // Không mang phiên: không hỏi phiên nào.
        let without = Principal::new(user, ["lab.write".to_owned()]).snapshot();
        assert_eq!(without.session_id(), None);
        without
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap();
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
        use crate::tenancy::{DEFAULT_TENANT, TenantStatus};
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "acme",
            "Acme",
            TenantStatus::Active,
            Database::detached(),
        );
        let user = Uuid::from_u128(7);
        let person = Principal::new(user, ["lab.write".to_owned()]);
        let minimal = Minimal(person.clone());
        let catalog = catalog();
        let run = async |snapshot: PrincipalSnapshot| {
            snapshot
                .recheck_with(&tenant, Some(&minimal), &catalog, Rights::Acting, &[&WRITE])
                .await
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
        use crate::tenancy::{DEFAULT_TENANT, TenantStatus};
        let tenant = TenantContext::new(
            DEFAULT_TENANT,
            "acme",
            "Acme",
            TenantStatus::Active,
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
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap();
        assert_eq!(ok.credential_id(), Some(key), "vẫn là key, không thành phiên của người");
        assert!(!ok.has(&READ));

        // Bản chụp ở khách khác (cùng người): không kiểm lại được lối vào, đóng.
        let other = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xbeef));
        let foreign = Principal::new(user, ["lab.write".to_owned()]).in_tenant(other).snapshot();
        let error = foreign
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);

        // Người vào từ khách khác (nhân viên nền tảng, hỗ trợ): job không kiểm lại được lối vào, đóng.
        let home = crate::tenancy::TenantId::from_uuid(Uuid::from_u128(0xcafe));
        let entered = [
            Principal::new(user, ["lab.write".to_owned()]).in_tenant(home).operating(tenant.id()),
            Principal::new(user, ["lab.write".to_owned()])
                .with_access(crate::access::AccessPath::Support(Uuid::from_u128(2))),
            // "Xem như": người xem không ghi thay người bị xem, kể cả qua job.
            Principal::new(user, ["lab.write".to_owned()]).viewed_by(Uuid::from_u128(3)),
        ];
        for principal in entered {
            let error = principal
                .snapshot()
                .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
                .await
                .unwrap_err();
            assert_eq!(error.code(), ACTOR_REVOKED, "{principal:?}");
        }
        // Bản chụp bản 0.9 lưu của người khách khác vào bằng uỷ quyền (bản này không còn): đọc được, và đóng.
        let mut old =
            serde_json::to_value(Principal::new(user, ["lab.write".to_owned()]).snapshot())
                .unwrap();
        old["access"] = serde_json::json!({"kind": "delegation", "id": Uuid::from_u128(1)});
        let old: PrincipalSnapshot = serde_json::from_value(old).unwrap();
        let error = old
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);

        // Role bị gỡ khỏi người đó: chia sẻ cho role đó không còn tới job.
        let (sales, ops) = (Uuid::from_u128(0x5a), Uuid::from_u128(0x0b));
        *fake.people.lock().unwrap() = vec![
            Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()]).with_roles([ops]),
        ];
        let with_roles =
            Principal::new(user, ["lab.write".to_owned()]).with_roles([sales, ops]).snapshot();
        let ok = with_roles
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap();
        assert_eq!(ok.roles(), [ops]);
        *fake.people.lock().unwrap() =
            vec![Principal::new(user, ["lab.write".to_owned(), "lab.read".to_owned()])];

        // Key gắn nhánh (rào nút): quyền hiện tại của người đó rộng cả khách vẫn không đưa job ra khỏi rào.
        let branch = crate::tenancy::OrgId::from_uuid(Uuid::from_u128(0xa));
        let fenced = Principal::new(user, ["lab.write".to_owned()])
            .via_api_key(key)
            .with_fence(branch)
            .snapshot();
        let ok =
            fenced.recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[]).await.unwrap();
        assert_eq!(ok.fence(), Some(branch));
        // Key "chỉ bản ghi đã chọn" (rào bản ghi): giữ nguyên.
        let selected = Principal::new(user, ["lab.write".to_owned()])
            .via_api_key(key)
            .with_record_fence(["lab.write".to_owned()])
            .snapshot();
        let ok = selected
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap();
        assert!(ok.has_record_fence());

        // Ngoài khung giờ: việc ghi lúc này (`Acting`) bị từ chối, việc giữ quyền thường trực (`Standing`) thì không.
        *fake.off_hours.lock().unwrap() = true;
        let error = snapshot
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), PERMISSION_REVOKED);
        let standing = snapshot
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Standing, &[&WRITE])
            .await
            .unwrap();
        assert!(standing.has(&WRITE));
        *fake.off_hours.lock().unwrap() = false;

        // Không có bộ xác thực: đóng.
        let error =
            snapshot.recheck_with(&tenant, None, &catalog, Rights::Acting, &[]).await.unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);

        // Gỡ permission: lỗi nêu permission thiếu.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.read".to_owned()])];
        let error = snapshot
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), PERMISSION_REVOKED);
        assert_eq!(error.kind(), crate::error::ErrorKind::Forbidden);

        // Thu hồi key.
        *fake.people.lock().unwrap() = vec![Principal::new(user, ["lab.write".to_owned()])];
        fake.revoked.lock().unwrap().insert(key);
        let error = snapshot
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[&WRITE])
            .await
            .unwrap_err();
        assert_eq!(error.code(), CREDENTIAL_REVOKED);

        // Xoá tài khoản.
        fake.revoked.lock().unwrap().clear();
        fake.people.lock().unwrap().clear();
        let error = snapshot
            .recheck_with(&tenant, Some(&fake), &catalog, Rights::Acting, &[])
            .await
            .unwrap_err();
        assert_eq!(error.code(), ACTOR_REVOKED);
    }
}
