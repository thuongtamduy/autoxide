//! Con trỏ của luồng thay đổi: mọi trang (kể cả rỗng) mang `pagination.resume_cursor`; lần gọi không con trỏ (thiết bị
//! vừa tải danh sách) cũng nhận dấu xoá của chia sẻ đã kết thúc trong hạn giữ; đi theo `next_cursor` từ lần không con
//! trỏ không bỏ dòng thay đổi; không con trỏ nào nêu id hay lúc kết thúc của chia sẻ bị rào nút lọc. SQLite và Postgres.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::share_tests::{app, call, create, share};

/// Một trang luồng thay đổi của `who`.
async fn page(app: &TestApp, who: &str, cursor: Option<&str>, limit: u32) -> Value {
    let uri = match cursor {
        Some(cursor) => format!("/notes/changes?limit={limit}&cursor={cursor}"),
        None => format!("/notes/changes?limit={limit}"),
    };
    let (status, page) = call(app, "GET", &uri, who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page
}

/// Lùi lúc kết thúc của mọi chia sẻ đã kết thúc về trước mốc ổn định (phần đi theo keyset).
async fn settle_endings(app: &TestApp) {
    let write = app.default_tenant().db().begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_shares SET ended_at = :at WHERE tenant_id = :tenant AND ended_at IS NOT NULL")
        .bind("at", Timestamp::now() - Duration::from_secs(60))
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// UUIDv7 của 2 phút trước: con trỏ cũ (trước mọi việc của test).
fn old_cursor() -> String {
    let old = (Timestamp::now() - Duration::from_mins(2)).as_unix_seconds();
    Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, u64::try_from(old).unwrap(), 0))
        .to_string()
}

/// Đi theo `next_cursor` từ `cursor` (trang `limit` mục); trả (mọi mục, mọi con trỏ đã thấy: của mục, `next_cursor`,
/// `resume_cursor`).
async fn walk(
    app: &TestApp,
    who: &str,
    cursor: Option<String>,
    limit: u32,
) -> (Vec<Value>, Vec<String>) {
    let (mut items, mut cursors) = (Vec::new(), Vec::new());
    let mut cursor = cursor;
    for _ in 0..50 {
        let page = page(app, who, cursor.as_deref(), limit).await;
        for item in page["data"].as_array().unwrap() {
            cursors.push(item["cursor"].as_str().unwrap().to_owned());
            items.push(item.clone());
        }
        let resume = page["pagination"]["resume_cursor"].as_str();
        cursors.push(
            resume.unwrap_or_else(|| panic!("mọi trang có resume_cursor: {page}")).to_owned(),
        );
        match page["pagination"]["next_cursor"].as_str() {
            Some(next) => {
                cursors.push(next.to_owned());
                cursor = Some(next.to_owned());
            }
            None => return (items, cursors),
        }
    }
    panic!("luồng thay đổi không dừng");
}

fn marks(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter(|item| item["deleted"] == json!(true))
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

// Trang rỗng vẫn có `resume_cursor`; đi tiếp từ nó thì nhận ghi chú được chia sau đó, rồi dấu xoá khi chia sẻ kết thúc.
#[tokio::test]
async fn trang_rong_van_co_con_tro_tiep_tuc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let empty = page(&app, "south", None, 100).await;
        assert!(empty["data"].as_array().unwrap().is_empty(), "{empty}");
        assert!(empty["pagination"]["next_cursor"].is_null(), "{empty}");
        let resume = empty["pagination"]["resume_cursor"].as_str().unwrap().to_owned();

        let note = create(&app, "north", "north plan", tree.a).await;
        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let next = page(&app, "south", Some(&resume), 100).await;
        let seen: Vec<&str> = next["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect();
        assert_eq!(seen, [note.as_str()], "{next}");
        let resume = next["pagination"]["resume_cursor"].as_str().unwrap().to_owned();

        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (items, _) = walk(&app, "south", Some(resume), 100).await;
        assert_eq!(marks(&items), std::slice::from_ref(&note), "{items:?}");
    })
    .await
    .unwrap();
}

// Thiết bị tải danh sách (thấy ghi chú được chia), chia sẻ kết thúc — vừa xong hay đã lâu (qua mốc ổn định) — rồi
// thiết bị mới gọi luồng thay đổi lần đầu (không con trỏ): vẫn nhận dấu xoá.
#[tokio::test]
async fn khong_con_tro_van_nhan_dau_xoa_chia_se_ket_thuc_sau_khi_tai_danh_sach() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (status, list) = call(&app, "GET", "/notes", "south", None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert!(list.to_string().contains(&note), "{list}");
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (items, _) = walk(&app, "south", None, 100).await;
        assert_eq!(marks(&items), std::slice::from_ref(&note), "vừa kết thúc: {items:?}");
        settle_endings(&app).await;
        let (items, _) = walk(&app, "south", None, 100).await;
        assert_eq!(marks(&items), std::slice::from_ref(&note), "đã qua mốc ổn định: {items:?}");
    })
    .await
    .unwrap();
}

