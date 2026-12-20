//! Chia sẻ ghi chú và sync ngoại tuyến: luồng thay đổi xét chia sẻ như danh sách (ghi chú chia cho mình hiện ra, key
//! "chỉ bản ghi đã chọn" chỉ thấy ghi chú chia cho key), và chia sẻ kết thúc (thu hồi, hết hạn, xoá ghi chú, rút quyền
//! tạm) gửi dấu xoá tới thiết bị của người từng được chia. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::unstable::access::Shares;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::share_tests::{KEY, READ, WRITE, app, call, create, member, share};

/// Id các ghi chú trong luồng thay đổi (sync ngoại tuyến) của `who`, sau `cursor`; kèm con trỏ cuối.
async fn feed(app: &TestApp, who: &str, cursor: Option<&str>) -> (Vec<String>, Option<String>) {
    let uri = match cursor {
        Some(cursor) => format!("/notes/changes?cursor={cursor}"),
        None => "/notes/changes".to_owned(),
    };
    let (status, page) = call(app, "GET", &uri, who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let items = page["data"].as_array().unwrap();
    let ids = items
        .iter()
        .filter(|item| item["deleted"] == json!(false))
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect();
    (ids, items.last().map(|item| item["cursor"].as_str().unwrap().to_owned()))
}

// Sync ngoại tuyến xét chia sẻ như danh sách: ghi chú chia cho mình hiện trong luồng thay đổi — kể cả thiết bị đã
// đồng bộ trước lúc chia (chia sẻ ghi một dòng thay đổi); key "chỉ bản ghi đã chọn" chỉ thấy ghi chú chia cho key.
#[tokio::test]
async fn sync_ngoai_tuyen_xet_chia_se() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let other = create(&app, "north", "north other", tree.a).await;
        let (seen, _) = feed(&app, "south", None).await;
        assert!(seen.is_empty(), "{seen:?}");
        // Thiết bị của `south` đã đồng bộ (con trỏ trước lúc chia; ghi chú của chính nó để có con trỏ).
        let own = create(&app, "south", "south own", tree.b).await;
        let (seen, cursor) = feed(&app, "south", None).await;
        assert_eq!(seen, std::slice::from_ref(&own));

        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (seen, _) = feed(&app, "south", cursor.as_deref()).await;
        assert!(seen.contains(&note), "{seen:?}");
        assert!(!seen.contains(&other), "{seen:?}");
        let (seen, latest) = feed(&app, "south", None).await;
        assert!(seen.contains(&note) && seen.contains(&own) && !seen.contains(&other), "{seen:?}");

        // Key "chỉ bản ghi đã chọn": trước khi chia không thấy gì; chia cho key thì thấy đúng ghi chú đó.
        let (seen, _) = feed(&app, "key", None).await;
        assert!(seen.is_empty(), "{seen:?}");
        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let owner = member(1, tree.a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)]);
        let chosen = [("notes.note".to_owned(), note.parse().unwrap(), "viewer".to_owned())];
        let records = shares.prepare_for_key(&tenant, &owner, &chosen).await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        shares.grant_to_key(&write, &tenant, KEY, &owner, &records, None).await.unwrap();
        write.commit().await.unwrap();
        let (seen, _) = feed(&app, "key", None).await;
        assert_eq!(seen, std::slice::from_ref(&note));
        // Chia cho key cũng ghi dòng thay đổi: thiết bị đã đồng bộ tới sau lần chia trước vẫn nhận ghi chú.
        let (seen, _) = feed(&app, "key", latest.as_deref()).await;
        assert_eq!(seen, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}

