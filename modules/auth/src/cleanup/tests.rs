//! Test của lượt dọn dữ liệu hết hạn. Chạy trên SQLite và Postgres.

use std::sync::{Arc, Mutex};

use super::*;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;

use crate::session::LoginOutcome;
use crate::user::NewUser;

async fn count(database: &Database, table: &str) -> i64 {
    crate::testing::count_rows(database, table).await
}

/// Tài khoản tự đăng ký quá hạn, chưa xác minh, chưa từng đăng nhập: xoá (qua đường xoá chuẩn, có event). Đã đăng
/// nhập, còn mới, hay đã xác minh: giữ (dấu cũ của tài khoản đã xác minh thì bỏ).
#[tokio::test]
async fn don_dang_ky_bo_do_giu_tai_khoan_dang_dung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let database = services.database.clone();
        let register = async |email: &str| {
            let input = NewUser {
                email: email.to_owned(),
                name: "Someone".to_owned(),
                password: Some("correct horse battery staple".to_owned()),
            };
            let realm = autoxide_kernel::access::Realm::Staff;
            let prepared = services.users.prepare_new(&tenant, input, realm).await.unwrap();
            services.users.insert_registered(&tenant, prepared).await.unwrap().id
        };
        let abandoned = register("abandoned@example.com").await;
        let used = register("used@example.com").await;
        let verified = register("verified@example.com").await;
        let fresh = register("fresh@example.com").await;
        services
            .sessions
            .login(&tenant, "used@example.com", "correct horse battery staple", None)
            .await
            .unwrap();
        crate::user::entity_for_tests::verify_email(&tenant, verified).await;
        let older = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        older
            .update::<crate::pending_registration::PendingRegistrationRow>()
            .set(
                crate::pending_registration::PendingRegistrationRow::CREATED_AT,
                Timestamp::now() - Duration::from_days(8),
            )
            .filter(crate::pending_registration::PendingRegistrationRow::USER_ID.ne(fresh))
            .exec()
            .await
            .unwrap();
        older.commit().await.unwrap();

        let signups = Signups {
            users: services.users.clone(),
            tenants: autoxide_testkit::tenant_directory(&database, &crate::testing::manifest()),
            days: 7,
        };
        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: Some(signups) }.run(&context).await.unwrap();

        let left = async |id: Uuid| services.users.get(&tenant, id).await.unwrap().is_some();
        assert!(!left(abandoned).await);
        assert!(left(used).await);
        assert!(left(verified).await);
        assert!(left(fresh).await);
        // Dấu còn lại: tài khoản đã dùng mà chưa xác minh, và tài khoản mới.
        assert_eq!(count(&database, "auth_pending_registration").await, 2);
    })
    .await
    .unwrap();
}

/// Client OAuth của khách `tenant`, dùng lần cuối lúc `last_used_at`.
fn client(tenant: TenantId, id: Uuid, last_used_at: Timestamp) -> ClientRow {
    ClientRow {
        tenant_id: TenantKey::new(tenant),
        id,
        client_id: format!("client-{id}"),
        client_name: "Client".to_owned(),
        redirect_uris: "[]".to_owned(),
        created_at: last_used_at,
        last_used_at: Some(last_used_at),
    }
}

