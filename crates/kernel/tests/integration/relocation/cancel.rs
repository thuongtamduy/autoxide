//! Huỷ lượt tách / gộp chưa chuyển khách (service, REST, MCP), và lượt tự kết thúc khi gặp lời từ chối chạy lại cũng không
//! qua: khách phục vụ lại, đích không giữ gì, làm lại từ đầu được. Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin};

/// Chạy `steps` bước của lượt `id`; trả trạng thái sau cùng.
async fn steps(service: &TenantRelocations, id: Uuid, steps: usize) -> String {
    let mut state = service.get(id).await.unwrap().state;
    for _ in 0..steps {
        state = service.step(id, "test").await.unwrap().state;
    }
    state
}

/// Có khách nào mang slug `slug` không.
async fn exists(app: &TestApp, slug: &str) -> bool {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("slug")).eq(slug))
        .to_owned();
    app.database().write().query_one(&select).await.unwrap().is_some()
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn huy_luot_tach_o_moi_buoc_truoc_khi_chuyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let a = tenant(&app, "a").await;
        let before = dump(a.database(), a.id()).await;
        let new_tenant = TenantId::from_uuid(seeded.north.as_uuid());
        for (done, expected) in ["planned", "frozen", "copied", "verified"].iter().enumerate() {
            let started =
                service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
            assert_eq!(steps(&service, started.id, done).await, *expected);
            assert!(exists(&app, "a-north").await);
            let cancelled = service.cancel(Actor::system(), started.id).await.unwrap();
            assert_eq!(cancelled.state, "failed", "{expected}: {cancelled:?}");
            let error = cancelled.error.clone().unwrap_or_default();
            assert!(error.starts_with("tenancy.relocation_cancelled"), "{expected}: {error}");
            // Khách nguồn như chưa có gì; ID và slug của khách mới lại trống; đích không giữ dòng nào.
            assert_eq!(tenant(&app, "a").await.status().as_str(), "active", "{expected}");
            assert_eq!(dump(a.database(), a.id()).await, before, "{expected}");
            assert!(!exists(&app, "a-north").await, "{expected}");
            assert_eq!(dump(&spare, new_tenant).await, Vec::<String>::new(), "{expected}");
            // Gọi lại, hay chạy tiếp lượt đã huỷ: không đổi gì.
            assert_eq!(service.cancel(Actor::system(), started.id).await.unwrap().state, "failed");
            assert_eq!(service.run(started.id, "test").await.unwrap().state, "failed");
            deliver(&app).await;
        }
        let again =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        // Đã chuyển khách: không huỷ được nữa, chạy tiếp tới xong.
        assert_eq!(steps(&service, again.id, 4).await, "switched");
        let refused = service.cancel(Actor::system(), again.id).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_not_cancellable");
        assert_eq!(service.run(again.id, "test").await.unwrap().state, "done");
        assert_eq!(count(&spare, "shop_items", new_tenant).await, 2);
        let refused = service.cancel(Actor::system(), again.id).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_not_cancellable");
    })
    .await
    .unwrap();
}

/// Gộp: huỷ được tới khi dòng đã sang khách nhận; sau đó chỉ còn chạy tiếp (dòng hai bên không tách lại được).
#[tokio::test]
async fn huy_luot_gop_chi_khi_dong_chua_sang_khach_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let whole = dump(a.database(), a.id()).await;
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        service.run(started.id, "test").await.unwrap();
        deliver(&app).await;
        let root = OrgId::from_uuid(a.id().as_uuid());
        let north = tenant(&app, "a-north").await;
        let apart = (dump(a.database(), a.id()).await, dump(north.database(), north.id()).await);
        let first = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        assert_eq!(steps(&service, first.id, 1).await, "frozen");
        assert_eq!(service.cancel(Actor::system(), first.id).await.unwrap().state, "failed");
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }
        let now = (dump(a.database(), a.id()).await, dump(north.database(), north.id()).await);
        assert_eq!(now, apart);
        deliver(&app).await;

        let second = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        assert_eq!(steps(&service, second.id, 2).await, "copied");
        let refused = service.cancel(Actor::system(), second.id).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_not_cancellable");
        assert_eq!(service.get(second.id).await.unwrap().state, "copied");
        assert_eq!(service.run(second.id, "test").await.unwrap().state, "done");
        assert_eq!(dump(a.database(), a.id()).await, whole);
    })
    .await
    .unwrap();
}

