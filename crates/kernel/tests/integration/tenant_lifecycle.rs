//! Vòng đời khách quanh việc dời và xoá hẳn: xoá hẳn khách xoá luôn bản dữ liệu lượt dời `keep_source` để lại ở
//! placement cũ; xoá hẳn bị từ chối khi lượt dời còn dở (dữ liệu đang ở hai placement); trạng thái `deleted` / `merged`
//! là cuối (không mở lại được), khách `provisioning` / `maintenance` không đổi trạng thái tay tuỳ ý. Chạy trên cả
//! SQLite và Postgres (placement là một database thêm cùng loại).

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Query};
use serde_json::{Value, json};

use super::tenant_move::{World, rows, world};

async fn patch(world: &World, tenant: TenantId, body: Value) -> (u16, Value) {
    let answer = world
        .app
        .patch(&format!("/api/v1/kernel/tenants/{}", tenant.as_uuid()))
        .token("platform")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code().as_u16(), answer.json())
}

async fn erase(world: &World, tenant: TenantId, slug: &str) -> (u16, Value) {
    let answer = world
        .app
        .post(&format!("/api/v1/kernel/tenants/{}/erase", tenant.as_uuid()))
        .token("platform")
        .json(json!({"confirm": slug, "reason": "Closing the account"}))
        .send()
        .await
        .unwrap();
    (answer.status_code().as_u16(), answer.json())
}