async fn insert_clients(sweep: &AllTenants<'_>, rows: Vec<ClientRow>) {
    let write = sweep.begin_write().await.unwrap();
    write.insert_many(rows).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Các dòng client còn lại (khách, id), sắp theo thứ tự.
async fn clients_left(sweep: &AllTenants<'_>) -> Vec<(TenantKey, Uuid)> {
    let columns = (ClientRow::TENANT_ID, ClientRow::ID);
    let mut left: Vec<(TenantKey, Uuid)> =
        sweep.read_latest().find::<ClientRow>().select(columns).all().await.unwrap();
    left.sort();
    left
}

fn client_key() -> Key<ClientRow> {
    Key::tenant_and_id(ClientRow::TENANT_ID, ClientRow::ID)
}

fn unused_for_90_days(now: Timestamp) -> Cond<ClientRow> {
    ClientRow::LAST_USED_AT.lt(Some(now - Duration::from_days(90)))
}

/// Khoá chính là `(tenant_id, id)`: hai khách có thể có dòng cùng `id`. Dòng hết hạn của khách này bị xoá, dòng còn
/// hạn của khách kia ở lại.
#[tokio::test]
async fn hai_khach_trung_id_chi_xoa_dong_het_han() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let old = now - Duration::from_days(91);
        let (ours, theirs) =
            (TenantId::from_uuid(Uuid::now_v7()), TenantId::from_uuid(Uuid::now_v7()));
        let id = Uuid::now_v7();
        insert_clients(&sweep, vec![client(ours, id, old), client(theirs, id, now)]).await;

        let trace = |tenant: TenantId, expires_at: Timestamp| RevokedTokenRow {
            tenant_id: TenantKey::new(tenant),
            id,
            grant_id: Uuid::now_v7(),
            token_hash: "hash".to_owned(),
            used: true,
            expires_at,
        };
        let write = sweep.begin_write().await.unwrap();
        let traces = [trace(ours, old), trace(theirs, now + Duration::from_days(1))];
        write.insert_many(traces).exec().await.unwrap();
        write.commit().await.unwrap();

        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: None }.run(&context).await.unwrap();

        assert_eq!(clients_left(&sweep).await, [(TenantKey::new(theirs), id)]);
        let columns = (RevokedTokenRow::TENANT_ID, RevokedTokenRow::ID);
        let traces: Vec<(TenantKey, Uuid)> =
            sweep.read_latest().find::<RevokedTokenRow>().select(columns).all().await.unwrap();
        assert_eq!(traces, [(TenantKey::new(theirs), id)]);
    })
    .await
    .unwrap();
}

/// Dòng được dùng lại sau lúc chọn và trước lúc xoá thì ở lại; các dòng khác của lô vẫn bị xoá.
#[tokio::test]
async fn dong_dung_lai_giua_chon_va_xoa_thi_con() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let old = now - Duration::from_days(91);
        let tenant = TenantId::from_uuid(Uuid::now_v7());
        let (reused, abandoned) = (Uuid::now_v7(), Uuid::now_v7());
        let rows = vec![client(tenant, reused, old), client(tenant, abandoned, old)];
        insert_clients(&sweep, rows).await;

        let condition = unused_for_90_days(now);
        let picked = pick(&sweep, client_key(), &condition).await.unwrap();
        assert_eq!(picked.len(), 2);
        use_again(&sweep, reused, now).await;
        let removed = delete_picked(&sweep, client_key(), &condition, picked).await.unwrap();

        assert_eq!(removed, 1);
        assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenant), reused)]);
    })
    .await
    .unwrap();
}

async fn use_again(sweep: &AllTenants<'_>, id: Uuid, now: Timestamp) {
    let write = sweep.begin_write().await.unwrap();
    write
        .update::<ClientRow>()
        .set(ClientRow::LAST_USED_AT, Some(now))
        .filter(ClientRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Nhiều hơn hai lô, của nhiều khách: dọn hết trong một lượt, dòng còn hạn ở lại.
#[tokio::test]
async fn nhieu_hon_mot_lo_van_don_het() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let old = now - Duration::from_days(91);
        let tenants: Vec<TenantId> = (0..3).map(|_| TenantId::from_uuid(Uuid::now_v7())).collect();
        let expired = 2 * BATCH + 1;
        let mut rows: Vec<ClientRow> = tenants
            .iter()
            .cycle()
            .take(usize::try_from(expired).unwrap())
            .map(|tenant| client(*tenant, Uuid::now_v7(), old))
            .collect();
        let fresh = Uuid::now_v7();
        rows.push(client(tenants[0], fresh, now));
        insert_clients(&sweep, rows).await;

        let removed = delete(&sweep, client_key(), unused_for_90_days(now)).await.unwrap();

        assert_eq!(removed, expired);
        assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenants[0]), fresh)]);
    })
    .await
    .unwrap();
}