// Không con trỏ, trang đầy dấu xoá (đã qua mốc): đi theo `next_cursor` — hay dừng sau từng mục rồi đi tiếp từ con trỏ
// của mục — vẫn nhận mọi ghi chú của chính mình (dòng thay đổi), không bỏ dòng nào.
#[tokio::test]
async fn khong_con_tro_di_theo_next_khong_bo_dong_thay_doi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let mut own = Vec::new();
        for index in 0..3 {
            own.push(create(&app, "south", &format!("south {index}"), tree.b).await);
        }
        let mut gone = Vec::new();
        for index in 0..3 {
            let note = create(&app, "north", &format!("north {index}"), tree.a).await;
            let (status, shared) =
                share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            let id = shared["data"]["id"].as_str().unwrap();
            let (status, _) =
                call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            gone.push(note);
        }
        settle_endings(&app).await;
        let alive = |items: &[Value]| -> Vec<String> {
            let mut seen: Vec<String> = items
                .iter()
                .filter(|item| item["deleted"] == json!(false))
                .map(|item| item["id"].as_str().unwrap().to_owned())
                .collect();
            seen.sort();
            seen.dedup();
            seen
        };
        let mut expected = own.clone();
        expected.sort();
        let (items, _) = walk(&app, "south", None, 2).await;
        assert_eq!(alive(&items), expected, "theo next: {items:?}");
        let mut got = marks(&items);
        got.sort();
        let mut want = gone.clone();
        want.sort();
        assert_eq!(got, want, "{items:?}");

        // Dừng sau mục đầu (dấu xoá; trang đầu không có chỗ cho dòng thay đổi), đi tiếp từ con trỏ của mục đó: vẫn nhận mọi
        // ghi chú của mình — con trỏ của mục chưa vượt dòng thay đổi nào.
        let first = page(&app, "south", None, 2).await;
        let item = &first["data"][0];
        assert_eq!(item["deleted"], json!(true), "{first}");
        let (items, _) =
            walk(&app, "south", Some(item["cursor"].as_str().unwrap().to_owned()), 100).await;
        assert_eq!(alive(&items), expected, "theo con trỏ của mục: {items:?}");
    })
    .await
    .unwrap();
}

// Rào nút: chia sẻ tới `fenced_own` của ghi chú ngoài rào (nhánh B) kết thúc, xen giữa một chia sẻ của ghi chú trong
// rào: không con trỏ nào (của mục, `next_cursor`, `resume_cursor`) nêu id hay lúc kết thúc của chia sẻ ngoài rào; dấu
// xoá của ghi chú trong rào vẫn tới.
#[tokio::test]
async fn con_tro_khong_lo_chia_se_bi_rao_loc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let mut outside = Vec::new();
        let mut inside = String::new();
        for (index, (who, org)) in
            [("south", tree.b), ("north", tree.a), ("south", tree.b), ("south", tree.b)].into_iter().enumerate()
        {
            let note = create(&app, who, &format!("note {index}"), org).await;
            let body = json!({
                "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
                "subject_id": Uuid::from_u128(12), "relation": "viewer",
            });
            let (status, shared) = call(&app, "POST", "/kernel/shares", who, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            let id = shared["data"]["id"].as_str().unwrap().to_owned();
            let (status, _) = call(&app, "DELETE", &format!("/kernel/shares/{id}"), who, None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            if who == "north" {
                inside = note;
            } else {
                outside.push(id);
            }
        }
        // Mỗi chia sẻ một lúc kết thúc riêng (đã qua mốc ổn định): con trỏ lộ chia sẻ nào thì thấy ngay.
        let ids: Vec<(Uuid,)> = app
            .default_tenant()
            .db()
            .read_latest()
            .sql("SELECT id FROM kernel_shares WHERE tenant_id = :tenant AND ended_at IS NOT NULL")
            .all()
            .await
            .unwrap();
        let write = app.default_tenant().db().begin_write().await.unwrap();
        for (index, (id,)) in ids.iter().enumerate() {
            let at = Timestamp::now() - Duration::from_secs(60 + i64::try_from(index).unwrap());
            write
                .sql("UPDATE kernel_shares SET ended_at = :at WHERE tenant_id = :tenant AND id = :id")
                .bind("at", at)
                .bind("id", *id)
                .execute()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let ended: Vec<(Uuid, Timestamp)> = app
            .default_tenant()
            .db()
            .read_latest()
            .sql("SELECT id, ended_at FROM kernel_shares WHERE tenant_id = :tenant AND ended_at IS NOT NULL")
            .all()
            .await
            .unwrap();
        for start in [None, Some(old_cursor())] {
            for limit in [1, 2, 100] {
                let (items, cursors) = walk(&app, "fenced_own", start.clone(), limit).await;
                assert_eq!(marks(&items), std::slice::from_ref(&inside), "{items:?}");
                for (id, at) in &ended {
                    if !outside.contains(&id.to_string()) {
                        continue;
                    }
                    for cursor in &cursors {
                        // Lúc kết thúc trong con trỏ (nano giây) so theo micro giây, độ chính xác của mọi giá trị đọc ra.
                        let nanos: i128 = cursor.split('.').nth(1).unwrap().parse().unwrap();
                        assert!(
                            !cursor.contains(&id.to_string())
                                && nanos.div_euclid(1000) != i128::from(at.as_unix_micros()),
                            "con trỏ lộ chia sẻ ngoài rào {id} ({at:?}): {cursor}"
                        );
                    }
                }
            }
        }
    })
    .await
    .unwrap();
}