/// Ghi chú mà luồng của `who` sau `cursor` báo xoá (bỏ khỏi thiết bị).
async fn dropped(app: &TestApp, who: &str, cursor: &str) -> Vec<String> {
    let (status, page) =
        call(app, "GET", &format!("/notes/changes?cursor={cursor}"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["deleted"] == json!(true))
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Chia cho `south` (người dùng 2), trả id chia sẻ.
async fn share_to_south(
    app: &TestApp,
    note: &str,
    expires_at: Option<autoxide_kernel::time::Timestamp>,
) -> String {
    let body = json!({
        "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
        "subject_id": Uuid::from_u128(2), "relation": "viewer", "expires_at": expires_at,
    });
    let (status, shared) = call(app, "POST", "/kernel/shares", "north", Some(body)).await;
    assert!(status.is_success(), "{shared}");
    shared["data"]["id"].as_str().unwrap().to_owned()
}

// Chia sẻ kết thúc gửi dấu xoá tới thiết bị của người từng được chia: dòng thay đổi cũ của ghi chú (ở nút của chủ)
// không còn tới họ, nên luồng kiểm lại ghi chú từ chia sẻ đã kết thúc / hết hạn sau con trỏ. Thu hồi, hết hạn, chủ xoá
// ghi chú đều vậy; người vẫn đọc được bằng đường khác (chia lại) nhận bản hiện tại, không phải dấu xoá.
#[tokio::test]
async fn chia_se_ket_thuc_gui_dau_xoa_toi_thiet_bi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        create(&app, "south", "south own", tree.b).await;
        let cursor = async || feed(&app, "south", None).await.1.unwrap();

        // Thu hồi.
        let id = share_to_south(&app, &note, None).await;
        let before = cursor().await;
        assert!(feed(&app, "south", Some(&before)).await.0.contains(&note));
        assert!(dropped(&app, "south", &before).await.is_empty());
        let (status, body) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(dropped(&app, "south", &before).await, std::slice::from_ref(&note));
        // Danh sách chia sẻ không còn dòng đã thu hồi; thu hồi lại là 404.
        let uri = format!("/kernel/shares?object_kind=notes.note&object_id={note}");
        let (_, listed) = call(&app, "GET", &uri, "north", None).await;
        assert!(listed["data"].as_array().unwrap().is_empty(), "{listed}");
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Chia lại (dùng lại dòng đã kết thúc): thiết bị nhận bản hiện tại, không dấu xoá.
        share_to_south(&app, &note, None).await;
        let (seen, _) = feed(&app, "south", Some(&before)).await;
        assert!(seen.contains(&note), "{seen:?}");
        assert!(dropped(&app, "south", &before).await.is_empty());

        // Hết hạn: không ai ghi gì lúc hết hạn — luồng vẫn báo xoá. Hạn ghi thẳng về một mốc vừa qua (không đợi giờ
        // thật): như chia sẻ tự hết hạn sau con trỏ.
        let later = autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1);
        share_to_south(&app, &note, Some(later)).await;
        let before = cursor().await;
        assert!(dropped(&app, "south", &before).await.is_empty());
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_shares SET expires_at = :now WHERE tenant_id = :tenant AND object_id = :object")
            .bind("now", autoxide_kernel::time::Timestamp::now())
            .bind("object", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(dropped(&app, "south", &before).await, std::slice::from_ref(&note));

        // Chủ xoá ghi chú: dấu xoá ghi ở nút của chủ không tới `south`; chia sẻ kết thúc theo ghi chú thì tới.
        share_to_south(&app, &note, None).await;
        let before = cursor().await;
        let (status, _) = call(&app, "DELETE", &format!("/notes/{note}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(dropped(&app, "south", &before).await, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}

// Quyền tạm kết thúc sớm: chia sẻ làm bằng nó bị rút, thiết bị người được chia nhận dấu xoá.
#[tokio::test]
async fn rut_quyen_tam_gui_dau_xoa() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        create(&app, "south", "south own", tree.b).await;
        let (status, shared) =
            share(&app, "elevated", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let before = feed(&app, "south", None).await.1.unwrap();
        assert!(feed(&app, "south", Some(&before)).await.0.contains(&note));
        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let actor =
            autoxide_kernel::event::Actor::from(&member(1, tree.a, &[(READ, Scope::Subtree)]));
        let elevated = Uuid::from_u128(6);
        assert_eq!(
            shares.withdraw_temporary(&write, &tenant, actor, &[elevated]).await.unwrap(),
            1
        );
        write.commit().await.unwrap();
        assert_eq!(dropped(&app, "south", &before).await, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}

// Key "chỉ bản ghi đã chọn" của `north` không nhận dấu xoá cho ghi chú chia cho `north` (key chưa từng thấy ghi chú
// đó); `north` thì nhận.
#[tokio::test]
async fn key_chi_ban_ghi_da_chon_khong_nhan_dau_xoa_cua_chu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "south", "south plan", tree.b).await;
        create(&app, "north", "north own", tree.a).await;
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
            "subject_id": Uuid::from_u128(1), "relation": "viewer",
        });
        let (status, shared) = call(&app, "POST", "/kernel/shares", "south", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let before = feed(&app, "north", None).await.1.unwrap();
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "south", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(dropped(&app, "north", &before).await, std::slice::from_ref(&note));
        assert!(dropped(&app, "key", &before).await.is_empty());
    })
    .await
    .unwrap();
}

