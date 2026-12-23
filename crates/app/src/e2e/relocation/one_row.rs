//! Tách / gộp trên chương trình có mọi module (tiếp): bảng một dòng mỗi khách của các module của core khi hai khách cùng
//! có dòng.

use super::*;
use autoxide_kernel::tenancy::OrgId;

pub(super) async fn insert(database: &Database, table: &str, row: Vec<(&str, sea_orm::Value)>) {
    let (columns, values): (Vec<&str>, Vec<sea_orm::Value>) = row.into_iter().unzip();
    let insert = Query::insert()
        .into_table(Alias::new(table))
        .columns(columns.into_iter().map(Alias::new))
        .values_panic(values.into_iter().map(Into::into))
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

async fn support_mode(database: &Database, tenant: Uuid, mode: &str) {
    let row = vec![
        ("id", Uuid::now_v7().into()),
        ("tenant_id", tenant.into()),
        ("mode", mode.into()),
        ("updated_at", Timestamp::now().into()),
    ];
    insert(database, "auth_support_policy", row).await;
}

pub(super) async fn values<T: sea_orm::TryGetable>(
    database: &Database,
    table: &str,
    column: &str,
    tenant: Uuid,
) -> Vec<T> {
    let select = Query::select()
        .column(Alias::new(column))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .to_owned();
    let rows = database.write().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get("", column).unwrap()).collect()
}

/// Nhận diện thương hiệu (`notifications_branding`): khách mới của lượt tách có bản sao, gộp không đưa của khách bị gộp
/// sang (khách nhận chưa có: `templates.rs`). Chế độ
/// cho nhân sự nền tảng vào khách (`auth_support_policy`): không đi theo — khách mới ở mặc định chặt, gộp không đưa chế độ
/// nới của khách bị gộp sang khách nhận, kể cả khi khách nhận chưa chọn chế độ nào.
#[tokio::test]
async fn one_row_tables_of_core_modules_after_split_and_merge() {
    for receiving_mode in [Some("disabled"), None] {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let a = tenant(&app, "a").await;
            let (main, root) = (a.database().clone(), a.id().as_uuid());
            let body = json!({"code": "store", "name": "Store"});
            let answer = app
                .post("/api/v1/organizations/unit-types")
                .token("owner")
                .header("autoxide-tenant", "a")
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), 201, "{}", answer.text());
            let north = unit(&app, root, "North").await;
            let branding = vec![
                ("tenant_id", root.into()),
                ("brand_name", "A".into()),
                ("primary_color", "#111111".into()),
                ("background_color", "#ffffff".into()),
                ("updated_at", Timestamp::now().into()),
            ];
            insert(&main, "notifications_branding", branding).await;
            if let Some(mode) = receiving_mode {
                support_mode(&main, root, mode).await;
            }

            let org = OrgId::from_uuid(north);
            let moved = app.split_tenant("a", org, "a-north", "spare").await.unwrap();
            let spare = moved.database().clone();
            assert_eq!(
                values::<String>(&spare, "notifications_branding", "brand_name", north).await,
                ["A"]
            );
            assert_eq!(count(&spare, "auth_support_policy", ("tenant_id", north)).await, 0);

            let rename = Query::update()
                .table(Alias::new("notifications_branding"))
                .value(Alias::new("brand_name"), "North")
                .and_where(Expr::col(Alias::new("tenant_id")).eq(north))
                .to_owned();
            spare.write().execute(&rename).await.unwrap();
            support_mode(&spare, north, "standing").await;

            app.merge_tenant("a-north", "a", OrgId::from_uuid(root)).await.unwrap();
            assert_eq!(
                values::<String>(&main, "notifications_branding", "brand_name", root).await,
                ["A"]
            );
            let modes = values::<String>(&main, "auth_support_policy", "mode", root).await;
            assert_eq!(modes, receiving_mode.into_iter().collect::<Vec<_>>());
        })
        .await
        .unwrap();
    }
}