/// Một bước đang chạy (bên khác giữ lượt): không huỷ chen vào giữa.
#[tokio::test]
async fn khong_huy_luot_dang_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        assert_eq!(steps(&service, started.id, 1).await, "frozen");
        let until = autoxide_kernel::time::Timestamp::now() + jiff::SignedDuration::from_mins(1);
        let held = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("runner"), "someone-else")
            .value(Alias::new("runner_until"), until)
            .to_owned();
        app.database().write().execute(&held).await.unwrap();
        let refused = service.cancel(Actor::system(), started.id).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        assert_eq!(service.get(started.id).await.unwrap().state, "frozen");
        assert_eq!(service.run(started.id, "someone-else").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// REST và MCP cùng service, cùng permission: chỉ nhân sự nền tảng có `kernel.tenants.relocate`.
#[tokio::test]
async fn huy_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let start = async || {
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id
        };
        let id = start().await;
        let path = format!("/api/v1/kernel/relocations/{id}/cancel");
        for token in ["operator", "token-a"] {
            let refused = app.post(&path).token(token).send().await.unwrap();
            assert_eq!(refused.status_code().as_u16(), 403, "{token}");
        }
        assert_eq!(service.get(id).await.unwrap().state, "planned");
        let cancelled = app.post(&path).token("platform").send().await.unwrap();
        assert_eq!(cancelled.status_code().as_u16(), 200, "{}", cancelled.text());
        assert_eq!(cancelled.json()["data"]["state"], json!("failed"));
        let missing = format!("/api/v1/kernel/relocations/{}/cancel", Uuid::now_v7());
        let missing = app.post(&missing).token("platform").send().await.unwrap();
        assert_eq!(missing.status_code().as_u16(), 404);

        let id = start().await;
        let tool = autoxide_testkit::tool("kernel.cancel_relocation", json!({ "id": id }));
        let platform = app.mcp("platform").await.unwrap();
        let result = platform.call_tool(tool).await.unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(result.structured_content.unwrap()["data"]["state"], json!("failed"));
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Lượt lập bởi bản chưa giữ chỗ khách mới, và slug bị lấy sau khi đóng băng: lượt kết thúc, khách nguồn phục vụ lại,
/// khách đã lấy slug còn nguyên.
#[tokio::test]
async fn slug_bi_lay_sau_khi_dong_bang_thi_luot_ket_thuc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let unreserved = Query::delete()
            .from_table(Alias::new("kernel_tenants"))
            .and_where(Expr::col(Alias::new("slug")).eq("a-north"))
            .to_owned();
        app.database().write().execute(&unreserved).await.unwrap();
        assert_eq!(steps(&service, started.id, 1).await, "frozen");
        let admin = app.api::<TenantAdmin>().unwrap();
        let other =
            admin.create(Actor::system(), NewTenant::new("a-north", "Someone else")).await.unwrap();
        let ended = service.step(started.id, "test").await.unwrap();
        assert_eq!(ended.state, "failed", "{ended:?}");
        assert!(ended.error.clone().unwrap_or_default().contains("tenant_slug_taken"), "{ended:?}");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(tenant(&app, "a-north").await.id().as_uuid(), other.id);
    })
    .await
    .unwrap();
}

/// Bản cài đã có hai lượt `planned` trên một khách (lập trước khi có khoá): lượt sau tự kết thúc mà không mở khách mà lượt
/// trước đang đóng băng, rồi lượt trước chạy tới xong.
#[tokio::test]
async fn hai_luot_da_lap_tu_truoc_khong_khoa_chet_nhau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let first =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let second = Uuid::now_v7();
        let columns = [
            "kind",
            "state",
            "source_tenant_id",
            "target_tenant_id",
            "org_id",
            "placement_id",
            "options",
            "plan",
            "tables",
            "created_at",
            "updated_at",
        ]
        .map(Alias::new);
        let copy = Query::select()
            .expr(Expr::val(second))
            .columns(columns.clone())
            .from(Alias::new("kernel_relocations"))
            .to_owned();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_relocations"))
            .columns([Alias::new("id")].into_iter().chain(columns))
            .select_from(copy)
            .unwrap()
            .to_owned();
        app.database().write().execute(&insert).await.unwrap();
        // Hai lượt cùng dở: lượt đầu đóng băng khách rồi dừng ở bước chép vì thấy lượt sau.
        assert_eq!(steps(&service, first.id, 1).await, "frozen");
        let blocked = service.step(first.id, "test").await.unwrap_err();
        assert_eq!(blocked.code(), "tenancy.relocation_in_progress");
        assert_eq!(service.get(first.id).await.unwrap().state, "frozen");
        let ended = service.step(second, "test").await.unwrap();
        assert_eq!(ended.state, "failed", "{ended:?}");
        assert_ne!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(service.run(first.id, "test").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Yêu cầu của khách đã thực hiện rồi huỷ: nói rõ yêu cầu đã khép, và lập lượt mới (không kèm yêu cầu) thì được.
#[tokio::test]
async fn yeu_cau_da_thuc_hien_roi_huy_thi_lap_luot_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let input = split(seeded.north);
        let asked = service.request(Actor::system(), &a, input.clone()).await.unwrap().id;
        service.start(Actor::system(), &input, Some(asked), false).await.unwrap();
        service.cancel(Actor::system(), asked).await.unwrap();
        let again = service.start(Actor::system(), &input, Some(asked), false).await.unwrap_err();
        assert_eq!(again.code(), "tenancy.relocation_request_closed");
        let new = service.start(Actor::system(), &input, None, false).await.unwrap();
        assert_eq!(new.state, "planned");
    })
    .await
    .unwrap();
}

/// Thực hiện lại yêu cầu mà lượt của nó đang ở bất kỳ bước nào: lượt chưa xong, hay đã khép.
#[tokio::test]
async fn thuc_hien_lai_yeu_cau_o_moi_buoc_cua_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let input = split(seeded.north);
        let asked = service.request(Actor::system(), &a, input.clone()).await.unwrap().id;
        service.start(Actor::system(), &input, Some(asked), false).await.unwrap();
        loop {
            let state = service.get(asked).await.unwrap().state;
            let again = service.start(Actor::system(), &input, Some(asked), false).await;
            let code = again.unwrap_err().code().to_owned();
            if state == "done" {
                assert_eq!(code, "tenancy.relocation_request_closed");
                break;
            }
            assert_eq!(code, "tenancy.relocation_in_progress", "{state}");
            service.step(asked, "test").await.unwrap();
        }
    })
    .await
    .unwrap();
}