// Người có rào nút nhận dấu xoá khi chia sẻ lâu năm bị thu hồi, dù dòng thay đổi lúc chia đã bị dọn sau hạn giữ của
// sync: ghi chú đang ở nút trong rào của họ (tra nút hiện tại qua `ShareTarget`), nên thiết bị có thể giữ nó.
#[tokio::test]
async fn thu_hoi_chia_se_lau_nam_van_gui_dau_xoa_qua_rao_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
            "subject_id": Uuid::from_u128(12), "relation": "viewer",
        });
        let (status, shared) = call(&app, "POST", "/kernel/shares", "north", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (seen, before) = feed(&app, "fenced_own", None).await;
        assert_eq!(seen, std::slice::from_ref(&note));
        let before = before.unwrap();
        // Hạn giữ của sync đã qua: worker dọn mọi dòng thay đổi của ghi chú.
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql("DELETE FROM notes_changes WHERE tenant_id = :tenant AND record_id = :record")
            .bind("record", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(dropped(&app, "fenced_own", &before).await, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}

// Chia sẻ lâu năm tự HẾT HẠN (không ai ghi gì lúc hết hạn) và dòng thay đổi của ghi chú đã bị dọn sau hạn giữ của sync:
// người có rào nút vẫn nhận dấu xoá — ghi chú đang ở nút trong rào của họ.
#[tokio::test]
async fn chia_se_lau_nam_het_han_van_gui_dau_xoa_qua_rao_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let later = autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1);
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
            "subject_id": Uuid::from_u128(12), "relation": "viewer", "expires_at": later,
        });
        let (status, shared) = call(&app, "POST", "/kernel/shares", "north", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (seen, before) = feed(&app, "fenced_own", None).await;
        assert_eq!(seen, std::slice::from_ref(&note));
        let before = before.unwrap();
        // Hạn giữ của sync đã qua (worker dọn mọi dòng thay đổi của ghi chú), rồi chia sẻ tự hết hạn.
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql("DELETE FROM notes_changes WHERE tenant_id = :tenant AND record_id = :record")
            .bind("record", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write
            .sql("UPDATE kernel_shares SET expires_at = :now WHERE tenant_id = :tenant AND object_id = :object")
            .bind("now", autoxide_kernel::time::Timestamp::now())
            .bind("object", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(dropped(&app, "fenced_own", &before).await, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}

// Rào nút không để lộ id bản ghi ngoài rào: ghi chú ở nhánh B chia cho người có key gắn nút A (không bao giờ tới thiết
// bị của họ), dòng thay đổi đã bị dọn, chia sẻ kết thúc — luồng của họ không nêu id đó.
#[tokio::test]
async fn rao_nut_khong_lo_id_ngoai_rao() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        // Con trỏ cũ (trước mọi việc dưới đây): key chưa có ghi chú nào nên luồng chưa cho con trỏ.
        let old = (autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_secs(60))
        .as_unix_seconds();
        let before = Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            u64::try_from(old).unwrap(),
            0,
        ));
        let note = create(&app, "south", "south plan", tree.b).await;
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
            "subject_id": Uuid::from_u128(12), "relation": "viewer",
        });
        let (status, shared) = call(&app, "POST", "/kernel/shares", "south", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (seen, _) = feed(&app, "fenced_own", None).await;
        assert!(!seen.contains(&note), "{seen:?}");
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql("DELETE FROM notes_changes WHERE tenant_id = :tenant AND record_id = :record")
            .bind("record", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "south", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let uri = format!("/notes/changes?cursor={before}");
        let (status, page) = call(&app, "GET", &uri, "fenced_own", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(!page.to_string().contains(&note), "{page}");
    })
    .await
    .unwrap();
}