// Con trỏ của lần đồng bộ đầu (chưa qua dòng thay đổi nào) có vị trí chia sẻ kết thúc trước lần tách / gộp khách: 410
// như mọi con trỏ cũ hơn mốc — danh sách thiết bị đã tải cũ hơn mốc. Con trỏ lấy sau mốc thì dùng được.
#[tokio::test]
async fn con_tro_dau_truoc_tach_gop_khach_het_han() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        settle_endings(&app).await;
        let first = page(&app, "south", None, 1).await;
        let cursor = first["data"][0]["cursor"].as_str().unwrap().to_owned();
        assert!(cursor.starts_with("00000000-0000-0000-0000-000000000000."), "{cursor}");

        // Mốc tách / gộp khách (như bước `relocation` ghi).
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql(
                "INSERT INTO notes_changes (tenant_id, id, resource, record_id, org_id, owner_id, deleted, changed_at) \
                 VALUES (:tenant, :id, '~reset', :run, NULL, NULL, :deleted, :at)",
            )
            .bind("id", Uuid::now_v7())
            .bind("run", Uuid::now_v7())
            .bind("deleted", true)
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let uri = format!("/notes/changes?cursor={cursor}");
        let (status, gone) = call(&app, "GET", &uri, "south", None).await;
        assert_eq!(status, StatusCode::GONE, "{gone}");
        assert_eq!(gone["code"], "sync_cursor_expired", "{gone}");
        let fresh = page(&app, "south", None, 100).await;
        let resume = fresh["pagination"]["resume_cursor"].as_str().unwrap();
        page(&app, "south", Some(resume), 100).await;
    })
    .await
    .unwrap();
}

// Sau lần tách / gộp khách, lần gọi không con trỏ không đưa ra vị trí trước mốc (chia sẻ kết thúc trước mốc đã phản
// ánh trong danh sách tải sau mốc): đi theo `next_cursor` từng mục một không gặp 410.
#[tokio::test]
async fn khong_con_tro_sau_tach_gop_khach_khong_tra_vi_tri_truoc_moc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        for index in 0..3 {
            let note = create(&app, "north", &format!("north {index}"), tree.a).await;
            let (status, shared) =
                share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            let id = shared["data"]["id"].as_str().unwrap();
            let (status, _) =
                call(&app, "DELETE", &format!("/kernel/shares/{id}"), "north", None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        settle_endings(&app).await;
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .sql(
                "INSERT INTO notes_changes (tenant_id, id, resource, record_id, org_id, owner_id, deleted, changed_at) \
                 VALUES (:tenant, :id, '~reset', :run, NULL, NULL, :deleted, :at)",
            )
            .bind("id", Uuid::now_v7())
            .bind("run", Uuid::now_v7())
            .bind("deleted", true)
            .bind("at", Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // `walk` đòi 200 ở mọi trang.
        let (items, cursors) = walk(&app, "south", None, 1).await;
        assert!(marks(&items).is_empty(), "{items:?}");
        for cursor in cursors {
            page(&app, "south", Some(&cursor), 1).await;
        }
    })
    .await
    .unwrap();
}

