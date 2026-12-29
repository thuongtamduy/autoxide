//! Cài đặt khách `auth.require_mfa` ở các đường dựng quyền ngoài request: người giữ quyền, quyền lâu dài, vào khách
//! khác, đăng nhập chỉ có passkey. Cả hai database.

use super::*;

/// `auth.require_mfa` (`all_staff = true`): nhân sự chưa bật MFA không giữ quyền của role nào (kể cả role không đòi MFA),
/// ở mọi đường — người giữ quyền, quyền lâu dài, vào khách khác, đăng nhập chỉ có passkey. Tài khoản dịch vụ và người
/// dùng cuối không bị. Tắt (`false`): như cũ.
#[tokio::test]
async fn bat_mfa_moi_nhan_su_ap_moi_duong() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let root = tree(&services, tenant.id(), &[]).await[0];
        let reader = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let (plain, totp, passkey) =
            (person(&tenant).await, person(&tenant).await, person(&tenant).await);
        let service = make_user(&tenant, "staff", "service", false).await;
        let customer = make_user(&tenant, "end_user", "person", false).await;
        for user in [plain, totp, passkey, service, customer] {
            member(&tenant, user, reader, Some(root), false, None).await;
        }
        second_factor(&tenant, totp, "totp").await;
        second_factor(&tenant, passkey, "passkey").await;

        // Người giữ quyền.
        let catalog = services.roles.catalog();
        let query = HolderQuery::new(NOTES_READ, root).with_service_accounts();
        let page = PageRequest::first(50, Order::Asc);
        let holders = async |all_staff: bool| -> BTreeSet<Uuid> {
            let found = crate::role::holders(&tenant, catalog, &query, &page, all_staff);
            found.await.unwrap().data.iter().map(|holder| holder.user_id).collect()
        };
        assert_eq!(holders(false).await, set(&[plain, totp, passkey, service]));
        assert_eq!(holders(true).await, set(&[totp, passkey, service]));

        // Quyền (lâu dài) của từng người.
        let read = tenant.db().read_latest();
        let can_read = async |user: Uuid, all_staff: bool| {
            let principal = crate::role::service::lasting_principal_on(
                &read, &tenant, catalog, user, all_staff,
            );
            principal.await.unwrap().allows("notes.read")
        };
        assert!(can_read(plain, false).await);
        assert!(!can_read(plain, true).await, "nhân sự chưa bật MFA");
        for user in [totp, passkey, service, customer] {
            assert!(can_read(user, true).await, "{user}");
        }

        // Vào khách khác (hỗ trợ): role của khách nhà bị giữ như ở nhà.
        let blocked = async |user: Uuid, all_staff: bool| {
            crate::role::roles_blocked_by_mfa(&tenant, user, &[reader], all_staff).await.unwrap()
        };
        assert!(blocked(plain, false).await.is_empty());
        assert_eq!(blocked(plain, true).await, [reader].into_iter().collect());
        for user in [totp, service] {
            assert!(blocked(user, true).await.is_empty(), "{user}");
        }

        // Passkey là yếu tố thứ hai duy nhất: đăng nhập không qua nó bị từ chối khi khách bắt MFA.
        assert!(!crate::role::passkey_required(&tenant, passkey, false).await.unwrap());
        assert!(crate::role::passkey_required(&tenant, passkey, true).await.unwrap());
        assert!(!crate::role::passkey_required(&tenant, totp, true).await.unwrap());
    })
    .await
    .unwrap();
}
