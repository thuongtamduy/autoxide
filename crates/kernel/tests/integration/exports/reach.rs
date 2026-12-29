//! Mất một thứ mà quyền của người đó không đổi: đơn vị bị dời khỏi nhánh của họ, chia sẻ bản ghi bị thu hồi hay hết hạn. File
//! làm trước đó có thể chứa bản ghi ấy nên không giao nữa. Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::access::{Grant, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};

const NARROWED: &str = "export_access_narrowed";

#[tokio::test]
async fn don_vi_bi_doi_khoi_nhanh_thi_khong_tai_duoc() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        let tenant = bench.app.tenant("acme").await.unwrap();
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        let (north, south, shop) = (unit(), unit(), unit());
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), south, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), shop, north, 8).await.unwrap();
        write.commit().await.unwrap();
        let grants = [("lab.read".to_owned(), Grant::new(north, Scope::Subtree))];
        bench.app.users().set("bob", Principal::with_grants(Uuid::from_u128(3), grants));
        let export = bench.export("bob").await;
        let id = export["id"].as_str().unwrap();
        assert_eq!(bench.download("bob", id).await.0, StatusCode::OK, "{export}");

        // Thêm một đơn vị vào nhánh không làm mất gì; dời một đơn vị đi thì có, dù grant của người đó y nguyên.
        let write = tenant.db().begin_write().await.unwrap();
        OrgTree::insert(&write, tenant.id(), unit(), north, 8).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(bench.download("bob", id).await.0, StatusCode::OK);
        let write = tenant.db().begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), shop, south, 8).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(bench.refused("bob", id).await, (StatusCode::FORBIDDEN, NARROWED.to_owned()));
    })
    .await
    .unwrap();
}

/// Một chia sẻ cho `subject` kết thúc lúc `ended`, hay hết hạn lúc `expires` (biểu thức SQL).
async fn share(bench: &Bench, subject: u128, ended: Option<Timestamp>, expires: Option<Timestamp>) {
    let tenant = bench.app.tenant("acme").await.unwrap();
    let write = tenant.db().begin_write().await.unwrap();
    write
        .sql(
            "INSERT INTO kernel_shares (id, tenant_id, object_kind, object_id, subject_kind, subject_id, relation, \
             granted_by, created_at, ended_at, expires_at) VALUES (:id, :tenant, 'lab.item', :object, 'user', :subject, \
             'viewer', :id, :created, :ended, :expires)",
        )
        .bind("id", Uuid::now_v7())
        .bind("object", Uuid::now_v7())
        .bind("subject", Uuid::from_u128(subject))
        .bind("created", Timestamp::now() - Duration::from_hours(48))
        .bind("ended", ended)
        .bind("expires", expires)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn chia_se_het_hieu_luc_thi_khong_tai_duoc() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        let day = Duration::from_hours(24);
        // Chuyện cũ, chuyện của người khác, và chia sẻ còn hạn: không ảnh hưởng.
        share(&bench, 3, Some(Timestamp::now() - day), None).await;
        let first = bench.export("bob").await;
        let first = first["id"].as_str().unwrap();
        share(&bench, ADA, Some(Timestamp::now()), None).await;
        share(&bench, 3, None, Some(Timestamp::now() + day)).await;
        // Hôm nay mới dọn một chia sẻ đã hết hạn từ hôm qua: lúc xuất nó đã không cho gì.
        share(&bench, 3, Some(Timestamp::now()), Some(Timestamp::now() - day)).await;
        assert_eq!(bench.download("bob", first).await.0, StatusCode::OK);

        let narrowed = (StatusCode::FORBIDDEN, NARROWED.to_owned());
        share(&bench, 3, Some(Timestamp::now()), None).await;
        assert_eq!(bench.refused("bob", first).await, narrowed);
        // Xuất lại thì được; rồi một chia sẻ hết hạn.
        let past = "UPDATE kernel_shares SET ended_at = created_at WHERE ended_at IS NOT NULL";
        bench.execute(past).await;
        let second = bench.export("bob").await;
        let second = second["id"].as_str().unwrap();
        assert_eq!(bench.download("bob", second).await.0, StatusCode::OK);
        share(&bench, 3, None, Some(Timestamp::now())).await;
        assert_eq!(bench.refused("bob", second).await, narrowed);
    })
    .await
    .unwrap();
}

