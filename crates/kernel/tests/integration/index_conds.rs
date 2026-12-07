//! Bộ lọc chỉ mục dùng chung cho lớp `db`: `TagIndex::cond` (nhãn) và `CustomFields::cond` (trường tự định nghĩa)
//! cho cùng kết quả với bản SeaORM (`condition`), trên SQLite và Postgres; câu con chỉ đọc chỉ mục của đúng khách
//! (khách B có nhãn / giá trị giống hệt, kể cả gắn vào ID bản ghi của khách A), và điều kiện dựng cho khách A bị
//! query của handle khách B từ chối.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::custom_fields::{CustomFieldTarget, CustomFields};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tags::TagIndex;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use autoxide_testkit::{all_tenants, register_tenant_tables};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Map, Value, json};
use uuid::Uuid;

const BOX_READ: Permission = Permission::new("vault.read", "See boxes.");
const BOX_WRITE: Permission = Permission::new("vault.write", "Change boxes.");
const KIND: &str = "vault.box";
// Bảng chỉ mục là `<module>_custom_index`; trong test của kernel, tiền tố bảng phải là `kernel_`.
const INDEX_MODULE: &str = "kernel_t";

struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").permissions([BOX_READ, BOX_WRITE]).unstable(|unstable| {
            unstable.custom_field_targets([CustomFieldTarget::new(KIND, BOX_READ, BOX_WRITE)])
        })
    }
}

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_box", scope = tenant)]
struct Box_ {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
}

/// Cùng bảng, qua SeaORM: để so với bản `condition` cũ.
mod sea_box {
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_t_box")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        pub tenant_id: Uuid,
        pub name: String,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

const DDL: &[&str] = &[
    "CREATE TABLE kernel_t_box (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name varchar(40) NOT NULL)",
    "CREATE TABLE kernel_t_custom_index (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, record_id uuid NOT NULL, field_id uuid NOT NULL, value_text varchar(400) NULL, value_int bigint NULL)",
];

fn record(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// Ba hộp của một khách: `base + 1..=3`.
async fn seed_boxes(tenant: &TenantContext, base: u128) {
    let tx = tenant.db().begin_write().await.unwrap();
    tx.insert_many((1..=3).map(|n| Box_ {
        id: record(base + n),
        tenant_id: TenantKey::new(tenant.id()),
        name: format!("box {n}"),
    }))
    .exec()
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Gắn nhãn `tag` cho bản ghi `record_id` (ghi thẳng vào bảng của kernel, như `PUT …/tags` để lại).
async fn tag(app: &TestApp, tenant: &TenantContext, record_id: Uuid, tag: Uuid) {
    let tx = all_tenants(app.database()).begin_write().await.unwrap();
    tx.sql(
        "INSERT INTO kernel_record_tags (id, tenant_id, kind, record_id, record_uuid, tag_id, created_by, created_at) \
         VALUES (:id, :owner, :kind, :record, :uuid, :tag, :by, :at)",
    )
    .bind("id", Uuid::now_v7())
    .bind("owner", tenant.id().as_uuid())
    .bind("kind", KIND.to_owned())
    .bind("record", record_id.to_string())
    .bind("uuid", record_id)
    .bind("tag", tag)
    .bind("by", Uuid::from_u128(1))
    .bind("at", autoxide_kernel::time::Timestamp::now())
    .execute()
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn ids(tenant: &TenantContext, condition: Cond<Box_>) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = tenant
        .db()
        .read()
        .find::<Box_>()
        .filter(condition)
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    ids.sort();
    ids
}

async fn sea_ids(tenant: &TenantContext, condition: sea_orm::Condition) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = sea_box::Entity::find()
        .filter(sea_box::Column::TenantId.eq(tenant.id().as_uuid()))
        .filter(condition)
        .all(tenant.database().read())
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    ids.sort();
    ids
}

async fn app(test: &TestDatabase) -> TestApp {
    let app = TestApp::builder(test)
        .tenant("acme")
        .tenant("beta")
        .user_in("acme", "admin-a", 1, &["vault.read", "kernel.custom_fields.manage"])
        .user_in("beta", "admin-b", 2, &["vault.read", "kernel.custom_fields.manage"])
        .module(Vault)
        .build()
        .await
        .unwrap();
    register_tenant_tables(&["kernel_t_box", "kernel_t_custom_index"]);
    let tx = all_tenants(app.database()).begin_write().await.unwrap();
    for ddl in DDL {
        tx.sql(ddl).execute().await.unwrap();
    }
    tx.commit().await.unwrap();
    app
}

#[tokio::test]
async fn loc_theo_nhan_bang_ban_seaorm_va_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, b) = (app.tenant("acme").await.unwrap(), app.tenant("beta").await.unwrap());
        seed_boxes(&a, 0xA00).await;
        seed_boxes(&b, 0xB00).await;
        let (red, blue) = (Uuid::from_u128(0x7ED), Uuid::from_u128(0xB1E));
        // Khách A: hộp 1 đỏ + xanh, hộp 2 đỏ, hộp 3 không nhãn.
        tag(&app, &a, record(0xA01), red).await;
        tag(&app, &a, record(0xA01), blue).await;
        tag(&app, &a, record(0xA02), red).await;
        // Khách B: cùng nhãn, gắn cả vào ID hộp 3 của khách A — không được lọt sang A.
        tag(&app, &b, record(0xB01), red).await;
        tag(&app, &b, record(0xA03), red).await;
        tag(&app, &b, record(0xA03), blue).await;

