//! Chia sẻ lúc đang dùng quyền tạm (role kích hoạt có hạn): hạn chia sẻ — cho chính mình hay cho NGƯỜI KHÁC — không vượt
//! hạn quyền tạm, dòng mang dấu `temporary_until`, và quyền tạm kết thúc sớm thì `Shares::withdraw_temporary` rút đúng
//! các chia sẻ đó (chia bằng quyền thường trực giữ nguyên). Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex, OnceLock};

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget, Shares};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("probe.read", "Read probes.").permission();
const WRITE: Permission = ScopedPermission::new("probe.write", "Edit probes.").permission();
const ITEMS: ShareKind =
    ShareKind::new("probe.item", WRITE, &[ShareRelation::new("viewer", &[READ])]);
const ITEM: Uuid = Uuid::from_u128(0x1);
const NODE: OrgId = OrgId::from_uuid(Uuid::from_u128(0xA1));
const TEMP: u128 = 7;
const LASTING: u128 = 8;

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok((id == ITEM).then(|| OrgTarget::unowned(NODE)))
    }
}

struct Probe(Arc<OnceLock<Arc<Shares>>>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let _ = self.0.set(context.require::<Shares>()?);
        context.shareable(ITEMS, Arc::new(Items))
    }
}

fn manager(id: u128) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(id),
        [
            ("probe.read".to_owned(), Grant::new(NODE, Scope::Subtree)),
            ("probe.write".to_owned(), Grant::new(NODE, Scope::Subtree)),
        ],
    )
}

async fn share(app: &TestApp, who: &str, expires_at: Option<Timestamp>) -> serde_json::Value {
    let (status, data) = share_with(app, who, Uuid::now_v7(), expires_at).await;
    assert_eq!(status, StatusCode::CREATED, "{data}");
    data
}

async fn share_with(
    app: &TestApp,
    who: &str,
    subject: Uuid,
    expires_at: Option<Timestamp>,
) -> (StatusCode, serde_json::Value) {
    let answer = app
        .post("/api/v1/kernel/shares")
        .token(who)
        .json(json!({
            "object_kind": "probe.item", "object_id": ITEM, "subject_kind": "user",
            "subject_id": subject, "relation": "viewer", "expires_at": expires_at,
        }))
        .send()
        .await
        .unwrap();
    let status = answer.status_code();
    let body = answer.json();
    (status, if status.is_success() { body["data"].clone() } else { body })
}

/// Số event `kernel.share_granted` đã ghi.
async fn granted(app: &TestApp) -> usize {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let sql = "SELECT id FROM kernel_events WHERE name = 'kernel.share_granted'";
    let rows: Vec<(Uuid,)> =
        all_tenants(app.database()).read_latest().sql(sql).all().await.unwrap();
    rows.len()
}

/// Đặt hạn mọi chia sẻ tới `subject` về một mốc đã qua.
async fn expire(app: &TestApp, subject: Uuid) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let write = app.default_tenant().db().begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_shares SET expires_at = :past WHERE tenant_id = :tenant AND subject_id = :subject")
        .bind("past", Timestamp::now() - Duration::from_mins(1))
        .bind("subject", subject)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

