//! Thùng rác của ghi chú — mẫu cho module khác bật xoá mềm: xoá vào thùng rác, danh sách thùng rác, khôi phục, xoá
//! vĩnh viễn (REST và MCP cùng service), job dọn sau hạn giữ, dữ liệu cá nhân và hạn mức với ghi chú trong thùng rác.
//! Chạy trên database gate đang chọn (SQLite và Postgres).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::UsageCounter as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Note;
use crate::tests::{ADA, app, events, mcp, rest};

fn id_of(value: &Value) -> String {
    value["data"]["id"].as_str().unwrap().to_owned()
}

/// Xoá → thùng rác (không còn ở danh sách, tên được giải phóng); khôi phục; xoá vĩnh viễn — qua REST và MCP, mỗi lệnh
/// một event.
#[tokio::test]
async fn xoa_vao_thung_rac_khoi_phuc_va_xoa_vinh_vien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) = rest(&app, "POST", "", "ada", Some(json!({"title": "Plan"}))).await;
        let id = id_of(&created);

        let (status, _) = rest(&app, "DELETE", &format!("/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, listed) = rest(&app, "GET", "", "ada", None).await;
        assert_eq!(listed["data"], json!([]));
        // Xoá lần nữa: đã ở thùng rác, như không có.
        let (status, _) = rest(&app, "DELETE", &format!("/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, trash) = rest(&app, "GET", "/trash", "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{trash}");
        assert_eq!(trash["data"][0]["note"]["id"], json!(id));
        assert_eq!(trash["data"][0]["trash"]["deleted_by"], json!(ADA));
        let deleted_at: Timestamp =
            serde_json::from_value(trash["data"][0]["trash"]["deleted_at"].clone()).unwrap();
        let purge_after: Timestamp =
            serde_json::from_value(trash["data"][0]["trash"]["purge_after"].clone()).unwrap();
        assert_eq!(purge_after, deleted_at + Duration::from_days(30));
        // Người khác không thấy thùng rác của ada.
        let (_, theirs) = rest(&app, "GET", "/trash", "bob", None).await;
        assert_eq!(theirs["data"], json!([]));
        // Chỉ đọc: không khôi phục được.
        let (status, _) = rest(&app, "POST", &format!("/{id}/restore"), "bob", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Ghi chú trong thùng rác không giữ tên; khôi phục khi tên đã bị lấy thì 409.
        let (status, again) = rest(&app, "POST", "", "ada", Some(json!({"title": "Plan"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{again}");
        let (status, problem) = rest(&app, "POST", &format!("/{id}/restore"), "ada", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("notes.title_taken"))
        );
        let (status, _) = rest(&app, "DELETE", &format!("/{}", id_of(&again)), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // MCP: danh sách thùng rác, khôi phục, xoá vĩnh viễn — cùng service.
        let ada = mcp(&app, "ada").await;
        let listed = ada.call_tool(tool("notes.list_trashed_notes", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"].as_array().unwrap().len(), 2, "{listed}");
        assert!(listed["pagination"].is_object());
        let restored = ada.call_tool(tool("notes.restore_note", json!({"id": id}))).await.unwrap();
        assert_eq!(restored.structured_content.unwrap()["data"]["title"], "Plan");
        let (status, got) = rest(&app, "GET", &format!("/{id}"), "ada", None).await;
        assert_eq!((status, got["data"]["id"].as_str()), (StatusCode::OK, Some(id.as_str())));
        // Ghi chú còn sống: không xoá vĩnh viễn được (phải vào thùng rác trước).
        let (status, _) = rest(&app, "DELETE", &format!("/trash/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let purged =
            ada.call_tool(tool("notes.purge_note", json!({"id": id_of(&again)}))).await.unwrap();
        assert_eq!(purged.is_error, Some(false));
        rest(&app, "DELETE", &format!("/{id}"), "ada", None).await;
        let (status, _) = rest(&app, "DELETE", &format!("/trash/{id}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = rest(&app, "POST", &format!("/{id}/restore"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, trash) = rest(&app, "GET", "/trash", "ada", None).await;
        assert_eq!(trash["data"], json!([]));
        let count = app.default_tenant().db().read().find::<Note>().with_deleted().count().await;
        assert_eq!(count.unwrap(), 0);

        assert_eq!(
            events(app.database()).await,
            [
                "notes.note_created",
                "notes.note_deleted",
                "notes.note_created",
                "notes.note_deleted",
                "notes.note_restored",
                "notes.note_purged",
                "notes.note_deleted",
                "notes.note_purged",
            ]
        );
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Job dọn của kernel xoá vĩnh viễn ghi chú nằm trong thùng rác quá hạn giữ (event `notes.note_purged`), giữ ghi chú
/// mới vào thùng rác và ghi chú sống; chạy lại không làm gì thêm.
#[tokio::test]
async fn job_don_thung_rac_sau_han_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut ids = Vec::new();
        for title in ["old", "recent", "live"] {
            let (_, created) = rest(&app, "POST", "", "ada", Some(json!({"title": title}))).await;
            ids.push(id_of(&created));
        }
        for id in &ids[..2] {
            rest(&app, "DELETE", &format!("/{id}"), "ada", None).await;
        }
        // Đưa ghi chú "old" về 31 ngày trước (quá hạn giữ mặc định 30 ngày).
        let tenant = app.default_tenant();
        let old: uuid::Uuid = ids[0].parse().unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        let long_ago = Some(Timestamp::now() - Duration::from_days(31));
        let moved = tx
            .update::<Note>()
            .set(Note::DELETED_AT, long_ago)
            .filter(Note::ID.eq(old))
            .only_deleted()
            .exec()
            .await
            .unwrap();
        assert_eq!(moved, 1);
        tx.commit().await.unwrap();

        app.run_jobs().await.unwrap();
        let left = tenant.db().read().find::<Note>().with_deleted().all().await.unwrap();
        let mut titles: Vec<&str> = left.iter().map(|note| note.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["live", "recent"]);
        assert_eq!(
            events(app.database()).await.last().map(String::as_str),
            Some("notes.note_purged")
        );
        let before = events(app.database()).await.len();
        app.run_jobs().await.unwrap();
        assert_eq!(events(app.database()).await.len(), before);
    })
    .await
    .unwrap();
}

/// Ghi chú trong thùng rác: vẫn có trong bản xuất dữ liệu cá nhân (kèm `deleted_at`), bị xoá cùng tài khoản, và vẫn
/// tính vào hạn mức số ghi chú tới khi xoá vĩnh viễn.
#[tokio::test]
async fn thung_rac_voi_du_lieu_ca_nhan_va_han_muc() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};

    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for title in ["kept", "trashed"] {
            rest(&app, "POST", "", "ada", Some(json!({"title": title}))).await;
        }
        let (_, listed) = rest(&app, "GET", "", "ada", None).await;
        let trashed = listed["data"][0]["id"].as_str().unwrap().to_owned();
        rest(&app, "DELETE", &format!("/{trashed}"), "ada", None).await;
        assert_eq!(crate::service::NoteCounter.count(&tenant).await.unwrap(), 2);

        let exported = app.modules().personal_data().export(&tenant, ADA).await.unwrap();
        let notes = exported["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2, "{exported:?}");
        let deleted: Vec<bool> = notes.iter().map(|note| !note["deleted_at"].is_null()).collect();
        assert_eq!(deleted.iter().filter(|trashed| **trashed).count(), 1);

        let service = crate::service::NoteService::new(
            autoxide_kernel::event::Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ADA}}),
        );
        // Chỉ còn ghi chú trong thùng rác vẫn là đang giữ dữ liệu; người đưa ghi chú của Ada vào thùng rác cũng vậy.
        let boss = Uuid::from_u128(0xb055);
        let transaction = tenant.db().begin_write().await.unwrap();
        let live = transaction.update::<Note>().set(Note::DELETED_AT, Some(Timestamp::now()));
        live.set(Note::DELETED_BY, Some(boss)).exec().await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(app.people_with_data(&tenant).await.unwrap(), [ADA, boss]);
        service.handle(&deleted).await.unwrap();
        let left = tenant.db().read().find::<Note>().with_deleted().count().await.unwrap();
        assert_eq!(left, 0, "the trash goes with the account");
        assert!(app.people_with_data(&tenant).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

fn standalone() -> std::sync::Arc<crate::service::NoteService> {
    std::sync::Arc::new(crate::service::NoteService::new(
        autoxide_kernel::event::Outbox::standalone("notes", crate::events::all()),
        Default::default(),
        autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
        autoxide_kernel::db::trash::Trash::standalone(),
    ))
}

/// Nhiều lệnh khôi phục cùng lúc một ghi chú: đúng một lệnh thành công, các lệnh khác 404; khôi phục chạy cùng job
/// dọn: hoặc ghi chú sống lại (không có event `notes.note_purged`), hoặc bị xoá vĩnh viễn (khôi phục 404) — không bao
/// giờ cả hai. Trên cả hai database.
#[tokio::test]
async fn khoi_phuc_dong_thoi_va_xen_voi_job_don() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = standalone();
        let note =
            crate::service::NewNote { title: "Race".into(), body: String::new(), org_id: None };
        let note = service.create(&tenant, &crate::tests::own(ADA), note).await.unwrap();
        service.delete(&tenant, &crate::tests::own(ADA), note.id).await.unwrap();

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let (service, tenant) = (service.clone(), tenant.clone());
                tokio::spawn(async move {
                    service.restore(&tenant, &crate::tests::own(ADA), note.id).await
                })
            })
            .collect();
        let mut restored = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => restored += 1,
                Err(error) => assert_eq!(error.code(), "notes.note_not_found"),
            }
        }
        assert_eq!(restored, 1);

        // Khôi phục và job dọn chạy cùng lúc, mốc dọn ở tương lai (ghi chú đã quá hạn).
        service.delete(&tenant, &crate::tests::own(ADA), note.id).await.unwrap();
        let later = Timestamp::now() + Duration::from_days(1);
        let (purger, restorer) = (service.clone(), service.clone());
        let (t1, t2) = (tenant.clone(), tenant.clone());
        let purge = tokio::spawn(async move {
            autoxide_kernel::db::trash::Purge::purge(&*purger, &t1, &[note.id], later).await
        });
        let restore =
            tokio::spawn(
                async move { restorer.restore(&t2, &crate::tests::own(ADA), note.id).await },
            );
        purge.await.unwrap().unwrap();
        let restore = restore.await.unwrap();
        let latest = tenant.db().read_latest();
        let live = latest.find::<Note>().filter(Note::ID.eq(note.id)).exists().await.unwrap();
        let purged = events(app.database()).await.iter().any(|name| name == "notes.note_purged");
        assert_eq!(live, restore.is_ok());
        assert_ne!(live, purged, "a live note never has a purge event");
    })
    .await
    .unwrap();
}

/// Bộ đếm hạn mức đọc bản vừa commit: chạy ngay sau gộp khách, bản sao trễ sẽ đếm thiếu.
#[tokio::test]
async fn bo_dem_han_muc_doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        test.freeze_reads(app.database()).await.unwrap();
        for title in ["one", "two"] {
            rest(&app, "POST", "", "ada", Some(json!({"title": title}))).await;
        }
        assert_eq!(crate::service::NoteCounter.count(&tenant).await.unwrap(), 2);
    })
    .await
    .unwrap();
}