// Đi theo `pagination.next` qua nhiều trang (trang 1 chỉ một mục, dòng thay đổi mới hơn mốc ổn định): chia sẻ thu hồi
// giữa con trỏ và dòng cuối trang vẫn ra dấu xoá, không lọt giữa hai trang.
#[tokio::test]
async fn dau_xoa_khong_lot_giua_hai_trang() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        create(&app, "south", "south own", tree.b).await;
        let id = share_to_south(&app, &note, None).await;
        let before = feed(&app, "south", None).await.1.unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        for title in ["one", "two", "three"] {
            create(&app, "south", title, tree.b).await;
        }
        let mut cursor = before.clone();
        let mut deleted = Vec::new();
        for _ in 0..10 {
            let uri = format!("/notes/changes?cursor={cursor}&limit=1");
            let (status, page) = call(&app, "GET", &uri, "south", None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            for item in page["data"].as_array().unwrap() {
                if item["deleted"] == json!(true) {
                    deleted.push(item["id"].as_str().unwrap().to_owned());
                }
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(next) => cursor = next.to_owned(),
                None => break,
            }
        }
        assert!(deleted.contains(&note), "{deleted:?}");

        // Thiết bị lưu con trỏ sau từng mục (như tài liệu bảo) rồi dừng giữa trang: dừng ở mục nào thì lần sau vẫn nhận
        // dấu xoá — trừ khi đã áp nó trước chỗ dừng. Lùi lúc thu hồi về trước mốc ổn định (10 giây) và lấy con trỏ cũ
        // hơn nó: con trỏ của mục thay đổi (mốc ổn định) khi đó vượt lúc thu hồi, nên đặt dấu xoá sau các mục ấy là mất.
        let now = autoxide_kernel::time::Timestamp::now();
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_shares SET ended_at = :ended WHERE tenant_id = :tenant AND object_id = :object")
            .bind("ended", now - autoxide_kernel::time::Duration::from_secs(60))
            .bind("object", note.parse::<Uuid>().unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let old = (now - autoxide_kernel::time::Duration::from_secs(120)).as_unix_seconds();
        let old = u64::try_from(old).unwrap();
        let old = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, old, 0));
        let (status, page) =
            call(&app, "GET", &format!("/notes/changes?cursor={old}"), "south", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let items = page["data"].as_array().unwrap().clone();
        assert!(items.len() > 1, "{page}");
        for (stop, item) in items.iter().enumerate() {
            let applied = items[..=stop].iter().any(|seen| seen["id"] == json!(note));
            let saved = item["cursor"].as_str().unwrap();
            assert!(applied || dropped(&app, "south", saved).await.contains(&note), "stop {stop}: {page}");
        }
    })
    .await
    .unwrap();
}