        let index = TagIndex;
        let cases: [(&[Uuid], &[Uuid], Vec<u128>); 5] = [
            (&[red], &[], vec![0xA01, 0xA02]),
            (&[blue], &[], vec![0xA01]),
            (&[], &[red, blue], vec![0xA01]),
            (&[red, blue], &[blue], vec![0xA01]),
            (&[], &[], vec![0xA01, 0xA02, 0xA03]),
        ];
        for (any, all, expected) in cases {
            let expected: Vec<Uuid> = expected.into_iter().map(record).collect();
            let new = ids(&a, index.cond(&a, KIND, Box_::ID, any, all)).await;
            let old = sea_ids(&a, index.condition(&a, KIND, sea_box::Column::Id, any, all)).await;
            assert_eq!(new, expected, "any={any:?} all={all:?}");
            assert_eq!(new, old, "any={any:?} all={all:?}");
        }
        // Loại bản ghi khác: không khớp.
        assert!(ids(&a, index.cond(&a, "vault.other", Box_::ID, &[red], &[])).await.is_empty());
        // Khách B thấy đúng hộp của mình.
        assert_eq!(ids(&b, index.cond(&b, KIND, Box_::ID, &[red], &[])).await, vec![record(0xB01)]);

        // Điều kiện dựng cho khách A dùng trong query của handle khách B: bị từ chối, không chạy.
        let foreign = index.cond(&a, KIND, Box_::ID, &[red], &[]);
        let error = b.db().read().find::<Box_>().filter(foreign).all().await.unwrap_err();
        assert!(error.to_string().contains("another handle"), "{error:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loc_theo_truong_tu_dinh_nghia_bang_ban_seaorm_va_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, b) = (app.tenant("acme").await.unwrap(), app.tenant("beta").await.unwrap());
        seed_boxes(&a, 0xA00).await;
        seed_boxes(&b, 0xB00).await;
        for (slug, token) in [("acme", "admin-a"), ("beta", "admin-b")] {
            for (key, data_type) in [("size", "integer"), ("code", "text")] {
                let made = app
                    .post("/api/v1/kernel/custom-fields")
                    .token(token)
                    .header("autoxide-tenant", slug)
                    .json(json!({
                        "target": KIND, "key": key, "data_type": data_type,
                        "labels": {"en": key}, "filterable": true
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
            }
        }
        let fields = CustomFields::default();
        let write = async |tenant: &TenantContext, id: Uuid, size: i64, code: &str| {
            let mut values = Map::new();
            values.insert("size".into(), Value::from(size));
            values.insert("code".into(), Value::from(code));
            let tx = tenant.db().begin_write().await.unwrap();
            fields.write_index(&tx, tenant, INDEX_MODULE, KIND, id, &values).await.unwrap();
            tx.commit().await.unwrap();
        };
        write(&a, record(0xA01), 5, "AB-1").await;
        write(&a, record(0xA02), 10, "AB-2").await;
        write(&a, record(0xA03), 20, "XY-1").await;
        // Khách B: giá trị giống hệt, cả trên ID hộp của khách A.
        write(&b, record(0xB01), 5, "AB-1").await;
        write(&b, record(0xA03), 5, "AB-1").await;

        let cases = [
            ("size", "eq:5", vec![0xA01]),
            ("size", "5", vec![0xA01]),
            ("size", "in:5,20", vec![0xA01, 0xA03]),
            ("size", "gte:10", vec![0xA02, 0xA03]),
            ("size", "lte:10", vec![0xA01, 0xA02]),
            ("code", "prefix:AB", vec![0xA01, 0xA02]),
            ("code", "eq:XY-1", vec![0xA03]),
        ];
        for (key, filter, expected) in cases {
            let expected: Vec<Uuid> = expected.into_iter().map(record).collect();
            let new = fields.cond(&a, INDEX_MODULE, KIND, Box_::ID, key, filter).await.unwrap();
            let old = fields
                .condition(&a, INDEX_MODULE, KIND, sea_box::Column::Id, key, filter)
                .await
                .unwrap();
            let new = ids(&a, new).await;
            assert_eq!(new, expected, "{key}={filter}");
            assert_eq!(new, sea_ids(&a, old).await, "{key}={filter}");
        }
        let of_b = fields.cond(&b, INDEX_MODULE, KIND, Box_::ID, "size", "eq:5").await.unwrap();
        assert_eq!(ids(&b, of_b).await, vec![record(0xB01)]);

        // Lỗi giống bản cũ: trường không có, toán tử sai.
        let unknown =
            fields.cond(&a, INDEX_MODULE, KIND, Box_::ID, "nope", "eq:1").await.unwrap_err();
        assert_eq!(unknown.code(), "validation_failed", "{unknown:?}");
        let bad =
            fields.cond(&a, INDEX_MODULE, KIND, Box_::ID, "size", "prefix:1").await.unwrap_err();
        assert_eq!(bad.code(), "validation_failed", "{bad:?}");

        // Điều kiện của khách A trong query của handle khách B: bị từ chối.
        let foreign = fields.cond(&a, INDEX_MODULE, KIND, Box_::ID, "size", "eq:5").await.unwrap();
        let error = b.db().read().find::<Box_>().filter(foreign).count().await.unwrap_err();
        assert!(error.to_string().contains("another handle"), "{error:?}");
    })
    .await
    .unwrap();
}

/// Giá trị chữ dài hơn cột chỉ mục (400 ký tự) của trường lọc được: ghi được trên cả hai database (Postgres từng báo lỗi
/// độ dài, SQLite thì không) và vẫn lọc `eq` ra đúng bản ghi; `min` / `max` / `reference_kind` dài hơn cột là lỗi kiểm
/// dữ liệu, không phải lỗi 500 (rà core K4 vòng 2).
#[tokio::test]
async fn gia_tri_dai_hon_cot_chi_muc_ghi_va_loc_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("acme").await.unwrap();
        seed_boxes(&a, 0xA00).await;
        let made = app
            .post("/api/v1/kernel/custom-fields")
            .token("admin-a")
            .header("autoxide-tenant", "acme")
            .json(json!({
                "target": KIND, "key": "note", "data_type": "text",
                "labels": {"en": "note"}, "filterable": true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
        let fields = CustomFields::default();
        let long = "ồ".repeat(900);
        let mut values = Map::new();
        values.insert("note".into(), Value::from(long.clone()));
        let tx = a.db().begin_write().await.unwrap();
        fields.write_index(&tx, &a, INDEX_MODULE, KIND, record(0xA01), &values).await.unwrap();
        tx.commit().await.unwrap();
        let found =
            fields.cond(&a, INDEX_MODULE, KIND, Box_::ID, "note", &format!("eq:{long}")).await.unwrap();
        assert_eq!(ids(&a, found).await, vec![record(0xA01)]);

        for (field, value) in [("min", "1".repeat(65)), ("reference_kind", "x".repeat(129))] {
            let mut body = json!({
                "target": KIND, "key": format!("k_{field}"), "data_type": "integer", "labels": {"en": "k"}
            });
            body[field] = Value::from(value);
            let refused = app
                .post("/api/v1/kernel/custom-fields")
                .token("admin-a")
                .header("autoxide-tenant", "acme")
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{field}: {}", refused.text());
            assert_eq!(refused.json()["errors"][0]["field"], field, "{}", refused.text());
        }
    })
    .await
    .unwrap();
}