/// Lượt dọn chạy trong lúc một transaction khác đang ghi "vừa dùng" cho một dòng của lô đầu: dòng đó ở lại, và lô đầu xoá
/// thiếu một dòng không làm lượt dọn dừng trước lô sau. Transaction kia commit khi lượt dọn đã chọn xong lô đầu và đang chờ nó.
#[tokio::test]
async fn dong_dang_duoc_dung_lai_khong_bi_xoa_va_khong_dung_luot_don() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let old = now - Duration::from_days(91);
        let tenant = TenantId::from_uuid(Uuid::now_v7());
        // Cũ nhất và chèn đầu tiên: nằm trong lô đầu dù database đi theo index hay theo thứ tự bảng.
        let reused = Uuid::now_v7();
        let mut rows = vec![client(tenant, reused, old - Duration::from_days(1))];
        rows.extend((0..BATCH + 5).map(|_| client(tenant, Uuid::now_v7(), old)));
        insert_clients(&sweep, rows).await;

        let using = sweep.begin_write().await.unwrap();
        using
            .update::<ClientRow>()
            .set(ClientRow::LAST_USED_AT, Some(now))
            .filter(ClientRow::ID.eq(reused))
            .exec()
            .await
            .unwrap();
        let commit = async { using.commit().await.unwrap() };
        let cleaning = delete(&sweep, client_key(), unused_for_90_days(now));
        let removed = test.while_held(&database, cleaning, commit).await.unwrap();

        assert_eq!(removed.unwrap(), BATCH + 5);
        assert_eq!(clients_left(&sweep).await, [(TenantKey::new(tenant), reused)]);
    })
    .await
    .unwrap();
}

/// Bản sao đọc đứng yên: lượt dọn vẫn dừng và dọn hết, vì lô kế tiếp đọc bản mới nhất chứ không đọc lại các dòng vừa xoá.
#[tokio::test]
async fn ban_sao_doc_tre_van_dung_va_don_het() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let tenant = TenantId::from_uuid(Uuid::now_v7());
        let old = now - Duration::from_days(91);
        let rows = (0..BATCH + 1).map(|_| client(tenant, Uuid::now_v7(), old)).collect();
        insert_clients(&sweep, rows).await;
        test.freeze_reads(&database).await.unwrap();

        // Đọc bản trễ thì vòng lặp không bao giờ dừng: hạn chờ chỉ để bài đỏ thay vì treo.
        let work = delete(&sweep, client_key(), unused_for_90_days(now));
        let removed = tokio::time::timeout(std::time::Duration::from_secs(60), work).await;

        assert_eq!(removed.expect("the clean-up never ends").unwrap(), BATCH + 1);
        assert_eq!(clients_left(&sweep).await, []);
    })
    .await
    .unwrap();
}