/// Đặt thẳng trạng thái của khách `slug` trong sổ khách (bước của quy trình khác: dựng khách, tách / gộp).
async fn set_status(world: &World, slug: &str, status: &str) {
    let write = autoxide_testkit::all_tenants(world.app.database()).begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_tenants SET status = :status WHERE slug = :slug")
        .bind("status", status.to_owned())
        .bind("slug", slug.to_owned())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn xoa_han_khach_xoa_ca_ban_giu_lai_o_placement_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let moves = world.moves();
        let a = world.tenant("a").await;
        let b = world.tenant("b").await;
        let main = a.database().clone();

        // Dời `a` sang `spare`, giữ bản cũ ở `main`.
        let kept = moves.start(Actor::system(), "a", "spare", true, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        let kept = moves.run(kept.id, "test").await.unwrap();
        assert_eq!((kept.state.as_str(), kept.keep_source), ("done", true));
        let spare = world.tenant("a").await.database().clone();
        assert_eq!(rows(&main, "shop_items", a.id()).await, 3);
        assert_eq!(rows(&spare, "shop_items", a.id()).await, 3);

        let (code, body) = patch(&world, a.id(), json!({"status": "suspended"})).await;
        assert_eq!(code, 200, "{body}");
        // Sai `confirm` và thiếu `reason`: một 422 nêu cả hai, không xoá gì.
        let wrong = world
            .app
            .post(&format!("/api/v1/kernel/tenants/{}/erase", a.id().as_uuid()))
            .token("platform")
            .json(json!({"confirm": "b", "reason": " "}))
            .send()
            .await
            .unwrap();
        let problem = wrong.json();
        assert_eq!(wrong.status_code().as_u16(), 422, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["confirm", "reason"], "{problem}");
        let (code, body) = erase(&world, a.id(), "a").await;
        assert_eq!(code, 200, "{body}");
        let copies = body["data"]["copies"].as_array().unwrap();
        assert_eq!(copies.len(), 1, "{body}");
        assert_eq!(copies[0]["placement"], "main", "{body}");
        assert!(copies[0]["rows"].as_u64().unwrap() >= 3, "{body}");
        // Không còn dòng nào của `a` ở cả hai placement; khách khác không bị chạm.
        for database in [&main, &spare] {
            for table in ["shop_items", "shop_jobs", "shop_events"] {
                assert_eq!(rows(database, table, a.id()).await, 0, "{table}");
            }
        }
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2);

        // Khách đã xoá: trạng thái cuối, không mở lại được, không dựng (gieo dữ liệu) lại được.
        let (code, body) = patch(&world, a.id(), json!({"status": "active"})).await;
        assert_eq!((code, body["code"].as_str()), (409, Some("tenant_status_final")), "{body}");
        let admin = world.app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        let refused = admin.provision(Actor::system(), "a").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_status_final");

        // Bản giữ lại đã `purge`: xoá hẳn không còn cần (không đòi kết nối) placement cũ.
        let kept = moves.start(Actor::system(), "b", "spare", true, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        moves.run(kept.id, "test").await.unwrap();
        moves.purge("b", "main").await.unwrap();
        assert!(!moves.get("b", kept.id).await.unwrap().keep_source);
        let (code, body) = patch(&world, b.id(), json!({"status": "suspended"})).await;
        assert_eq!(code, 200, "{body}");
        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["data"]["copies"], json!([]), "{body}");
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_han_bi_tu_choi_khi_luot_doi_con_do() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let moves = world.moves();
        let b = world.tenant("b").await;
        let main = b.database().clone();

        // Lượt dời đã đổi placement nhưng chưa dọn nguồn: `b` chạy ở `spare`, dòng cũ còn ở `main`.
        let moving = moves.start(Actor::system(), "b", "spare", false, false).await.unwrap();
        world.app.skip_move_wait().await.unwrap();
        assert_eq!(moves.step(moving.id, "crashed").await.unwrap().state, "copied");
        assert_eq!(moves.step(moving.id, "crashed").await.unwrap().state, "switched");
        let spare = world.tenant("b").await.database().clone();
        let (code, body) = patch(&world, b.id(), json!({"status": "suspended"})).await;
        assert_eq!(code, 200, "{body}");

        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!((code, body["code"].as_str()), (409, Some("tenant_erase_moving")), "{body}");
        assert!(body["detail"].as_str().unwrap().contains(&moving.id.to_string()), "{body}");
        assert_eq!(rows(&main, "shop_items", b.id()).await, 2, "nothing deleted");
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 2, "nothing deleted");

        // Chạy lượt dời cho xong rồi xoá: sạch ở cả hai placement.
        assert_eq!(moves.run(moving.id, "test").await.unwrap().state, "done");
        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(rows(&main, "shop_items", b.id()).await, 0);
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_thai_cuoi_va_trang_thai_do_quy_trinh_giu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let b = world.tenant("b").await.id();
        let code_of =
            |answer: &(u16, Value)| (answer.0, answer.1["code"].as_str().map(str::to_owned));
        let locked = (409, Some("tenant_status_locked".to_owned()));

        // Đang tách / gộp (`maintenance`): không đổi trạng thái tay; đổi tên thì được.
        set_status(&world, "b", "maintenance").await;
        for status in ["active", "suspended"] {
            let answer = patch(&world, b, json!({"status": status})).await;
            assert_eq!(code_of(&answer), locked, "{status}: {}", answer.1);
        }
        let answer = patch(&world, b, json!({"name": "Bee"})).await;
        assert_eq!(answer.0, 200, "{}", answer.1);

        // Đang dựng (`provisioning`): thành `active` chỉ qua `provision` — không đổi tay, kể cả đi vòng qua
        // `suspended`.
        set_status(&world, "b", "provisioning").await;
        let answer = patch(&world, b, json!({"status": "active"})).await;
        assert_eq!(code_of(&answer), locked, "{}", answer.1);
        assert!(answer.1["detail"].as_str().unwrap().contains("`active`"), "{}", answer.1);
        let answer = patch(&world, b, json!({"status": "suspended"})).await;
        assert_eq!(code_of(&answer), locked, "{}", answer.1);

        // Đã gộp vào khách khác: trạng thái cuối, không mở lại, không sửa gì.
        set_status(&world, "b", "merged").await;
        for body in
            [json!({"status": "active"}), json!({"name": "Back"}), json!({"read_only": true})]
        {
            let answer = patch(&world, b, body.clone()).await;
            assert_eq!(
                code_of(&answer),
                (409, Some("tenant_status_final".to_owned())),
                "{body}: {}",
                answer.1
            );
        }
        // …nhưng xoá hẳn được ngay (phần còn lại và khoá của nó), không cần tạm khoá trước.
        let (code, body) = erase(&world, b, "b").await;
        assert_eq!(code, 200, "{body}");
        let answer = world
            .app
            .get(&format!("/api/v1/kernel/tenants/{}", b.as_uuid()))
            .token("platform")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["status"], "deleted");
    })
    .await
    .unwrap();
}

