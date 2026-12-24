//! Job báo key của tài khoản dịch vụ và token SCIM sắp hết hạn: mỗi cái một event, đúng lúc; key của người, key đã có key
//! thay và key mới tạo cho vài ngày thì không. Cả SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ExpiryNotices, KIND};
use crate::api_key::entity::KeyRow;
use crate::scim::entity::ScimTokenRow;
use crate::testing::Services;
use crate::user::NewUser;

/// Key `name` loại `kind`, tạo `age` ngày trước, còn `left` ngày.
fn key(services: &Services, owner: Uuid, name: &str, kind: &str, age: i64, left: i64) -> KeyRow {
    let (id, now) = (Uuid::now_v7(), Timestamp::now());
    KeyRow {
        id,
        tenant_id: TenantKey::new(services.tenant.id()),
        user_id: owner,
        name: name.to_owned(),
        prefix: "axk_12345678".to_owned(),
        key_hash: autoxide_kernel::secret::sha256(&id.to_string()),
        expires_at: Some(now + Duration::from_days(left)),
        allowed_ips: None,
        rotated_from: None,
        org_id: Some(services.tenant.id().as_uuid()),
        last_used_at: None,
        created_at: now - Duration::from_days(age),
        kind: kind.to_owned(),
        status: "active".to_owned(),
        approved_by: None,
        approved_at: None,
        records_only: false,
        expiry_noticed_at: None,
    }
}

fn token(services: &Services, owner: Uuid, name: &str, age: i64, left: i64) -> ScimTokenRow {
    let (id, now) = (Uuid::now_v7(), Timestamp::now());
    ScimTokenRow {
        tenant_id: TenantKey::new(services.tenant.id()),
        id,
        name: name.to_owned(),
        prefix: "axscim1_…abcd".to_owned(),
        token_hash: autoxide_kernel::secret::sha256(&id.to_string()),
        created_by: owner,
        created_at: now - Duration::from_days(age),
        last_used_at: None,
        expires_at: Some(now + Duration::from_days(left)),
        allowed_ips: None,
        expiry_noticed_at: None,
    }
}

async fn run(services: &Services) {
    let job = ExpiryNotices {
        tenants: autoxide_testkit::tenant_directory(
            &services.database,
            &crate::testing::manifest(),
        ),
        outbox: Outbox::standalone("auth", crate::events::all()),
    };
    let context = JobContext::for_database(services.database.clone(), KIND, Value::Null, 1)
        .declared_by(&crate::testing::manifest());
    job.run(&context).await.unwrap();
}

/// (tên event, `after`) của các event sắp hết hạn, cũ trước.
async fn noticed(services: &Services) -> Vec<(String, Value)> {
    let sql = "SELECT name, payload FROM auth_events WHERE tenant_id = :tenant \
               AND name IN ('auth.api_key_expiring', 'auth.scim_token_expiring') ORDER BY id";
    let read = services.tenant.db().read_latest();
    let rows: Vec<(String, String)> = read.sql(sql).all().await.unwrap();
    rows.into_iter()
        .map(|(name, payload)| {
            (name, serde_json::from_str::<Value>(&payload).unwrap()["after"].clone())
        })
        .collect()
}

#[tokio::test]
async fn bao_mot_lan_khi_sap_het_han() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let input = NewUser { email: "ann@example.com".into(), name: "Ann".into(), password: None };
        let owner = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
        let soon = key(&services, owner, "soon", "service", 300, 5);
        let weekly = key(&services, owner, "weekly", "service", 5, 2);
        let mut keys = vec![
            soon.clone(),
            weekly.clone(),
            key(&services, owner, "just made for a week", "service", 0, 7),
            key(&services, owner, "far", "service", 300, 30),
            key(&services, owner, "over", "service", 300, -1),
            key(&services, owner, "a person's", "human", 300, 5),
        ];
        keys.push(KeyRow {
            status: "pending".to_owned(),
            ..key(&services, owner, "waiting", "service", 300, 5)
        });
        let ending = token(&services, owner, "ending", 300, 5);
        let tokens = [ending.clone(), token(&services, owner, "far", 300, 60)];
        let write = tenant.db().begin_write().await.unwrap();
        write.insert_many(keys).exec().await.unwrap();
        write.insert_many(tokens).exec().await.unwrap();
        write.commit().await.unwrap();

        // Hai lượt cùng lúc rồi một lượt nữa: vẫn một event mỗi cái.
        tokio::join!(run(&services), run(&services));
        run(&services).await;
        let events = noticed(&services).await;
        let names: Vec<_> =
            events.iter().map(|(name, after)| (name.as_str(), after["name"].clone())).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        for expected in [
            ("auth.api_key_expiring", json!("soon")),
            ("auth.api_key_expiring", json!("weekly")),
            ("auth.scim_token_expiring", json!("ending")),
        ] {
            assert!(names.contains(&expected), "{names:?}");
        }
        let (_, after) = events.iter().find(|(_, after)| after["id"] == json!(soon.id)).unwrap();
        assert_eq!((&after["user_id"], &after["org_id"]), (&json!(owner), &json!(soon.org_id)));
        assert!(after["expires_at"].is_string(), "{after}");
        let (_, after) = events.iter().find(|(_, after)| after["id"] == json!(ending.id)).unwrap();
        assert_eq!(after["created_by"], json!(owner), "{after}");
    })
    .await
    .unwrap();
}
