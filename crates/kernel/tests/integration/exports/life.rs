//! Vòng đời của lượt xuất và file: xoá tài khoản, hết hạn, file mồ côi, bị xoá hay bị thay giữa lúc chạy, kho file lỗi, hai lệnh
//! cùng lúc. Chạy trên cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn xoa_tai_khoan_thi_xoa_luot_va_file() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(2).await;
        bench.export("ada").await;
        let kept = bench.export("bob").await;
        assert_eq!(bench.files().await.len(), 2);
        let tenant = bench.app.tenant("acme").await.unwrap();
        let ada = Uuid::from_u128(ADA);
        let part = bench.app.modules().personal_data().export(&tenant, ada).await.unwrap();
        assert_eq!(part["kernel"]["exports"].as_array().unwrap().len(), 1, "{part:?}");
        assert!(
            part["kernel"]["approval_requests"].is_array()
                && part["kernel"]["user_flags"].is_array()
        );
        assert_eq!(bench.app.people_with_data(&tenant).await.unwrap().len(), 2);
        // Giao hai lần: lần sau không còn gì để xoá.
        for _ in 0..2 {
            let write = tenant.db().begin_write().await.unwrap();
            let event = UserDeleted { before: json!({"id": ada}) };
            bench.outbox.record(&write, &tenant, Actor::system(), None, &event).await.unwrap();
            write.commit().await.unwrap();
            bench.app.modules().dispatcher().unwrap().run_once().await.unwrap();
        }
        assert!(!bench.app.people_with_data(&tenant).await.unwrap().contains(&ada));
        let files = bench.files().await;
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].contains(kept["id"].as_str().unwrap()));
        assert_eq!(bench.count("SELECT COUNT(*) FROM kernel_exports").await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_han_thi_khong_tai_duoc_va_job_don_xoa_ca_file_mo_coi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(2).await;
        let old = bench.export("ada").await;
        let kept = bench.export("ada").await;
        // Hai lượt, một job dọn đang chờ.
        let cleaning = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.clean_export_files'";
        assert_eq!(bench.count(cleaning).await, 1);
        let id = old["id"].as_str().unwrap();
        let sql = "UPDATE kernel_exports SET expires_at = created_at WHERE id = :id";
        let all = autoxide_testkit::all_tenants(bench.app.database()).begin_write().await.unwrap();
        all.sql(sql).bind("id", id.parse::<Uuid>().unwrap()).execute().await.unwrap();
        all.commit().await.unwrap();
        // Hết hạn là không tải được, dù job dọn chưa chạy.
        assert_eq!(bench.refused("ada", id).await, (StatusCode::GONE, "export_expired".to_owned()));

        // File mồ côi: của lượt không còn, và của một lần chạy đã bị thay. File khác trong kho không bị đụng.
        let mine = bench.files().await.into_iter().find(|key| !key.contains(id)).unwrap();
        let prefix = mine.split("row-exports/").next().unwrap().to_owned();
        let kept_id = kept["id"].as_str().unwrap();
        let stray = [
            format!("{prefix}row-exports/{}/{}.csv", Uuid::now_v7(), Uuid::now_v7()),
            format!("{prefix}row-exports/{kept_id}/{}.csv", Uuid::now_v7()),
        ];
        let other = format!("{prefix}files/{}", Uuid::now_v7());
        for key in stray.iter().chain([&other]) {
            let content = futures_util::stream::once(async { Ok(bytes::Bytes::from_static(b"x")) });
            bench.store.put(key, Box::pin(content)).await.unwrap();
        }
        bench.execute(JOBS_DUE).await;
        bench.drain().await;
        assert_eq!(bench.files().await, [mine]);
        assert!(bench.store.bytes(&other).is_some());
        assert!(bench.row(id).await.is_none(), "the expired run is deleted");
        assert_eq!(bench.download("ada", kept_id).await.0, StatusCode::OK);
        // Job dọn vẫn chờ lần sau (không bao giờ "xong").
        let waiting = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.clean_export_files' AND completed_at IS NULL AND failed_at IS NULL";
        assert_eq!(bench.count(waiting).await, 1);
    })
    .await
    .unwrap();
}

/// Lượt bị xoá, hay bị một lần chạy khác giành, đúng lúc đang ghi: lần chạy này không kết thúc lượt và không để lại file.
#[tokio::test]
async fn xoa_hay_bi_thay_giua_luc_chay_thi_khong_de_lai_file() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(450).await;
        let database = bench.app.database().clone();
        bench.after_first(execute(database.clone(), "DELETE FROM kernel_exports".to_owned()));
        bench.export("ada").await;
        assert_eq!(bench.count("SELECT COUNT(*) FROM kernel_exports").await, 0);
        assert!(bench.files().await.is_empty(), "{:?}", bench.files().await);

        let other = Uuid::now_v7();
        let sql = match test.connect().await.unwrap().backend() {
            autoxide_kernel::config::DatabaseBackend::Sqlite => {
                format!("UPDATE kernel_exports SET attempt = x'{}'", other.simple())
            }
            _ => format!("UPDATE kernel_exports SET attempt = '{other}'"),
        };
        bench.after_first(execute(database, sql));
        let row = bench.export("ada").await;
        assert_eq!((&row["status"], &row["attempt"]), (&json!("running"), &json!(other)), "{row}");
        assert!(bench.files().await.is_empty(), "{:?}", bench.files().await);
        let finished = "SELECT COUNT(*) FROM kernel_events WHERE name = 'kernel.export_finished'";
        assert_eq!(bench.count(finished).await, 0);
    })
    .await
    .unwrap();
}