/// Đặt thẳng lease của khách `slug` (người giữ, hạn theo mili giây kể từ 1970) và `updated_at`.
async fn set_lease(
    world: &World,
    slug: &str,
    until: Option<i64>,
    updated_at: jiff::SignedDuration,
) {
    let write = autoxide_testkit::all_tenants(world.app.database()).begin_write().await.unwrap();
    write
        .sql(
            "UPDATE kernel_tenants SET lease_holder = :holder, lease_until = :until, updated_at = :at \
             WHERE slug = :slug",
        )
        .bind("holder", until.map(|_| uuid::Uuid::now_v7()))
        .bind("until", until)
        .bind("at", autoxide_kernel::time::Timestamp::now() + updated_at)
        .bind("slug", slug.to_owned())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Mốc năm 2100 và mốc 1970, theo mili giây: hạn lease còn rất xa / đã qua theo BẤT KỲ đồng hồ database nào.
const FAR_FUTURE: i64 = 4_102_444_800_000;
const LONG_AGO: i64 = 0;

/// Khách thường còn `provisioning`: lượt dựng giữ lease (hạn theo đồng hồ database điều khiển). Lease còn hạn thì xoá
/// hẳn chờ (409 `tenant_erase_provisioning`, không đổi gì) — kể cả khi `updated_at` cũ như do một máy chủ đồng hồ
/// chậm ghi; lease hết hạn thì xoá được dù `updated_at` vừa mới (máy chủ đồng hồ nhanh) — khách bị bỏ dở trước,
/// lượt dựng sau đó không kích hoạt nó nữa.
#[tokio::test]
async fn xoa_han_khach_dang_dung_cho_het_lease_theo_dong_ho_database() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let b = world.tenant("b").await.id();
        set_status(&world, "b", "provisioning").await;
        set_lease(&world, "b", Some(FAR_FUTURE), -jiff::SignedDuration::from_mins(60)).await;
        let (code, body) = erase(&world, b, "b").await;
        assert_eq!(
            (code, body["code"].as_str()),
            (409, Some("tenant_erase_provisioning")),
            "{body}"
        );
        let admin = world.app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        assert_eq!(admin.get("b").await.unwrap().status, "provisioning");
        // Lượt dựng khác cũng không nhận được khách khi lease còn hạn.
        let busy = admin.provision(Actor::system(), "b").await.unwrap_err();
        assert_eq!(busy.code(), "tenant_provisioning_busy");

        // Lease hết hạn (lượt dựng đã dừng), `updated_at` vừa ghi: xoá được.
        set_lease(&world, "b", Some(LONG_AGO), jiff::SignedDuration::from_mins(60)).await;
        let (code, body) = erase(&world, b, "b").await;
        assert_eq!(code, 200, "{body}");
        let refused = admin.provision(Actor::system(), "b").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_status_final");
    })
    .await
    .unwrap();
}

/// Khách `suspended` mà lease còn hạn (một lượt gieo lại bắt đầu khi khách còn `active`, chưa thấy lần tạm khoá): xoá
/// hẳn chờ, không xoá gì; lease trả / hết hạn thì xoá được.
#[tokio::test]
async fn xoa_han_khach_tam_khoa_cho_lease_dang_giu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let b = world.tenant("b").await;
        let (code, body) = patch(&world, b.id(), json!({"status": "suspended"})).await;
        assert_eq!(code, 200, "{body}");
        set_lease(&world, "b", Some(FAR_FUTURE), jiff::SignedDuration::ZERO).await;
        let before = rows(b.database(), "shop_items", b.id()).await;
        assert!(before > 0);
        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!(
            (code, body["code"].as_str()),
            (409, Some("tenant_erase_provisioning")),
            "{body}"
        );
        assert_eq!(rows(b.database(), "shop_items", b.id()).await, before, "nothing deleted");
        set_lease(&world, "b", None, jiff::SignedDuration::ZERO).await;
        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(rows(b.database(), "shop_items", b.id()).await, 0);
    })
    .await
    .unwrap();
}

