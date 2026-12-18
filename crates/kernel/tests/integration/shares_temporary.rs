//! Chia sẻ lúc đang dùng quyền tạm (role kích hoạt có hạn): hạn chia sẻ — cho chính mình hay cho NGƯỜI KHÁC — không vượt
//! hạn quyền tạm, dòng mang dấu `temporary_until`, và quyền tạm kết thúc sớm thì `Shares::withdraw_temporary` rút đúng
//! các chia sẻ đó (chia bằng quyền thường trực giữ nguyên). Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, OnceLock};

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget, Shares};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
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
        let soon = Timestamp::now() + Duration::from_secs(1);
        let (status, short) = share_with(&app, "lasting", lapsed, Some(soon)).await;
        assert_eq!(status, StatusCode::CREATED, "{short}");
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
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
            .withdraw_temporary(&transaction, &tenant, actor, Uuid::from_u128(TEMP))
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
            .withdraw_temporary(&transaction, &tenant, actor, Uuid::from_u128(TEMP))
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(again, 0);
    })
    .await
    .unwrap();
}