// Xoá tài khoản chủ ghi chú, hay xoá vĩnh viễn ghi chú khỏi thùng rác: chia sẻ của ghi chú kết thúc (kể cả ghi chú đang
// trong thùng rác lúc xoá tài khoản), thiết bị của người chỉ được chia (nhánh khác) nhận dấu xoá — dữ liệu của người bị
// xoá không nằm lại trên thiết bị — và luồng thay đổi không còn giữ id người đã xoá.
#[tokio::test]
async fn xoa_tai_khoan_hay_xoa_vinh_vien_gui_dau_xoa() {
    use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};

    // Số chia sẻ còn sống của ghi chú `note` (đọc thẳng bảng: dấu xoá trong luồng còn có thể đến từ lúc vào thùng rác,
    // nên chỉ luồng thì không chứng minh được chia sẻ đã kết thúc).
    async fn live(app: &TestApp, note: &str) -> usize {
        let sql = "SELECT id FROM kernel_shares WHERE tenant_id = :tenant AND object_id = :object AND ended_at IS NULL";
        let rows: Vec<(Uuid,)> = app
            .default_tenant()
            .db()
            .read_latest()
            .sql(sql)
            .bind("object", note.parse::<Uuid>().unwrap())
            .all()
            .await
            .unwrap();
        rows.len()
    }

    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        create(&app, "south", "south own", tree.b).await;

        // Xoá vĩnh viễn từ thùng rác: vào thùng rác giữ chia sẻ, xoá vĩnh viễn thì kết thúc nó.
        let purged = create(&app, "north", "north purged", tree.a).await;
        share_to_south(&app, &purged, None).await;
        let before = feed(&app, "south", None).await.1.unwrap();
        let (status, _) = call(&app, "DELETE", &format!("/notes/{purged}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(live(&app, &purged).await, 1);
        let (status, body) =
            call(&app, "DELETE", &format!("/notes/trash/{purged}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(live(&app, &purged).await, 0);
        assert_eq!(dropped(&app, "south", &before).await, std::slice::from_ref(&purged));

        // Xoá tài khoản chủ (`north`, user 1): một ghi chú còn sống, một ghi chú đang trong thùng rác.
        let note = create(&app, "north", "north plan", tree.a).await;
        share_to_south(&app, &note, None).await;
        let trashed = create(&app, "north", "north trashed", tree.a).await;
        share_to_south(&app, &trashed, None).await;
        let (status, _) = call(&app, "DELETE", &format!("/notes/{trashed}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let before = feed(&app, "south", None).await.1.unwrap();
        assert_eq!((live(&app, &note).await, live(&app, &trashed).await), (1, 1));
        let service = crate::service::NoteService::new(
            Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(1)}}),
        );
        service.handle(&deleted).await.unwrap();
        assert_eq!((live(&app, &note).await, live(&app, &trashed).await), (0, 0));
        // Con trỏ thiết bị không vượt mốc ổn định (10 giây): dấu xoá của ghi chú trên có thể đến lại — vô hại.
        let marks = dropped(&app, "south", &before).await;
        assert!(marks.contains(&note) && marks.contains(&trashed), "{marks:?}");
        // Luồng thay đổi không giữ id người đã xoá.
        let sql = "SELECT id FROM notes_changes WHERE tenant_id = :tenant AND owner_id = :owner";
        let kept: Vec<(Uuid,)> = app
            .default_tenant()
            .db()
            .read_latest()
            .sql(sql)
            .bind("owner", Uuid::from_u128(1))
            .all()
            .await
            .unwrap();
        assert!(kept.is_empty(), "{kept:?}");
    })
    .await
    .unwrap();
}

