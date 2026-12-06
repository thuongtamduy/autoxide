//! Bước dữ liệu của migration đã commit: chạy lại từ ngay trước migration trên dữ
//! liệu mẫu, so trước / sau — trên database test đang chọn (SQLite hay Postgres).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;

fn key(tenant: &TenantContext, user_id: Uuid, expires_at: Option<Timestamp>) -> KeyRow {
    KeyRow {
        records_only: false,
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        name: "old".to_owned(),
        prefix: "axk1_…".to_owned(),
        key_hash: Uuid::now_v7().to_string(),
        expires_at,
        allowed_ips: None,
        rotated_from: None,
        org_id: None,
        last_used_at: None,
        created_at: Timestamp::now(),
        kind: "human".to_owned(),
        status: "active".to_owned(),
        approved_by: None,
        approved_at: None,
    }
}

/// `m0038_api_key_networks`: key cũ chưa có hạn nhận hạn 365 ngày kể từ lúc nâng cấp; key đã có hạn giữ nguyên.
#[tokio::test]
async fn m0038_dat_han_365_ngay_cho_key_chua_co_han() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (database, tenant) = (services.database.clone(), services.tenant.clone());
        let owner = crate::user::NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: None,
        };
        let owner = services
            .users
            .create(&tenant, autoxide_kernel::event::Actor::system(), owner)
            .await
            .unwrap()
            .id;
        let fixed = Timestamp::now() + Duration::from_days(7);
        let (open, dated) = (key(&tenant, owner, None), key(&tenant, owner, Some(fixed)));
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert_many([open.clone(), dated.clone()]).exec().await.unwrap();
        transaction.commit().await.unwrap();

        // Lùi về ngay trước m0038 rồi chạy lại từ đó.
        let all = crate::migration::all();
        let from = all.iter().position(|m| m.name() == "m0038_api_key_networks").unwrap();
        let steps = u32::try_from(all.len() - from).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("auth", all)]).unwrap();
        migrator.down(&database, "auth", steps).await.unwrap();
        let before = Timestamp::now();
        migrator.up(&database).await.unwrap();
        let after = Timestamp::now();

        let read = tenant.db().read();
        let got = |id: Uuid| {
            let read = &read;
            async move {
                read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap()
            }
        };
        let open_now = got(open.id).await.expires_at.unwrap();
        assert!(open_now >= before + Duration::from_days(365), "{open_now:?}");
        assert!(open_now <= after + Duration::from_days(365), "{open_now:?}");
        assert_eq!(got(dated.id).await.expires_at, Some(fixed));
    })
    .await
    .unwrap();
}
