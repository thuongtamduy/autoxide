//! Cài đặt theo nút đổi tên (`OrgSetting::renamed_from`): giá trị đã đặt dưới khoá cũ đọc được ngay dưới khoá mới (đã
//! chuyển), job chuyển hẳn dòng — không ghi đè giá trị khoá mới đã có, giữ dòng không chuyển được, chạy lại vô hại. Cả
//! SQLite và Postgres.

use autoxide_kernel::db::Queries as _;

use super::*;

/// Module giả: `renamer.limit_days` đổi tên thành `renamer.limit_minutes` (× 1440).
struct Renamer;

impl autoxide_kernel::module::Module for Renamer {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("renamer", "").org_settings([
            autoxide_kernel::unstable::tenancy::OrgSetting::new(
                "renamer.limit_minutes",
                "A limit.",
            )
            .with_default("60")
            .with_schema(r#"{"type":"integer","minimum":1}"#)
            .renamed_from("renamer.limit_days", |days| Some((days.as_i64()? * 1440).into())),
        ])
    }
}

fn value_at(body: &Value, key: &str) -> Value {
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["key"] == key)
        .unwrap_or_else(|| panic!("không có {key}: {body}"))["value"]
        .clone()
}

#[tokio::test]
async fn cai_dat_doi_ten_chuyen_sang_khoa_moi() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.module(Renamer)).await;
        let tree = tree(&app).await;
        let tenant = app.default_tenant();
        let row = |org: &str, key: &str, value: &str| crate::entity::Setting {
            tenant_id: TenantKey::new(tenant.id()),
            org_id: Uuid::parse_str(org).unwrap(),
            key: key.to_owned(),
            value: value.to_owned(),
            updated_by: None,
            updated_at: Timestamp::now(),
        };
        // R1: chỉ khoá cũ. R2: khoá cũ và khoá mới (khoá mới thắng). S1: khoá cũ không chuyển được.
        let tx = tenant.db().begin_write().await.unwrap();
        for setting in [
            row(&tree.r1, "renamer.limit_days", "2"),
            row(&tree.r2, "renamer.limit_days", "3"),
            row(&tree.r2, "renamer.limit_minutes", "999"),
            row(&tree.s1, "renamer.limit_days", "\"abc\""),
        ] {
            tx.insert(setting).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
        let settings = |unit: String| {
            let app = &app;
            async move {
                expect(
                    app,
                    "GET",
                    &format!("/units/{unit}/settings"),
                    "admin",
                    None,
                    StatusCode::OK,
                )
                .await
            }
        };

        // Đọc ngay (chưa chạy job): khoá cũ trình bày dưới khoá mới, đã chuyển.
        assert_eq!(
            value_at(&settings(tree.r1.clone()).await, "renamer.limit_minutes"),
            json!(2880)
        );
        assert_eq!(value_at(&settings(tree.r2.clone()).await, "renamer.limit_minutes"), json!(999));

        // Job chuyển hẳn; chạy hai lượt: lượt sau không đổi gì.
        for _ in 0..2 {
            while app.run_jobs().await.unwrap() > 0 {}
        }
        let rows = tenant.db().read().find::<crate::entity::Setting>().all().await.unwrap();
        let stored = |org: &str, key: &str| {
            rows.iter()
                .find(|row| row.org_id.to_string() == org && row.key == key)
                .map(|row| row.value.clone())
        };
        assert_eq!(stored(&tree.r1, "renamer.limit_minutes").as_deref(), Some("2880"));
        assert_eq!(stored(&tree.r1, "renamer.limit_days"), None);
        assert_eq!(
            stored(&tree.r2, "renamer.limit_minutes").as_deref(),
            Some("999"),
            "không ghi đè"
        );
        assert_eq!(stored(&tree.r2, "renamer.limit_days"), None);
        assert_eq!(
            stored(&tree.s1, "renamer.limit_days").as_deref(),
            Some("\"abc\""),
            "giữ dòng không chuyển được"
        );
        assert_eq!(stored(&tree.s1, "renamer.limit_minutes"), None);
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert_eq!(
            value_at(&settings(tree.r1.clone()).await, "renamer.limit_minutes"),
            json!(2880)
        );

        // Nút còn dòng khoá cũ (chưa chuyển) mà người dùng xoá giá trị: về mặc định, và job không dựng lại giá trị cũ.
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert(row(&tree.r2, "renamer.limit_days", "5")).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(value_at(&settings(tree.r2.clone()).await, "renamer.limit_minutes"), json!(999));
        let uri = format!("/units/{}/settings/renamer.limit_minutes", tree.r2);
        let (status, body) = call(&app, "DELETE", &uri, "admin", None).await;
        assert!(status.is_success(), "{body}");
        assert_eq!(value_at(&settings(tree.r2.clone()).await, "renamer.limit_minutes"), json!(60));
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(value_at(&settings(tree.r2.clone()).await, "renamer.limit_minutes"), json!(60));
    })
    .await
    .unwrap();
}
