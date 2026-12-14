//! Cây khách ở kế hoạch tách / gộp: trần độ sâu (32 tầng; đúng ngưỡng thì qua, vượt một tầng thì chặn) và vòng trong
//! dữ liệu cũ.

use super::*;

// Đặt đường dẫn của khách `slug` thành `depth` tầng (tổ tiên giả, rồi chính nó): dựng độ sâu cho kế hoạch tách / gộp
// mà không phải tạo cả chuỗi khách.
async fn set_depth(app: &TestApp, slug: &str, depth: usize) {
    let id = app.tenant(slug).await.unwrap().id().as_uuid();
    let path: String = (1..depth).map(|_| Uuid::now_v7().simple().to_string()).collect::<String>()
        + &id.simple().to_string();
    let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    tx.sql("UPDATE kernel_tenants SET path = :path WHERE id = :id")
        .bind("path", path)
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

fn blocking(plan: &Value) -> Vec<String> {
    plan["blocking"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["code"].as_str().unwrap().to_owned())
        .collect()
}

// Trần độ sâu cây khách (32 tầng) ở kế hoạch tách giữ cha và gộp: đúng ngưỡng thì qua, vượt một tầng thì chặn bằng
// `tenant_too_deep`.
#[tokio::test]
async fn tach_gop_cham_tran_do_sau_cay_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        // Tách giữ cha: khách mới nằm dưới `a`.
        set_depth(&app, "a", 31).await;
        let plan =
            serde_json::to_value(service.plan(&split(seeded.north), Language::En).await.unwrap())
                .unwrap();
        assert!(!blocking(&plan).contains(&"tenant_too_deep".to_owned()), "{plan}");
        set_depth(&app, "a", 32).await;
        let plan =
            serde_json::to_value(service.plan(&split(seeded.north), Language::En).await.unwrap())
                .unwrap();
        assert!(blocking(&plan).contains(&"tenant_too_deep".to_owned()), "{plan}");
        set_depth(&app, "a", 1).await;
        // Gộp `a` (có một khách con) vào `b`: con của `a` thành con của `b`.
        let admin = app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        admin
            .create(
                Actor::system(),
                autoxide_kernel::unstable::tenancy::NewTenant::new(
                    "a-kid".to_owned(),
                    "A kid".to_owned(),
                )
                .parent_id(Some(app.tenant("a").await.unwrap().id().as_uuid())),
            )
            .await
            .unwrap();
        let b_root = OrgId::from_uuid(app.tenant("b").await.unwrap().id().as_uuid());
        let into_b = RelocationInput::new(
            RelocationKind::Merge,
            "a".to_owned(),
            "Merge a into b.".to_owned(),
        )
        .into(Some("b".to_owned()))
        .under_org(Some(b_root.as_uuid()));
        set_depth(&app, "b", 31).await;
        let plan =
            serde_json::to_value(service.plan(&into_b, Language::En).await.unwrap()).unwrap();
        assert!(!blocking(&plan).contains(&"tenant_too_deep".to_owned()), "{plan}");
        set_depth(&app, "b", 32).await;
        let plan =
            serde_json::to_value(service.plan(&into_b, Language::En).await.unwrap()).unwrap();
        assert!(blocking(&plan).contains(&"tenant_too_deep".to_owned()), "{plan}");
    })
    .await
    .unwrap();
}

// Dữ liệu cũ có vòng theo `parent_id` mà đường dẫn không thấy (`b` là con của `a`, đường dẫn của `b` không nằm dưới
// `a`): gộp `a` vào `b` vẫn bị chặn bằng `tenancy.relocation_cycle`.
#[tokio::test]
async fn gop_vao_con_theo_parent_id_bi_chan_du_duong_dan_khong_thay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let (a, b) = (
            app.tenant("a").await.unwrap().id().as_uuid(),
            app.tenant("b").await.unwrap().id().as_uuid(),
        );
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_tenants SET parent_id = :a WHERE id = :b")
            .bind("a", a)
            .bind("b", b)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let into_b = RelocationInput::new(
            RelocationKind::Merge,
            "a".to_owned(),
            "Merge a into b.".to_owned(),
        )
        .into(Some("b".to_owned()))
        .under_org(Some(b));
        let plan =
            serde_json::to_value(service.plan(&into_b, Language::En).await.unwrap()).unwrap();
        assert!(blocking(&plan).contains(&"tenancy.relocation_cycle".to_owned()), "{plan}");
    })
    .await
    .unwrap();
}
