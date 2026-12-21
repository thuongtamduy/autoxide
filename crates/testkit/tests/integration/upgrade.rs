//! `TestDatabase::run_upgrade` trên một module nhỏ hai migration (cả SQLite và Postgres): dữ liệu gieo ở bản cũ còn
//! sau khi nâng, lùi rồi nâng lại; `down` làm mất dòng thì lần `check` thứ hai thấy; `down` bỏ sót cột thì báo schema
//! khác bản đã phát hành; tên đã phát hành gõ sai thì báo lỗi trước khi gieo.

use autoxide_kernel::database::Database;
use autoxide_kernel::migration::Migration;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

struct CreateItem;

impl Migration for CreateItem {
    fn name(&self) -> &'static str {
        "m0001_create_item"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("shelf_item")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 50)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("shelf_item");
    }
}

/// `down` của `m0002`: đúng, dựng lại bảng rỗng (mất dòng), hay quên gỡ cột.
#[derive(Clone, Copy)]
enum Down {
    Exact,
    Lossy,
    Leaves,
}

/// `m0002`: thêm cột.
struct AddNote {
    down: Down,
}

impl Migration for AddNote {
    fn name(&self) -> &'static str {
        "m0002_item_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("shelf_item").add_column(schema::text_null("note")));
    }

    fn down(&self, plan: &mut Plan) {
        match self.down {
            Down::Exact => {
                plan.alter_table(Alter::table("shelf_item").drop_column("note"));
            }
            Down::Lossy => {
                plan.drop_table("shelf_item");
                CreateItem.up(plan);
            }
            Down::Leaves => {}
        }
    }
}

struct Shelf {
    down: Down,
}

impl Module for Shelf {
    fn manifest(&self) -> Manifest {
        let down = self.down;
        Manifest::new("shelf", "").migrations(move || {
            vec![Box::new(CreateItem) as Box<dyn Migration>, Box::new(AddNote { down })]
        })
    }
}

async fn seed(database: &Database) -> Uuid {
    let id = Uuid::now_v7();
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    transaction
        .sql("INSERT INTO shelf_item (id, tenant_id, name) VALUES (:id, :tid, 'old')")
        .bind("id", id)
        .bind("tid", Uuid::now_v7())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    id
}

/// Số dòng `id` còn đó với tên cũ và cột mới trống.
async fn kept(database: &Database, id: &Uuid) -> usize {
    autoxide_testkit::all_tenants(database)
        .read()
        .sql("SELECT name FROM shelf_item WHERE id = :id AND note IS NULL")
        .bind("id", *id)
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .filter(|(name,)| name == "old")
        .count()
}

#[tokio::test]
async fn du_lieu_ban_cu_con_sau_khi_nang_lui_va_nang_lai() {
    let kept =
        TestDatabase::run_upgrade(Shelf { down: Down::Exact }, &["m0001_create_item"], seed, kept)
            .await
            .unwrap();
    assert_eq!(kept, (1, 1));
}

#[tokio::test]
async fn down_lam_mat_dong_thi_lan_check_thu_hai_thay() {
    let kept =
        TestDatabase::run_upgrade(Shelf { down: Down::Lossy }, &["m0001_create_item"], seed, kept)
            .await
            .unwrap();
    assert_eq!(kept, (1, 0));
}

#[tokio::test]
async fn down_bo_sot_cot_thi_bao_schema_khac_ban_da_phat_hanh() {
    let error =
        TestDatabase::run_upgrade(Shelf { down: Down::Leaves }, &["m0001_create_item"], seed, kept)
            .await
            .unwrap_err()
            .to_string();
    assert!(error.contains("the schema differs") && error.contains("note"), "{error}");
}

#[tokio::test]
async fn ten_da_phat_hanh_sai_thi_bao_loi_truoc_khi_gieo() {
    let mut seeded = false;
    let error = TestDatabase::run_upgrade(
        Shelf { down: Down::Exact },
        &["m0001_create_items"],
        async |_: &Database| seeded = true,
        async |_: &Database, (): &()| {},
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!seeded);
    assert!(
        error.contains("m0001_create_items") && error.contains("m0001_create_item,"),
        "{error}"
    );
}