/// Chia sẻ bị thu hồi giữa lúc đang đọc: trang đầu có thể đã chứa bản ghi đó, lượt hỏng, không để lại file.
#[tokio::test]
async fn chia_se_bi_thu_hoi_giua_luc_chay_thi_luot_hong() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(250).await;
        share(&bench, 3, None, None).await;
        let end =
            "UPDATE kernel_shares SET ended_at = (SELECT MAX(started_at) FROM kernel_exports)";
        bench.after_first(execute(bench.app.database().clone(), end.to_owned()));
        let row = bench.export("bob").await;
        assert_eq!((&row["status"], &row["error"]), (&json!("failed"), &json!(NARROWED)), "{row}");
        assert!(bench.files().await.is_empty());
    })
    .await
    .unwrap();
}

/// Phạm vi rộng thêm giữa lúc chạy: permission vừa được thêm không vào file; đơn vị vừa vào nhánh thì file làm lại từ đầu, để
/// về sau mất chúng thì vẫn biết file có gì.
#[tokio::test]
async fn pham_vi_rong_them_giua_luc_chay() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(250).await;
        let users = bench.app.users().clone();
        // `bob` xin lúc có `lab.cost`, mất trước khi job chạy, được lại sau trang đầu.
        let (_, created) = bench.create("bob").await;
        users.set("bob", person(3, &["lab.read"]));
        let regained = users.clone();
        bench.after_first(async move { regained.set("bob", person(3, &["lab.read", "lab.cost"])) });
        bench.drain().await;
        let (status, text) = bench.download("bob", created["data"]["id"].as_str().unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("item-0249,249,\r\n") && !text.contains(",7\r\n"), "{text}");

        let tenant = bench.app.tenant("acme").await.unwrap();
        let (north, joined) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), joined, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let grants = [("lab.read".to_owned(), Grant::new(north, Scope::Subtree))];
        users.set("bob", Principal::with_grants(Uuid::from_u128(3), grants));
        let there = tenant.clone();
        bench.after_first(async move {
            let write = there.db().begin_write().await.unwrap();
            OrgTree::move_subtree(&write, there.id(), joined, north, 8).await.unwrap();
            write.commit().await.unwrap();
        });
        let row = bench.export("bob").await;
        assert_eq!((&row["status"], &row["rows"]), (&json!("succeeded"), &json!(250)), "{row}");
        assert_eq!(bench.files().await.len(), 2);
        let id = row["id"].as_str().unwrap();
        assert_eq!(bench.download("bob", id).await.0, StatusCode::OK);
        // Đơn vị đó lại đi: file làm sau khi nó vào nhánh không còn tải được.
        let write = tenant.db().begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), joined, root, 8).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(bench.refused("bob", id).await, (StatusCode::FORBIDDEN, NARROWED.to_owned()));
    })
    .await
    .unwrap();
}

/// Agent xoá bản xuất của người khác: chủ agent tự duyệt thì họ cũng phải quản lý được các bản xuất từ lúc duyệt; chính agent
/// không thấy bản xuất thì trả lời như với mọi người gọi.
#[tokio::test]
async fn agent_xoa_ban_xuat_cua_nguoi_khac() {
    const ALL: [&str; 2] = ["lab.read", "kernel.exports.manage"];
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let users = bench.app.users().clone();
        let delete = async |id: &str, approval: Option<&str>| {
            let mut request =
                bench.app.request(Method::DELETE, &format!("{BASE}/{id}")).token("robot");
            if let Some(approval) = approval {
                request = request.header("autoxide-approval", approval);
            }
            let answer = request.send().await.unwrap();
            let body = serde_json::from_str::<Value>(&answer.text()).unwrap_or_default();
            (answer.status_code(), body)
        };
        for (agent, owner, code) in [
            (&ALL[..], &["lab.read"][..], "kernel.approval_too_narrow"),
            (&["lab.read"][..], &["lab.read"][..], "export_not_found"),
            (&ALL[..], &ALL[..], ""),
        ] {
            let export = bench.create("bob").await.1;
            let id = export["data"]["id"].as_str().unwrap();
            let robot = person(ADA, agent).via_api_key(Uuid::from_u128(9));
            users.set("robot", robot.with_actor_kind(ActorKind::Agent));
            users.set("ada", person(ADA, owner));
            let (status, asked) = delete(id, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            let approval = asked["data"]["id"].as_str().unwrap();
            let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
            let decided = bench.app.post(&approve).token("ada").send().await.unwrap();
            assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
            let (_, ran) = delete(id, Some(approval)).await;
            assert_eq!(ran["code"].as_str().unwrap_or_default(), code, "{ran}");
            let left = bench.send(Method::GET, "boss", &format!("/{id}")).await.0;
            assert_eq!(left == StatusCode::NOT_FOUND, code.is_empty());
        }
    })
    .await
    .unwrap();
}