/// Máy chủ này còn giữ placement cũ của khách trong cache (khách vừa được dời ở máy khác): xoá hẳn đọc placement mới
/// nhất ở sổ khách và xoá dữ liệu ở ĐÓ — không xoá nhầm placement cũ rồi để sót toàn bộ dữ liệu ở placement mới.
#[tokio::test]
async fn xoa_han_doc_placement_moi_nhat_khi_cache_con_ban_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.seed().await;
        let b = world.tenant("b").await;
        let spare = super::dormant::placement(&world.app, "spare").await;
        // Cache của máy chủ này giữ `b` ở `main` (`world.tenant` vừa nạp lại).
        // Máy khác dời `b` sang `spare` (đổi sổ khách, không qua cache ở đây) rồi tạm khoá nó.
        let write =
            autoxide_testkit::all_tenants(world.app.database()).begin_write().await.unwrap();
        write
            .sql(
                "UPDATE kernel_tenants SET status = 'suspended', placement_id = \
                 (SELECT id FROM kernel_placements WHERE name = 'spare') WHERE slug = 'b'",
            )
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let insert = Query::insert()
            .into_table(Alias::new("shop_items"))
            .columns(["tenant_id", "id", "name", "price_minor", "created_at"].map(Alias::new))
            .values_panic([
                b.id().as_uuid().into(),
                uuid::Uuid::now_v7().into(),
                "moved".into(),
                1999i64.into(),
                autoxide_kernel::time::Timestamp::now().into(),
            ])
            .to_owned();
        spare.write().execute(&insert).await.unwrap();
        assert_eq!(rows(&spare, "shop_items", b.id()).await, 1);

        let (code, body) = erase(&world, b.id(), "b").await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(
            rows(&spare, "shop_items", b.id()).await,
            0,
            "the data at the new placement is erased"
        );
    })
    .await
    .unwrap();
}

/// Khách dựng dở bị bỏ để xoá hẳn (`abandoned`) là trạng thái cuối như `deleted` / `merged`: không mở lại, không sửa
/// gì. `PATCH` đọc trạng thái mới nhất, không đọc bản sao trễ: khách vừa bị gộp (bản đọc còn thấy `suspended`, dấu
/// `updated_at` không đổi) không bị mở lại.
#[tokio::test]
async fn khach_bo_do_la_trang_thai_cuoi_va_patch_doc_ban_moi_nhat() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let a = world.tenant("a").await.id();
        let b = world.tenant("b").await.id();
        let code_of =
            |answer: &(u16, Value)| (answer.0, answer.1["code"].as_str().map(str::to_owned));
        let fin = (409, Some("tenant_status_final".to_owned()));

        set_status(&world, "a", "abandoned").await;
        for body in [
            json!({"status": "active"}),
            json!({"status": "suspended"}),
            json!({"name": "Back"}),
            json!({"read_only": true}),
        ] {
            let answer = patch(&world, a, body.clone()).await;
            assert_eq!(code_of(&answer), fin, "{body}: {}", answer.1);
        }
        let admin = world.app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        assert_eq!(
            admin.provision(Actor::system(), "a").await.unwrap_err().code(),
            "tenant_status_final"
        );
        assert_eq!(admin.get("a").await.unwrap().status, "abandoned");

        // Bản đọc dừng lúc `b` còn `suspended`; rồi `b` bị gộp (không đổi `updated_at`).
        let (code, body) = patch(&world, b, json!({"status": "suspended"})).await;
        assert_eq!(code, 200, "{body}");
        test.freeze_reads(world.app.database()).await.unwrap();
        let write =
            autoxide_testkit::all_tenants(world.app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_tenants SET status = 'merged' WHERE slug = 'b'")
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let answer = patch(&world, b, json!({"status": "active"})).await;
        assert_eq!(code_of(&answer), fin, "{}", answer.1);
        let status: Vec<(String,)> = autoxide_testkit::all_tenants(world.app.database())
            .read_latest()
            .sql("SELECT status FROM kernel_tenants WHERE slug = 'b'")
            .all()
            .await
            .unwrap();
        assert_eq!(status, [("merged".to_owned(),)]);
    })
    .await
    .unwrap();
}