// Dòng thay đổi cũ hơn hạn giữ mà worker chưa dọn (dọn theo giờ): lần gọi không con trỏ không đưa ra con trỏ sắp quá
// hạn — đi theo `next_cursor` từng mục một, mọi con trỏ dùng được (không 410).
#[tokio::test]
async fn khong_con_tro_bo_dong_sat_het_han_giu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "south", "south plan", tree.b).await;
        let note: Uuid = note.parse().unwrap();
        let write = app.default_tenant().db().begin_write().await.unwrap();
        // Quá hạn giữ mặc định (30 ngày) vài phút (chưa tới lượt dọn), và trong giờ đầu của hạn giữ (sát mép).
        for minutes in [-30, -20, -10, 10, 20, 30] {
            let at = Timestamp::now() - Duration::from_hours(24 * 30) - Duration::from_mins(minutes);
            let seconds = u64::try_from(at.as_unix_seconds()).unwrap();
            let id = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0));
            write
                .sql(
                    "INSERT INTO notes_changes (tenant_id, id, resource, record_id, org_id, owner_id, deleted, changed_at) \
                     VALUES (:tenant, :id, 'notes', :record, :org, :owner, :deleted, :at)",
                )
                .bind("id", id)
                .bind("record", note)
                .bind("org", tree.b.as_uuid())
                .bind("owner", Uuid::from_u128(2))
                .bind("deleted", false)
                .bind("at", at)
                .execute()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let (items, cursors) = walk(&app, "south", None, 1).await;
        assert!(items.iter().any(|item| item["id"] == json!(note.to_string())), "{items:?}");
        // Mọi vị trí trong con trỏ đều sau giờ đầu của hạn giữ (trừ vài giây cho thời gian chạy test): không con trỏ nào
        // hết hạn trước khi thiết bị hỏi trang sau.
        let edge = Timestamp::now() - Duration::from_hours(24 * 30) + Duration::from_mins(59);
        for cursor in &cursors {
            let change: Uuid = cursor.split('.').next().unwrap().parse().unwrap();
            if !change.is_nil() {
                let (seconds, _) = change.get_timestamp().unwrap().to_unix();
                assert!(i64::try_from(seconds).unwrap() >= edge.as_unix_seconds(), "{cursor}");
            }
            let nanos: i128 = cursor.split('.').nth(1).unwrap().parse().unwrap();
            assert!(nanos.div_euclid(1_000_000_000) >= i128::from(edge.as_unix_seconds()), "{cursor}");
            page(&app, "south", Some(cursor), 1).await;
        }
    })
    .await
    .unwrap();
}

// Số câu đọc chia sẻ kết thúc mỗi lần gọi là hằng số: người có 50 nút (50 người nhận "nút") chạy đúng số câu như người
// có một nút — mọi người nhận chung một câu `UNION ALL`.
#[tokio::test]
async fn so_cau_doc_chia_se_ket_thuc_khong_tang_theo_so_nut() {
    use autoxide_kernel::access::{Grant, Principal};
    use autoxide_kernel::tenancy::OrgId;
    TestDatabase::run(async |test| {
        let grants = |units: usize| {
            let user = Uuid::now_v7();
            let grants: Vec<(String, Grant)> = (0..units)
                .map(|_| {
                    (
                        "notes.read".to_owned(),
                        Grant::new(
                            OrgId::from_uuid(Uuid::now_v7()),
                            autoxide_kernel::access::Scope::Unit,
                        ),
                    )
                })
                .collect();
            Principal::with_grants(user, grants)
        };
        let app = TestApp::builder(test)
            .principal("one", grants(1))
            .principal("many", grants(50))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let count = async |who: &str| {
            let (answer, statements) =
                app.statements(app.get("/api/v1/notes/changes").token(who).send()).await;
            assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
            let ended: Vec<&String> =
                statements.iter().filter(|sql| sql.contains("ends_at")).collect();
            // Số nhánh của câu đầu: hai mỗi người nhận (50 nút tới được câu, không chỉ đếm câu).
            let branches = ended.first().map_or(0, |sql| sql.matches(r#"AS "ends_at""#).count());
            (ended.len(), branches)
        };
        let (one, few) = count("one").await;
        let (many, branches) = count("many").await;
        assert!(one >= 1, "{one}");
        assert_eq!(many, one, "50 nút: {many} câu, 1 nút: {one} câu");
        assert!(few >= 4 && branches >= 102, "nhánh: 1 nút {few}, 50 nút {branches}");
    })
    .await
    .unwrap();
}
