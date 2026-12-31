//! Đưa vào thùng rác và khôi phục nhiều file (cả hai database): mỗi file như lệnh đơn, một kết quả mỗi file; gọi lại và gọi chồng
//! nhau an toàn; quyền và khách; phiên phải xác nhận lại thì chưa file nào bị đụng; REST và MCP như nhau.

use autoxide_kernel::event::Actor;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use super::*;
use crate::attachments::tests::events;
use crate::edit::tests::{library, picture, tool};
use crate::entity::SCAN_INFECTED;
use crate::takedown::tests::{Fixture, article};
use crate::testing::{no_limits, service, upload};

const TRASH: &str = "/api/v1/files/trash";
const RESTORE: &str = "/api/v1/files/trash/restore";

async fn post(app: &TestApp, who: &str, path: &str, ids: Value) -> (StatusCode, Value) {
    let answer = app.post(path).token(who).json(json!({"ids": ids})).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// (kết quả, mã lỗi) của từng file, theo thứ tự.
fn outcomes(body: &Value) -> Vec<(&str, &str)> {
    let results = body["data"]["results"].as_array().unwrap_or_else(|| panic!("{body}"));
    results
        .iter()
        .map(|one| {
            assert_eq!(one["message"].is_null(), one["code"].is_null(), "{one}");
            (one["outcome"].as_str().unwrap(), one["code"].as_str().unwrap_or_default())
        })
        .collect()
}

const MISSING: (&str, &str) = ("refused", "files.file_not_found");

#[tokio::test]
async fn moi_file_mot_ket_qua_va_goi_lai_an_toan() {
    TestDatabase::run(async |test| {
        let app = library(test).await;
        let (one, two) = (picture(&app, "ada", "1.png").await, picture(&app, "ada", "2.png").await);
        let eves = picture(&app, "eve", "3.png").await;
        let cats = picture(&app, "cat", "4.png").await;
        let unknown = Uuid::now_v7().to_string();
        let asked = json!([one, eves, two, one, cats, unknown]);

        let (status, body) = post(&app, "ada", TRASH, asked.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(outcomes(&body), [("changed", ""), MISSING, ("changed", ""), MISSING, MISSING]);
        assert_eq!(
            (&body["data"]["refused"], &body["data"]["results"][1]["id"]),
            (&json!(3), &json!(eves))
        );
        // Gửi lại y nguyên.
        let (_, again) = post(&app, "ada", TRASH, asked.clone()).await;
        assert_eq!(
            outcomes(&again),
            [("unchanged", ""), MISSING, ("unchanged", ""), MISSING, MISSING]
        );
        // Câu lỗi theo ngôn ngữ người gọi.
        let request = app.post(TRASH).token("ada").header("accept-language", "vi");
        let answer = request.json(json!({"ids": [unknown]})).send().await.unwrap().json();
        assert_eq!(answer["data"]["results"][0]["message"], format!("Không có file `{unknown}`."));

        // File của người khác, của khách khác không bị đụng.
        for (who, id) in [("eve", &eves), ("cat", &cats)] {
            let path = format!("/api/v1/files/{id}");
            assert_eq!(
                app.get(&path).token(who).send().await.unwrap().status_code(),
                StatusCode::OK
            );
        }
        // Khôi phục: file của mình đang ở thùng rác, file của mình vốn còn sống.
        let live = picture(&app, "ada", "5.png").await;
        let (_, back) = post(&app, "ada", RESTORE, json!([two, live, eves])).await;
        assert_eq!(outcomes(&back), [("changed", ""), ("unchanged", ""), MISSING]);
        // Người quản lý: file của mọi người trong khách; tool trả y như REST.
        let done =
            tool(&app, "boss", "delete_files", json!({"ids": [two, eves, cats]})).await.unwrap();
        assert_eq!(outcomes(&done), [("changed", ""), ("changed", ""), MISSING]);
        let done =
            tool(&app, "boss", "restore_files", json!({"ids": [two, eves, one]})).await.unwrap();
        assert_eq!(outcomes(&done), [("changed", ""), ("changed", ""), ("changed", "")]);

        // Quyền trước, tham số sau.
        assert_eq!(post(&app, "nobody", TRASH, json!([one])).await.0, StatusCode::FORBIDDEN);
        assert_eq!(post(&app, "nobody", RESTORE, json!([one])).await.0, StatusCode::FORBIDDEN);
        assert!(tool(&app, "nobody", "delete_files", json!({"ids": [one]})).await.is_err());
        let many: Vec<Uuid> = (0..101).map(|_| Uuid::now_v7()).collect();
        for bad in [json!([]), json!(many), json!(["x"])] {
            for path in [TRASH, RESTORE] {
                assert_eq!(
                    post(&app, "ada", path, bad.clone()).await.0,
                    StatusCode::UNPROCESSABLE_ENTITY
                );
            }
        }
        assert_eq!(post(&app, "ada", TRASH, json!(many[..100])).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// File một bản ghi phải giữ, file bị cách ly: bị từ chối đúng mã của lệnh đơn, file khác trong lệnh vẫn xong. File chỉ gắn vào bản
/// ghi mà không phải giữ thì vào thùng rác như lệnh đơn.
#[tokio::test]
async fn file_phai_giu_va_file_nhiem() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mut ids = Vec::new();
        for name in ["kept.txt", "infected.txt", "attached.txt", "plain.txt"] {
            let file = upload(&fx.files, &fx.tenant, &fx.ada, name, "text/plain", b"x").await;
            ids.push(file.id);
        }
        for file in [ids[0], ids[2]] {
            fx.attachments().attach(&fx.tenant, &fx.ada, &article("1"), file).await.unwrap();
        }
        let kept = crate::api::Which::Only(&ids[..1]);
        fx.blog.keep(&fx.tenant, Actor::system(), &article("1"), kept).await.unwrap();
        let transaction = fx.tenant.db().begin_write().await.unwrap();
        let infected =
            transaction.update::<FileRow>().set(FileRow::SCAN_STATUS, SCAN_INFECTED.to_owned());
        infected.filter(FileRow::ID.eq(ids[1])).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let moved = fx.files.move_files(&fx.tenant, &fx.ada, &ids, Move::ToTrash).await.unwrap();
        let told: Vec<String> = moved
            .into_iter()
            .map(|(_, one)| {
                one.map_or_else(|error| error.code().to_owned(), |done| done.to_string())
            })
            .collect();
        assert_eq!(told, ["files.file_kept", "files.quarantined", "true", "true"]);
        assert!(
            fx.row(ids[0]).await.deleted_at.is_none() && fx.row(ids[1]).await.deleted_at.is_none()
        );
    })
    .await
    .unwrap();
}

/// Quyền quản lý bị đánh dấu nhạy cảm, phiên cũ: cả lệnh bị từ chối trước khi file nào đổi, kể cả file của chính mình.
#[tokio::test]
async fn phien_phai_xac_nhan_lai_thi_chua_dung_file_nao() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database);
        let both = ["files.upload".to_owned(), "files.manage".to_owned()];
        let fresh = Principal::new(Uuid::now_v7(), both);
        let marked =
            StepUp::new(None, Duration::from_mins(15)).with_marked(["files.manage".to_owned()]);
        let stale = fresh.clone().with_step_up(marked);
        let eve = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let mine = upload(&files, &tenant, &stale, "a.txt", "text/plain", b"x").await.id;
        let theirs = upload(&files, &tenant, &eve, "b.txt", "text/plain", b"x").await.id;
        let ask =
            async |who: &Principal, ids: &[Uuid], to| files.move_files(&tenant, who, ids, to).await;
        for to in [Move::ToTrash, Move::OutOfTrash] {
            let refused = ask(&stale, &[mine, theirs], to).await.unwrap_err();
            assert_eq!(refused.code(), "step_up_required");
            assert!(files.get(&tenant, &stale, mine).await.is_ok());
        }
        assert!(ask(&stale, &[mine], Move::ToTrash).await.unwrap()[0].1.as_ref().unwrap());
        let done = ask(&fresh, &[mine, theirs], Move::ToTrash).await.unwrap();
        assert_eq!(done.into_iter().map(|one| one.1.unwrap()).collect::<Vec<_>>(), [false, true]);
    })
    .await
    .unwrap();
}

/// Nhiều lệnh chồng nhau trên cùng các file, thứ tự ngược nhau: không kẹt, mỗi file đổi đúng một lần và một event.
#[tokio::test]
async fn lenh_chong_nhau_moi_file_doi_mot_lan() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let mut ids = Vec::new();
        for index in 0..6 {
            let name = format!("{index}.txt");
            ids.push(upload(&files, &tenant, &ada, &name, "text/plain", b"x").await.id);
        }
        let turned: Vec<Uuid> = ids.iter().rev().copied().collect();
        for (to, event) in
            [(Move::ToTrash, "files.file_deleted"), (Move::OutOfTrash, "files.file_restored")]
        {
            let calls = (0..4).map(|call| {
                let ids = if call % 2 == 0 { &ids } else { &turned };
                files.move_files(&tenant, &ada, ids, to)
            });
            let mut changed = 0;
            for moved in futures_util::future::join_all(calls).await {
                changed +=
                    moved.unwrap().into_iter().filter(|(_, one)| *one.as_ref().unwrap()).count();
            }
            assert_eq!(changed, ids.len());
            let recorded = events(&database).await.iter().filter(|name| *name == event).count();
            assert_eq!(recorded, ids.len());
        }
    })
    .await
    .unwrap();
}