// Kết thúc hàng loạt (một lệnh, cùng một `ended_at`) nhiều chia sẻ hơn một trang: trang không quá `limit` mục, đi theo
// `pagination.next` hay theo con trỏ của mục cuối thì nhận đủ dấu xoá, không lặp vô hạn, không sót — con trỏ keyset
// (lúc kết thúc, id chia sẻ).
#[tokio::test]
async fn ket_thuc_hang_loat_vuot_mot_trang() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        create(&app, "south", "south own", tree.b).await;
        let mut notes = Vec::new();
        for index in 0..7 {
            let note = create(&app, "north", &format!("north {index}"), tree.a).await;
            let (status, shared) =
                share(&app, "elevated", &note, "user", Uuid::from_u128(2), "viewer").await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            notes.push(note);
        }
        let before = feed(&app, "south", None).await.1.unwrap();
        // Rút quyền tạm của `elevated`: một câu kết thúc cả bảy chia sẻ, cùng một `ended_at`.
        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let actor = autoxide_kernel::event::Actor::system();
        let withdrawn =
            shares.withdraw_temporary(&write, &tenant, actor, &[Uuid::from_u128(6)]).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(withdrawn, 7);

        // Trang 3 mục, đi theo con trỏ mỗi trang cho (`next`, hay mục cuối khi hết).
        let walk = async |start: &str, by_item: bool| {
            let mut cursor = start.to_owned();
            let mut marks = Vec::new();
            let mut last = start.to_owned();
            for _ in 0..20 {
                let uri = format!("/notes/changes?cursor={cursor}&limit=3");
                let (status, page) = call(&app, "GET", &uri, "south", None).await;
                assert_eq!(status, StatusCode::OK, "{page}");
                let items = page["data"].as_array().unwrap();
                assert!(items.len() <= 3, "{page}");
                for item in items.iter().filter(|item| item["deleted"] == json!(true)) {
                    marks.push(item["id"].as_str().unwrap().to_owned());
                }
                if let Some(item) = items.last() {
                    last = item["cursor"].as_str().unwrap().to_owned();
                }
                // Hết trang (`next` rỗng) thì dừng; không thì đi tiếp bằng `next`, hay bằng con trỏ của mục cuối.
                let Some(next) = page["pagination"]["next_cursor"].as_str() else {
                    return (marks, last);
                };
                cursor = if by_item {
                    items.last().unwrap()["cursor"].as_str().unwrap().to_owned()
                } else {
                    next.to_owned()
                };
            }
            panic!("không dừng: {marks:?}");
        };
        // Vừa kết thúc (chưa qua mốc ổn định, 10 giây): gửi ngay phần vừa chỗ, trang không quá 3 mục, dừng được; phần dư
        // tới khi qua mốc.
        let (marks, last) = walk(&before, false).await;
        assert!(!marks.is_empty() && marks.iter().all(|mark| notes.contains(mark)), "{marks:?}");
        // Con trỏ thiết bị lưu sau lần này (mục cuối) chưa đi qua lúc kết thúc của phần CHƯA gửi: lần đồng bộ sau (khi qua
        // mốc) vẫn đọc được chúng. Không phụ thuộc giờ: chỉ xét các ghi chú chưa nhận dấu xoá.
        let ended_nanos: i128 = last.split('.').nth(1).unwrap().parse().unwrap();
        let rows: Vec<(Uuid, autoxide_kernel::time::Timestamp)> = tenant
            .db()
            .read_latest()
            .sql("SELECT object_id, ended_at FROM kernel_shares WHERE tenant_id = :tenant AND ended_at IS NOT NULL")
            .all()
            .await
            .unwrap();
        for (note, at) in rows.iter().filter(|(note, _)| !marks.contains(&note.to_string())) {
            assert!(i128::from(at.as_unix_micros()) * 1000 >= ended_nanos, "{note}: {last}");
        }
        // Lùi lúc kết thúc về trước mốc ổn định: phân trang keyset đi qua cả bảy — theo `next` hay theo con trỏ của mục
        // cuối mỗi trang đều nhận đủ.
        let ended = autoxide_kernel::time::Timestamp::now() - autoxide_kernel::time::Duration::from_secs(60);
        let write = tenant.db().begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_shares SET ended_at = :ended WHERE tenant_id = :tenant AND ended_at IS NOT NULL")
            .bind("ended", ended)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let old = (ended - autoxide_kernel::time::Duration::from_secs(60)).as_unix_seconds();
        let old = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, u64::try_from(old).unwrap(), 0));
        for by_item in [false, true] {
            let (marks, _) = walk(&old.to_string(), by_item).await;
            for note in &notes {
                assert!(marks.contains(note), "{note} thiếu ({by_item}): {marks:?}");
            }
        }
    })
    .await
    .unwrap();
}

// Nút của cả lô ghi chú một câu (`ShareTarget::targets`, luồng đồng bộ dùng cho rào nút): trả đúng ghi chú còn có, cùng
// kết quả như hỏi từng cái; id không có bị bỏ.
#[tokio::test]
async fn nut_cua_lo_ghi_chu_mot_cau() {
    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::unstable::access::ShareTarget as _;
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let a = create(&app, "north", "north a", tree.a).await.parse::<Uuid>().unwrap();
        let b = create(&app, "north", "north b", tree.a).await.parse::<Uuid>().unwrap();
        let service = crate::service::NoteService::new(
            Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let tenant = app.default_tenant();
        let mut found = service.targets(&tenant, &[a, Uuid::now_v7(), b]).await.unwrap();
        found.sort_by_key(|(id, _)| *id);
        let mut expected = vec![
            (a, service.target(&tenant, a).await.unwrap().unwrap()),
            (b, service.target(&tenant, b).await.unwrap().unwrap()),
        ];
        expected.sort_by_key(|(id, _)| *id);
        assert_eq!(found, expected);
        assert!(service.targets(&tenant, &[]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