/// Lệnh xoá một lô đầy đi theo khoá chính trên SQLite, không đọc mọi dòng của khách: cho cả bảng khoá chính `id` và bảng
/// khoá chính `(tenant_id, id)`. Postgres chọn kế hoạch theo thống kê nên ở đó chỉ kiểm lệnh chạy đúng.
#[tokio::test]
async fn lenh_xoa_di_theo_khoa_chinh() {
    TestDatabase::run(async |test| {
        let mut database = crate::testing::database(test).await;
        let deletes: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = Arc::clone(&deletes);
        database.observe_statements(Arc::new(move |sql: &str| {
            if sql.starts_with("DELETE FROM") {
                seen.lock().unwrap().push(sql.to_owned());
            }
        }));
        let sweep = autoxide_testkit::all_tenants(&database);
        let now = Timestamp::now();
        let old = now - Duration::from_days(91);
        let tenant = TenantId::from_uuid(Uuid::now_v7());
        // Client bỏ rơi (dùng lần cuối đã lâu) và client chưa từng dùng: hai điều kiện, hai lệnh.
        let rows = (0..2 * BATCH).map(|index| {
            let row = client(tenant, Uuid::now_v7(), old);
            ClientRow { last_used_at: row.last_used_at.filter(|_| index < BATCH), ..row }
        });
        insert_clients(&sweep, rows.collect()).await;
        let grants = (0..BATCH).map(|_| GrantRow {
            tenant_id: TenantKey::new(tenant),
            id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
            client_id: "client".to_owned(),
            client_name: "Client".to_owned(),
            registration: "dynamic".to_owned(),
            redirect_uri: "https://example.com/callback".to_owned(),
            resource: "https://example.com".to_owned(),
            code_challenge: String::new(),
            scope: String::new(),
            created_at: old,
            expires_at: old,
            last_used_at: None,
            revoked_at: None,
            parent_grant_id: Some(Uuid::now_v7()),
            actor_name: None,
        });
        let write = sweep.begin_write().await.unwrap();
        let views = (0..BATCH).map(|_| ViewAsSessionRow {
            tenant_id: TenantKey::new(tenant),
            id: Uuid::now_v7(),
            actor_id: Uuid::now_v7(),
            actor_tenant_id: tenant.as_uuid(),
            actor_session_id: Uuid::now_v7(),
            target_id: Uuid::now_v7(),
            target_realm: "staff".to_owned(),
            support_grant_id: None,
            expires_at: old,
            ended_at: None,
            ended_by: None,
            created_at: old,
        });
        write.insert_many(views).exec().await.unwrap();
        write.insert_many(grants).exec().await.unwrap();
        write.commit().await.unwrap();

        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: None }.run(&context).await.unwrap();

        // (bảng, khoá chính, số lệnh xoá)
        let cases = [
            ("auth_oauth_clients", "(tenant_id=? AND id=?)", 2),
            ("auth_oauth_grants", "(tenant_id=? AND id=?)", 1),
            ("auth_view_as_sessions", "(id=?)", 1),
        ];
        let sent = deletes.lock().unwrap().clone();
        for (table, key, expected) in cases {
            assert_eq!(count(&database, table).await, 0, "{table}");
            let of_table: Vec<&String> = sent.iter().filter(|sql| sql.contains(table)).collect();
            assert_eq!(of_table.len(), expected, "{table}: {of_table:?}");
            if test.backend() != autoxide_kernel::config::DatabaseBackend::Sqlite {
                continue;
            }
            for sql in of_table {
                // Cùng điều kiện nên cùng cách tìm dòng; handle đọc không nhận câu có `DELETE`.
                let query = sql.replacen("DELETE FROM", "EXPLAIN QUERY PLAN SELECT * FROM", 1);
                let plan: Vec<(i64, i64, i64, String)> =
                    sweep.read().sql(&query).all().await.unwrap();
                let steps: Vec<String> = plan.into_iter().map(|step| step.3).collect();
                assert_eq!(steps.len(), 1, "{table}: {steps:?}");
                assert!(steps[0].contains("sqlite_autoindex_"), "{table}: {steps:?}");
                assert!(steps[0].ends_with(key), "{table}: {steps:?}");
            }
        }
    })
    .await
    .unwrap();
}