/// Chia sẻ (kể cả `editor`) không mở thùng rác: ghi chú đã xoá không còn trong tầm người được chia — không liệt kê, không
/// khôi phục, không xoá vĩnh viễn được — và có lại khi chủ khôi phục. API key chỉ bản ghi đã chọn cũng vậy.
#[tokio::test]
async fn chia_se_khong_mo_thung_rac() {
    use crate::share_tests::{app, call, choose_for_key, create, share};

    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let south = uuid::Uuid::from_u128(2);
        let (status, shared) = share(&app, "north", &note, "user", south, "editor").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        choose_for_key(&app, &tree, &note, "editor").await;
        let one = format!("/notes/{note}");
        for who in ["south", "key"] {
            assert_eq!(call(&app, "GET", &one, who, None).await.0, StatusCode::OK, "{who}");
        }
        assert_eq!(call(&app, "DELETE", &one, "north", None).await.0, StatusCode::NO_CONTENT);

        for who in ["south", "key"] {
            let (status, trash) = call(&app, "GET", "/notes/trash?count=true", who, None).await;
            assert_eq!(status, StatusCode::OK, "{trash}");
            assert_eq!((&trash["data"], &trash["pagination"]["total"]), (&json!([]), &json!(0)));
            for (method, path) in [
                ("POST", format!("/notes/{note}/restore")),
                ("DELETE", format!("/notes/trash/{note}")),
            ] {
                let (status, refused) = call(&app, method, &path, who, None).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{who} {method}: {refused}");
                assert_eq!(refused["code"], "notes.note_not_found");
            }
        }
        // Người có phạm vi thấy; khôi phục thì chia sẻ còn nguyên.
        let (_, trash) = call(&app, "GET", "/notes/trash", "north", None).await;
        assert_eq!(trash["data"][0]["note"]["id"], json!(note));
        let restore = format!("/notes/{note}/restore");
        assert_eq!(call(&app, "POST", &restore, "north", None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", &one, "south", None).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người đã đưa ghi chú của người khác vào thùng rác: ghi chú còn, ID của họ ở `deleted_by` thì không;
/// dấu của người khác giữ nguyên. Nhận lại event cũng không sao.
#[tokio::test]
async fn xoa_tai_khoan_bo_dau_nguoi_dua_vao_thung_rac() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};

    use crate::share_tests::{app, call, create};

    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let by_north = create(&app, "elevated", "one", tree.a).await;
        let by_owner = create(&app, "elevated", "two", tree.a).await;
        for (who, id) in [("north", &by_north), ("elevated", &by_owner)] {
            let (status, _) = call(&app, "DELETE", &format!("/notes/{id}"), who, None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        let tenant = app.default_tenant();
        let north = uuid::Uuid::from_u128(1);
        let event = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": north}}),
        );
        for _ in 0..2 {
            standalone().handle(&event).await.unwrap();
            let read = tenant.db().read_latest();
            let notes = read.find::<Note>().only_deleted().order_asc(Note::ID).all().await.unwrap();
            let marks: Vec<_> = notes.iter().map(|note| note.deleted_by).collect();
            assert_eq!(marks, [None, Some(uuid::Uuid::from_u128(6))]);
        }
    })
    .await
    .unwrap();
}