/// Kho file lỗi: job chạy lại từ đầu file; hết lượt thử thì lượt `failed`, lý do theo ngôn ngữ người xem.
#[tokio::test]
async fn kho_file_loi_thi_chay_lai_roi_bao_hong() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(2).await;
        bench.store.fail_writes(true);
        let row = bench.export("ada").await;
        assert_eq!(row["status"], "running", "{row}");
        bench.store.fail_writes(false);
        bench.execute(JOBS_DUE).await;
        bench.drain().await;
        let id = row["id"].as_str().unwrap();
        assert_eq!(bench.row(id).await.unwrap()["status"], "succeeded");
        assert_eq!(bench.files().await.len(), 1);

        // Event kết thúc nêu người đã bắt đầu (module thông báo báo cho họ).
        let all = autoxide_testkit::all_tenants(bench.app.database());
        let sql = "SELECT payload FROM kernel_events WHERE name = 'kernel.export_finished'";
        let finished: Vec<(String,)> = all.read_latest().sql(sql).all().await.unwrap();
        assert_eq!(finished.len(), 1);
        let payload: Value = serde_json::from_str(&finished[0].0).unwrap();
        assert_eq!(payload["requested_by"], json!(Uuid::from_u128(ADA)));

        bench.store.fail_writes(true);
        let row = bench.export("ada").await;
        for _ in 0..6 {
            bench.execute(JOBS_DUE).await;
            bench.drain().await;
        }
        let id = row["id"].as_str().unwrap();
        assert_eq!(bench.row(id).await.unwrap()["error"], "export_job_failed");
        let answer = bench
            .app
            .get(&format!("{BASE}/{id}"))
            .token("ada")
            .header("accept-language", "vi")
            .send()
            .await
            .unwrap();
        let message = answer.json()["data"]["error"]["message"].clone();
        assert!(message.as_str().unwrap().contains("Lượt xuất dừng"), "{message}");
    })
    .await
    .unwrap();
}

/// Hai lệnh xoá cùng lúc: một lệnh xoá được, lệnh kia báo không còn; đúng một event. Nhiều lượt tạo cùng lúc: một job dọn.
#[tokio::test]
async fn xoa_va_tao_dong_thoi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        let created = tokio::join!(bench.create("ada"), bench.create("bob"), bench.create("ada"));
        for (status, body) in [created.0, created.1, created.2] {
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        let cleaning = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.clean_export_files'";
        assert_eq!(bench.count(cleaning).await, 1);
        bench.drain().await;
        let export = bench.export("ada").await;
        let path = format!("/{}", export["id"].as_str().unwrap());
        let (one, two) = tokio::join!(
            bench.send(Method::DELETE, "ada", &path),
            bench.send(Method::DELETE, "boss", &path)
        );
        let mut statuses = [one.0.as_u16(), two.0.as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [204, 404]);
        let deleted = "SELECT COUNT(*) FROM kernel_events WHERE name = 'kernel.export_deleted'";
        assert_eq!(bench.count(deleted).await, 1);
    })
    .await
    .unwrap();
}

/// Job dọn sống cùng khách: gặp lỗi bao nhiêu lần cũng không vào dead-letter, hết lỗi thì dọn tiếp.
#[tokio::test]
async fn job_don_loi_nhieu_lan_van_don_tiep() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        bench.export("ada").await;
        bench.execute("UPDATE kernel_exports SET expires_at = created_at").await;
        bench.execute("ALTER TABLE kernel_exports RENAME TO kernel_exports_away").await;
        for _ in 0..12 {
            bench.execute(JOBS_DUE).await;
            bench.drain().await;
        }
        bench.execute("ALTER TABLE kernel_exports_away RENAME TO kernel_exports").await;
        assert_eq!(bench.files().await.len(), 1);
        bench.execute(JOBS_DUE).await;
        bench.drain().await;
        assert!(bench.files().await.is_empty());
        assert_eq!(bench.count("SELECT COUNT(*) FROM kernel_exports").await, 0);
    })
    .await
    .unwrap();
}

/// Một người không giữ quá ba lượt đang mở; người khác không bị ảnh hưởng, xong bớt thì tạo tiếp được.
#[tokio::test]
async fn moi_nguoi_toi_da_ba_luot_dang_mo() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        for _ in 0..3 {
            assert_eq!(bench.create("ada").await.0, StatusCode::CREATED);
        }
        let (status, refused) = bench.create("ada").await;
        assert_eq!(
            (status, &refused["code"]),
            (StatusCode::CONFLICT, &json!("export_too_many_open"))
        );
        assert_eq!(bench.create("bob").await.0, StatusCode::CREATED);
        bench.drain().await;
        assert_eq!(bench.create("ada").await.0, StatusCode::CREATED);
    })
    .await
    .unwrap();
}