/// Mọi câu chọn dòng của lượt dọn tìm theo index, không đọc cả bảng: job chạy mỗi giờ trên bảng chung của mọi khách. Lấy đúng các
/// câu job gửi. Postgres: tắt quét tuần tự (bảng trống thì quét luôn rẻ nhất) để thấy có index nào dùng được không.
#[tokio::test]
async fn cau_chon_dong_de_don_di_theo_index() {
    TestDatabase::run(async |test| {
        let mut database = crate::testing::database(test).await;
        let selects: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = Arc::clone(&selects);
        database.observe_statements(Arc::new(move |sql: &str| {
            if sql.starts_with("SELECT") && sql.contains("LIMIT") {
                seen.lock().unwrap().push(sql.to_owned());
            }
        }));
        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: None }.run(&context).await.unwrap();

        let planning = match test.backend() {
            DatabaseBackend::Sqlite => database.clone(),
            DatabaseBackend::Postgres => {
                let joined = if test.url().contains('?') { '&' } else { '?' };
                let url = format!("{}{joined}options[enable_seqscan]=off", test.url());
                crate::testing::connect_to(&url).await
            }
        };
        let sweep = autoxide_testkit::all_tenants(&planning);
        let sent = selects.lock().unwrap().clone();
        for table in ["auth_invitation", "auth_oauth_grants", "auth_refresh_token"] {
            assert!(sent.iter().any(|sql| sql.contains(table)), "{table}: {sent:#?}");
        }
        for sql in &sent {
            let steps: Vec<String> = match test.backend() {
                DatabaseBackend::Sqlite => {
                    let query = format!("EXPLAIN QUERY PLAN {sql}");
                    let plan: Vec<(i64, i64, i64, String)> =
                        sweep.read().sql(&query).all().await.unwrap();
                    plan.into_iter().map(|step| step.3).collect()
                }
                DatabaseBackend::Postgres => {
                    // Điền tham số: mốc thời gian, rồi số dòng mỗi lô.
                    let filled = sql.replace("$1", "now()").replace("$2", "1000");
                    let query = format!("EXPLAIN {filled}");
                    let plan: Vec<(String,)> = sweep.read().sql(&query).all().await.unwrap();
                    plan.into_iter().map(|(line,)| line).collect()
                }
            };
            assert!(
                !steps.iter().any(|step| step.starts_with("SCAN") || step.contains("Seq Scan")),
                "{sql}: {steps:#?}"
            );
            // Đi theo khoá chính từ đầu tới cuối cũng là đọc cả bảng: phải có điều kiện tìm trên index.
            let searches = |step: &String| step.contains("SEARCH") || step.contains("Index Cond");
            assert!(steps.iter().any(searches), "{sql}: {steps:#?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_client_oauth_dang_ky_dong_khong_dung_giu_client_con_dung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let database = services.database.clone();
        let now = Timestamp::now();
        let days = |count: i64| now - Duration::from_days(count);
        // (tên, tạo lúc, dùng lần cuối, còn sau khi dọn)
        let cases = [
            ("fresh", now, None, true),
            ("never-used", days(31), None, false),
            ("in-use", days(100), Some(days(10)), true),
            ("abandoned", days(100), Some(days(91)), false),
        ];
        let transaction = tenant.db().begin_write().await.unwrap();
        for (name, created_at, last_used_at, _) in cases {
            transaction
                .insert(ClientRow {
                    tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                    id: Uuid::now_v7(),
                    client_id: format!("client-{name}"),
                    client_name: name.to_owned(),
                    redirect_uris: "[]".to_owned(),
                    created_at,
                    last_used_at,
                })
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();

        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: None }.run(&context).await.unwrap();

        let mut left: Vec<String> = tenant
            .db()
            .read()
            .find::<ClientRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.client_name)
            .collect();
        left.sort();
        let mut kept: Vec<String> =
            cases.iter().filter(|case| case.3).map(|case| case.0.to_owned()).collect();
        kept.sort();
        assert_eq!(left, kept);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_du_lieu_het_han_giu_du_lieu_con_dung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let database = services.database.clone();
        let input = NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        services.users.create(&tenant, Actor::system(), input).await.unwrap();
        let old = match services
            .sessions
            .login(&tenant, "ada@example.com", "correct horse battery staple", None)
            .await
            .unwrap()
        {
            LoginOutcome::Tokens(tokens) => tokens,
            LoginOutcome::MfaRequired { .. } => panic!("no MFA here"),
        };
        services
            .sessions
            .login(&tenant, "ada@example.com", "correct horse battery staple", None)
            .await
            .unwrap();
        // Một token đã hết hạn quá thời gian giữ (`KEEP_EXPIRED_SESSION_DAYS`).
        let long_ago = Timestamp::now() - Duration::from_days(KEEP_EXPIRED_SESSION_DAYS + 1);
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::EXPIRES_AT, long_ago)
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        services
            .sessions
            .login(&tenant, "ada@example.com", "correct horse battery staple", None)
            .await
            .unwrap();
        assert_eq!(count(&database, "auth_refresh_token").await, 3);

        let context = JobContext::for_database(database.clone(), KIND, serde_json::Value::Null, 1)
            .declared_by(&crate::testing::manifest());
        Cleanup { signups: None }.run(&context).await.unwrap();

        // Còn token mới nhất (chưa hết hạn).
        assert_eq!(count(&database, "auth_refresh_token").await, 1);
        assert!(services.sessions.refresh(Some(&tenant), &old.refresh_token).await.is_err());
    })
    .await
    .unwrap();
}