fn at(value: &serde_json::Value) -> Timestamp {
    Timestamp::parse_rfc3339(value["expires_at"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn chia_bang_quyen_tam_khong_vuot_han_va_rut_khi_ket_thuc_som() {
    TestDatabase::run(async |test| {
        // Mốc tròn giây: so được sau khi qua JSON và database.
        let until =
            Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() + 3600).unwrap();
        let temp = manager(TEMP).with_temporary_access(Some(until), false, [], []);
        let shares = Arc::new(OnceLock::new());
        let app = TestApp::builder(test)
            .principal("temp", temp)
            .principal("lasting", manager(LASTING))
            .module(Probe(shares.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();

        // Cho người khác, không hạn hay hạn xa hơn: cắt về hạn quyền tạm; hạn gần hơn: giữ.
        assert_eq!(at(&share(&app, "temp", None).await), until);
        assert_eq!(at(&share(&app, "temp", Some(until + Duration::from_hours(5))).await), until);
        let sooner = until - Duration::from_mins(30);
        assert_eq!(at(&share(&app, "temp", Some(sooner)).await), sooner);
        // Quyền thường trực: không cắt.
        let subject = Uuid::now_v7();
        let (status, lasting) = share_with(&app, "lasting", subject, None).await;
        assert_eq!(status, StatusCode::CREATED, "{lasting}");
        assert!(lasting["expires_at"].is_null());
        // Chia lại cùng người, cùng quan hệ bằng quyền tạm: không đè chia sẻ lâu dài của người khác (không thì rút quyền
        // tạm lấy mất nó).
        let granted_before = granted(&app).await;
        let (status, kept) = share_with(&app, "temp", subject, None).await;
        assert_eq!(status, StatusCode::OK, "{kept}");
        assert!(kept["expires_at"].is_null(), "{kept}");
        assert_eq!(kept["granted_by"], json!(Uuid::from_u128(LASTING)));
        // Không đổi gì: không ghi event `kernel.share_granted`.
        assert_eq!(granted(&app).await, granted_before);
        // Chia sẻ lâu dài ĐÃ HẾT HẠN không còn cho quyền gì: chia lại bằng quyền tạm là chia sẻ mới (201, hạn quyền tạm),
        // không trả lại bản ghi hết hạn.
        let lapsed = Uuid::now_v7();
        let (status, short) =
            share_with(&app, "lasting", lapsed, Some(Timestamp::now() + Duration::from_hours(1)))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{short}");
        // Cho hết hạn bằng cách ghi thẳng hạn đã qua (không đợi giờ thật).
        expire(&app, lapsed).await;
        let (status, renewed) = share_with(&app, "temp", lapsed, None).await;
        assert_eq!(status, StatusCode::CREATED, "{renewed}");
        assert_eq!(renewed["granted_by"], json!(Uuid::from_u128(TEMP)));
        assert_eq!(at(&renewed), until);

        // Quyền tạm kết thúc sớm: rút đúng bốn chia sẻ của người đó, ghi event thu hồi.
        let tenant = app.default_tenant();
        let shares = shares.get().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let actor = Actor::from(&manager(LASTING));
        let withdrawn = shares
            .withdraw_temporary(&transaction, &tenant, actor, &[Uuid::from_u128(TEMP)])
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(withdrawn, 4);
        let listed = app
            .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
            .token("lasting")
            .send()
            .await
            .unwrap();
        let data = listed.json()["data"].as_array().unwrap().clone();
        assert_eq!(data.len(), 1, "{data:?}");
        assert_eq!(data[0]["granted_by"], json!(Uuid::from_u128(LASTING)));
        // Gọi lại: không còn gì để rút.
        let transaction = tenant.db().begin_write().await.unwrap();
        let again = shares
            .withdraw_temporary(&transaction, &tenant, actor, &[Uuid::from_u128(TEMP)])
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(again, 0);
        // Tài khoản người chia bị xoá: chia sẻ ở lại (của bản ghi) nhưng không còn id người đó.
        let transaction = tenant.db().begin_write().await.unwrap();
        Shares::forget_granter(&transaction, &tenant, Uuid::from_u128(LASTING)).await.unwrap();
        transaction.commit().await.unwrap();
        let listed = app
            .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
            .token("lasting")
            .send()
            .await
            .unwrap();
        let data = listed.json()["data"].as_array().unwrap().clone();
        assert_eq!(data.len(), 1, "{data:?}");
        assert_eq!(data[0]["granted_by"], json!(Uuid::nil()), "{data:?}");
    })
    .await
    .unwrap();
}

// Việc chạy đúng một lần, ở lần tra bản ghi kế tiếp: đứng giữa lúc request được xác thực và lúc chia sẻ được ghi.
type Between = Arc<Mutex<Option<futures_util::future::BoxFuture<'static, ()>>>>;

struct Interrupted(Between);

#[async_trait::async_trait]
impl ShareTarget for Interrupted {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        let between = self.0.lock().unwrap().take();
        if let Some(between) = between {
            between.await;
        }
        Ok((id == ITEM).then(|| OrgTarget::unowned(NODE)))
    }
}

struct InterruptedProbe(Arc<OnceLock<Arc<Shares>>>, Between);

impl Module for InterruptedProbe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let _ = self.0.set(context.require::<Shares>()?);
        context.shareable(ITEMS, Arc::new(Interrupted(self.1.clone())))
    }
}

// Quyền tạm kết thúc sớm SAU khi request chia sẻ được xác thực, TRƯỚC khi dòng được ghi: lượt rút chưa thấy dòng nào, nên
// lượt chia phải tự thấy quyền đã mất. Cả chia sẻ thường lẫn bản ghi của API key. Mất một phần (còn quyền tạm khác) cũng
// vậy; quyền tạm còn nguyên thì chia được.
#[tokio::test]
async fn quyen_tam_ket_thuc_dung_luc_dang_chia_thi_khong_chia() {
    TestDatabase::run(async |test| {
        let until =
            Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() + 3600).unwrap();
        let temp = || manager(TEMP).with_temporary_access(Some(until), false, [], []);
        let (shares, between) = (Arc::new(OnceLock::new()), Between::default());
        let app = TestApp::builder(test)
            .principal("temp", temp())
            .principal("lasting", manager(LASTING))
            .publish_users()
            .module(InterruptedProbe(shares.clone(), between.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let shares = shares.get().unwrap().clone();
        // Như module tài khoản: gỡ quyền và rút chia sẻ trong một transaction.
        let end_early = |left: Principal| {
            let (users, tenant, shares) =
                (app.users().clone(), app.default_tenant(), shares.clone());
            *between.lock().unwrap() = Some(Box::pin(async move {
                let write = tenant.db().begin_write().await.unwrap();
                users.set("temp", left);
                let gone = [Uuid::from_u128(TEMP)];
                shares.withdraw_temporary(&write, &tenant, Actor::system(), &gone).await.unwrap();
                write.commit().await.unwrap();
            }));
        };
        let live = async || {
            let listed = app
                .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
                .token("lasting")
                .send()
                .await
                .unwrap();
            listed.json()["data"].as_array().unwrap().len()
        };

        let later = until + Duration::from_hours(1);
        let half = Principal::with_grants(
            Uuid::from_u128(TEMP),
            [("probe.read".to_owned(), Grant::new(NODE, Scope::Subtree))],
        )
        .with_temporary_access(Some(later), false, [], []);
        for left in [Principal::new(Uuid::from_u128(TEMP), Vec::<String>::new()), half] {
            app.users().set("temp", temp());
            end_early(left);
            let (status, refused) = share_with(&app, "temp", Uuid::now_v7(), None).await;
            assert!(between.lock().unwrap().is_none(), "the early end ran");
            assert_eq!(status, StatusCode::CONFLICT, "{refused}");
            assert_eq!(refused["code"], "kernel.share_access_ended");
            assert_eq!((live().await, granted(&app).await), (0, 0));
        }

        // Bản ghi của API key: kiểm lúc còn quyền, ghi sau khi quyền đã mất.
        app.users().set("temp", temp());
        let tenant = app.default_tenant();
        let chosen = [("probe.item".to_owned(), ITEM, "viewer".to_owned())];
        let records = shares.prepare_for_key(&tenant, &temp(), &chosen).await.unwrap();
        app.users().remove("temp");
        let key = Uuid::now_v7();
        let write = tenant.db().begin_write().await.unwrap();
        let refused =
            shares.grant_to_key(&write, &tenant, key, &temp(), &records, None).await.unwrap_err();
        assert_eq!(refused.code(), "kernel.share_access_ended");
        write.rollback().await.unwrap();

        // Quyền tạm còn nguyên: cả hai đường chia được.
        app.users().set("temp", temp());
        let write = tenant.db().begin_write().await.unwrap();
        shares.grant_to_key(&write, &tenant, key, &temp(), &records, None).await.unwrap();
        write.commit().await.unwrap();
        share(&app, "temp", None).await;
        assert_eq!(live().await, 2);
    })
    .await
    .unwrap();
}

// Lúc ghi, quyền thường trực của người đang dùng quyền tạm được đọc lại và có thể mang nút khác với request: role quản trị kèm
// một quyền bị cấm chỉ còn grant ở gốc. Mọi quyền lúc vào vẫn còn nên chia được; chia bằng quyền tạm thì vẫn theo hạn của nó.
#[tokio::test]
async fn quyen_con_du_o_nut_khac_thi_van_chia_duoc() {
    TestDatabase::run(async |test| {
        let until =
            Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() + 3600).unwrap();
        let temp = || manager(TEMP).with_temporary_access(Some(until), false, [], []);
        let between = Between::default();
        let app = TestApp::builder(test)
            .principal("temp", temp())
            .publish_users()
            .module(InterruptedProbe(Arc::new(OnceLock::new()), between.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let at_root = |names: &[&str]| {
            let whole = Grant::new(root, Scope::Tenant);
            let grants = names.iter().map(|name| ((*name).to_owned(), whole));
            Principal::with_grants(Uuid::from_u128(TEMP), grants).with_temporary_access(
                Some(until),
                false,
                [],
                [],
            )
        };
        for (now, status) in [
            (at_root(&["probe.read", "probe.write"]), StatusCode::CREATED),
            (at_root(&["probe.read"]), StatusCode::CONFLICT),
        ] {
            app.users().set("temp", temp());
            let users = app.users().clone();
            *between.lock().unwrap() = Some(Box::pin(async move { users.set("temp", now) }));
            let (got, answer) = share_with(&app, "temp", Uuid::now_v7(), None).await;
            assert!(between.lock().unwrap().is_none(), "the change ran");
            assert_eq!(got, status, "{answer}");
            if got == StatusCode::CREATED {
                assert_eq!(at(&answer), until);
            }
        }
    })
    .await
    .unwrap();
}

// Lời từ chối "quyền tạm vừa kết thúc, gửi lại" không bị giữ theo `Idempotency-Key`: gửi lại cùng key thì chạy thật với
// quyền lúc đó, và chỉ chia một lần. Cả REST lẫn tool MCP.
#[tokio::test]
async fn quyen_tam_ket_thuc_thi_gui_lai_cung_key_chay_that() {
    TestDatabase::run(async |test| {
        let until = Timestamp::now() + Duration::from_hours(1);
        let temp = || manager(TEMP).with_temporary_access(Some(until), false, [], []);
        let (shares, between) = (Arc::new(OnceLock::new()), Between::default());
        let app = TestApp::builder(test)
            .principal("temp", temp())
            .principal("lasting", manager(LASTING))
            .publish_users()
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
            .module(InterruptedProbe(shares, between.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        // Lần tra bản ghi kế tiếp: người gọi mất quyền tạm.
        let end_early = || {
            let users = app.users().clone();
            *between.lock().unwrap() = Some(Box::pin(async move {
                users.set("temp", Principal::new(Uuid::from_u128(TEMP), Vec::<String>::new()));
            }));
        };
        let stored = async || {
            let listed = app
                .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
                .token("lasting")
                .send()
                .await
                .unwrap();
            (listed.json()["data"].as_array().unwrap().len(), granted(&app).await)
        };
        let input = || {
            json!({
                "object_kind": "probe.item", "object_id": ITEM, "subject_kind": "user",
                "subject_id": Uuid::now_v7(), "relation": "viewer",
            })
        };

        // REST.
        let send = async |key: &str, body: &serde_json::Value| {
            app.post("/api/v1/kernel/shares")
                .token("temp")
                .header("Idempotency-Key", key)
                .json(body.clone())
                .send()
                .await
                .unwrap()
        };
        let (key, body) = (Uuid::now_v7().to_string(), input());
        end_early();
        let refused = send(&key, &body).await;
        assert_eq!(refused.json()["code"], "kernel.share_access_ended", "{}", refused.text());
        assert_eq!(stored().await, (0, 0));
        // Có lại quyền (kích hoạt lại): cùng key chạy thật; gửi thêm lần nữa thì phát lại, không chia lần hai.
        app.users().set("temp", temp());
        let done = send(&key, &body).await;
        assert_eq!(done.status_code(), StatusCode::CREATED, "{}", done.text());
        let replayed = send(&key, &body).await;
        assert_eq!(replayed.header("idempotent-replayed"), "true");
        assert_eq!(replayed.json(), done.json());
        assert_eq!(stored().await, (1, 1));
        // Vẫn mất quyền lúc gửi lại: lời từ chối của lúc này, không phải câu 409 cũ.
        let (key, body) = (Uuid::now_v7().to_string(), input());
        end_early();
        let refused = send(&key, &body).await;
        assert_eq!(refused.json()["code"], "kernel.share_access_ended", "{}", refused.text());
        let refused = send(&key, &body).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(stored().await, (1, 1));

        // MCP.
        app.users().set("temp", temp());
        let key = Uuid::now_v7().to_string();
        let mcp = app.mcp("temp").await.unwrap().with_header("Idempotency-Key", &key);
        let call = json!({"name": "kernel.share_record", "arguments": input()});
        end_early();
        let refused = mcp.request("tools/call", call.clone()).await.unwrap();
        assert!(refused.to_string().contains("kernel.share_access_ended"), "{refused}");
        assert_eq!(stored().await, (1, 1));
        app.users().set("temp", temp());
        let done = mcp.request("tools/call", call.clone()).await.unwrap();
        assert!(done["structuredContent"]["data"]["id"].is_string(), "{done}");
        assert_eq!(mcp.request("tools/call", call).await.unwrap(), done);
        assert_eq!(stored().await, (2, 2));
    })
    .await
    .unwrap();
}

// Kết thúc sớm và chia sẻ thật sự chạy cùng lúc: dù bên nào trước, xong cả hai thì không còn chia sẻ nào sống.
#[tokio::test]
async fn ket_thuc_som_va_chia_se_cung_luc_khong_de_lai_chia_se() {
    TestDatabase::run(async |test| {
        let until = Timestamp::now() + Duration::from_hours(1);
        let temp = || manager(TEMP).with_temporary_access(Some(until), false, [], []);
        let shares = Arc::new(OnceLock::new());
        let app = TestApp::builder(test)
            .principal("temp", temp())
            .principal("lasting", manager(LASTING))
            .publish_users()
            .module(Probe(shares.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let shares = shares.get().unwrap().clone();
        let tenant = app.default_tenant();
        for _ in 0..8 {
            app.users().set("temp", temp());
            let end = async {
                let write = tenant.db().begin_write().await.unwrap();
                let gone = [Uuid::from_u128(TEMP)];
                shares.withdraw_temporary(&write, &tenant, Actor::system(), &gone).await.unwrap();
                // Người giả đổi quyền trong bộ nhớ: đổi lúc còn giữ khoá chia sẻ, như dòng kích hoạt đổi cùng commit.
                app.users().set("temp", Principal::new(gone[0], Vec::<String>::new()));
                write.commit().await.unwrap();
            };
            let subjects: Vec<Uuid> = (0..4).map(|_| Uuid::now_v7()).collect();
            let sharing = futures_util::future::join_all(
                subjects.iter().map(|subject| share_with(&app, "temp", *subject, None)),
            );
            let (answers, ()) = tokio::join!(sharing, end);
            for (status, body) in answers {
                assert!(
                    status == StatusCode::CREATED
                        || status == StatusCode::CONFLICT
                        || status == StatusCode::FORBIDDEN,
                    "{status}: {body}"
                );
            }
            let listed = app
                .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
                .token("lasting")
                .send()
                .await
                .unwrap()
                .json();
            assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        }
    })
    .await
    .unwrap();
}

// Chia lại và thu hồi cùng lúc (Postgres: hai transaction song song): không có chuyện thu hồi báo xong mà chia sẻ vẫn
// sống trong khi lượt chia báo "không mới" — lượt chia khoá dòng trước khi quyết. Lặp vài lần để hai bên chen nhau.
#[tokio::test]
async fn chia_lai_va_thu_hoi_cung_luc_khong_hoi_sinh_chia_se() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .principal("lasting", manager(LASTING))
            .module(Probe(Arc::new(OnceLock::new())))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        for _ in 0..8 {
            let subject = Uuid::now_v7();
            let (status, shared) = share_with(&app, "lasting", subject, None).await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            let id = shared["id"].as_str().unwrap().to_owned();
            let revoke = async {
                app.delete(&format!("/api/v1/kernel/shares/{id}"))
                    .token("lasting")
                    .send()
                    .await
                    .unwrap()
                    .status_code()
            };
            let ((granted, body), revoked) =
                tokio::join!(share_with(&app, "lasting", subject, None), revoke);
            // Hai lượt cùng tạo dòng gặp khoá duy nhất thì 409 — không xảy ra ở đây (dòng đã có), nhưng chấp nhận được.
            if granted == StatusCode::CONFLICT {
                continue;
            }
            assert!(granted.is_success(), "{granted}: {body}");
            let listed = app
                .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
                .token("lasting")
                .send()
                .await
                .unwrap()
                .json();
            let live = listed["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|share| share["subject_id"] == json!(subject));
            if revoked == StatusCode::NO_CONTENT && live {
                // Thu hồi trước, chia lại sau: chia sẻ mới (201), không phải dòng cũ "sống lại" (200).
                assert_eq!(granted, StatusCode::CREATED, "{body}");
            }
        }
    })
    .await
    .unwrap();
}

// Rút quyền tạm của HAI người chia (một lần gọi, như một transaction kết thúc quyền tạm của cả role) và xoá bản ghi (theo
// bản ghi) cùng lúc, trên nhiều dòng chung có id xen kẽ giữa hai người: hai bên khoá theo cùng thứ tự id nên không
// deadlock trên Postgres; mọi chia sẻ đều kết thúc.
#[tokio::test]
async fn rut_quyen_tam_va_xoa_ban_ghi_cung_luc_khong_deadlock() {
    TestDatabase::run(async |test| {
        let until = Timestamp::now() + Duration::from_hours(1);
        let temp = |id: u128| manager(id).with_temporary_access(Some(until), false, [], []);
        let shares = Arc::new(OnceLock::new());
        let app = TestApp::builder(test)
            .principal("temp", temp(TEMP))
            .principal("temp2", temp(LASTING))
            .module(Probe(shares.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let tenant = app.default_tenant();
        let shares = shares.get().unwrap().clone();
        for _ in 0..4 {
            for _ in 0..4 {
                share(&app, "temp", None).await;
                share(&app, "temp2", None).await;
            }
            let withdraw = async {
                let write = tenant.db().begin_write().await?;
                let actor = Actor::system();
                let users = [Uuid::from_u128(LASTING), Uuid::from_u128(TEMP)];
                shares.withdraw_temporary(&write, &tenant, actor, &users).await?;
                write.commit().await
            };
            let forget = async {
                let write = tenant.db().begin_write().await?;
                Shares::forget_objects(&write, &tenant, &ITEMS, &[ITEM]).await?;
                write.commit().await
            };
            let (withdrawn, forgotten) = tokio::join!(withdraw, forget);
            withdrawn.unwrap();
            forgotten.unwrap();
            let listed = app
                .get(&format!("/api/v1/kernel/shares?object_kind=probe.item&object_id={ITEM}"))
                .token("temp")
                .send()
                .await
                .unwrap()
                .json();
            assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        }
    })
    .await
    .unwrap();
}

/// Kết thúc sớm rồi kích hoạt lại cùng role với hạn gần hơn trong lúc request chia sẻ đang chạy: chia sẻ theo hạn mới.
#[tokio::test]
async fn kich_hoat_lai_han_gan_hon_thi_chia_se_khong_vuot_han_moi() {
    TestDatabase::run(async |test| {
        let now = Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds()).unwrap();
        let (long, short) = (now + Duration::from_hours(8), now + Duration::from_mins(15));
        let until = |at| manager(TEMP).with_temporary_access(Some(at), false, [], []);
        let (shares, between) = (Arc::new(OnceLock::new()), Between::default());
        let app = TestApp::builder(test)
            .principal("temp", until(long))
            .principal("lasting", manager(LASTING))
            .publish_users()
            .module(InterruptedProbe(shares.clone(), between.clone()))
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let shares = shares.get().unwrap().clone();
        let (users, tenant) = (app.users().clone(), app.default_tenant());
        let again = until(short);
        *between.lock().unwrap() = Some(Box::pin(async move {
            let write = tenant.db().begin_write().await.unwrap();
            let gone = [Uuid::from_u128(TEMP)];
            shares.withdraw_temporary(&write, &tenant, Actor::system(), &gone).await.unwrap();
            write.commit().await.unwrap();
            users.set("temp", again);
        }));
        let (status, body) = share_with(&app, "temp", Uuid::now_v7(), None).await;
        assert!(between.lock().unwrap().is_none());
        assert!(status == StatusCode::CONFLICT || at(&body) <= short, "{status}: {body}");
    })
    .await
    .unwrap();
}

/// Như trên, với bản ghi của API key lúc tạo key.
#[tokio::test]
async fn kich_hoat_lai_han_gan_hon_thi_ban_ghi_cua_key_khong_vuot_han_moi() {
    TestDatabase::run(async |test| {
        let now = Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds()).unwrap();
        let (long, short) = (now + Duration::from_hours(8), now + Duration::from_mins(15));
        let until = |at| manager(TEMP).with_temporary_access(Some(at), false, [], []);
        let (shares, between) = (Arc::new(OnceLock::new()), Between::default());
        let app = TestApp::builder(test)
            .principal("temp", until(long))
            .publish_users()
            .module(InterruptedProbe(shares.clone(), between))
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let shares = shares.get().unwrap().clone();
        let chosen = [("probe.item".to_owned(), ITEM, "viewer".to_owned())];
        let records = shares.prepare_for_key(&tenant, &until(long), &chosen).await.unwrap();
        app.users().set("temp", until(short));
        let write = tenant.db().begin_write().await.unwrap();
        let key = Uuid::now_v7();
        shares.grant_to_key(&write, &tenant, key, &until(long), &records, None).await.unwrap();
        write.commit().await.unwrap();
        use sea_orm::ConnectionTrait as _;
        let row = app
            .database()
            .read()
            .query_one_raw(sea_orm::Statement::from_string(
                app.database().read().get_database_backend(),
                "SELECT expires_at FROM kernel_shares WHERE subject_kind = 'api_key'",
            ))
            .await
            .unwrap()
            .unwrap();
        let found: Timestamp = row.try_get("", "expires_at").unwrap();
        assert!(found <= short);
    })
    .await
    .unwrap();
}
