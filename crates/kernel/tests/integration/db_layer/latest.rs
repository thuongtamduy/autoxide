//! `read_latest()` (`db::Latest`): đọc bản commit mới nhất mà không mở transaction ghi. Thấy mọi commit (kể cả khi
//! pool đọc trỏ vào bản sao đọc — Postgres), không chờ transaction ghi đang mở và không bắt transaction ghi chờ
//! (SQLite: không lấy kết nối ghi duy nhất), không ghi được (database từ chối), lọc khách như `read()` — cả SQLite và
//! Postgres.
//!
//! Số đo (bài `do_doc_moi_nhat_so_voi_begin_write_khi_co_ghi_dong_thoi`) in ra stderr: chạy với `--nocapture`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use autoxide_kernel::config::DatabaseBackend;

use super::*;

/// Như `open`, thêm `DATABASE_READ_URL` trỏ vào chính database đó (Postgres): pool đọc "là bản sao đọc", nên
/// `read_latest` phải đọc trên pool chỉ đọc riêng của database chính (`autoxide-latest`), không trên pool đọc.
async fn open_with_replica(test: &TestDatabase) -> Database {
    let _tables = open(test).await;
    let source = ConfigSource::from_pairs(vec![
        ("DATABASE_URL", test.url()),
        ("DATABASE_READ_URL", test.url()),
        ("AUTOXIDE_DATABASE_WRITE_CONNECTIONS", WRITE_CONNECTIONS),
    ]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

/// Số kết nối ghi của `open_with_replica`: test giữ đúng chừng ấy transaction ghi cùng lúc.
const WRITE_CONNECTIONS: &str = "3";

async fn seed_counter(tenant: &TenantContext, attempts: i32) -> Uuid {
    let row = Counter { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant.id()), attempts };
    let id = row.id;
    let tx = tenant.db().begin_write().await.unwrap();
    tx.insert(row).exec().await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn latest_attempts(tenant: &TenantContext, id: Uuid) -> Option<i32> {
    tenant
        .db()
        .read_latest()
        .find::<Counter>()
        .filter(Counter::ID.eq(id))
        .one()
        .await
        .unwrap()
        .map(|row| row.attempts)
}

#[tokio::test]
async fn doc_moi_nhat_thay_commit_va_khong_cho_transaction_ghi_dang_mo() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let id = seed_counter(&a, 1).await;

        // Một transaction ghi đang mở, đã sửa dòng mà chưa commit.
        let writer = a.db().begin_write().await.unwrap();
        writer
            .update::<Counter>()
            .set(Counter::ATTEMPTS, 2)
            .filter(Counter::ID.eq(id))
            .exec()
            .await
            .unwrap();

        // Đọc mới nhất: không chờ transaction đó, thấy bản đã commit (chưa thấy bản chưa commit).
        let started = Instant::now();
        let seen = tokio::time::timeout(Duration::from_secs(2), latest_attempts(&a, id)).await;
        assert_eq!(seen.expect("read_latest waited for an open write transaction"), Some(1));
        assert!(started.elapsed() < Duration::from_secs(2));

        // Đọc kiểu cũ (`begin_write` + rollback) phải chờ trên SQLite: kết nối ghi duy nhất đang bận.
        if database.backend() == DatabaseBackend::Sqlite {
            let old = tokio::time::timeout(Duration::from_millis(300), a.db().begin_write()).await;
            assert!(old.is_err(), "SQLite begin_write must wait for the open write transaction");
        }

        writer.commit().await.unwrap();
        // Commit xong: câu kế tiếp thấy ngay.
        assert_eq!(latest_attempts(&a, id).await, Some(2));

        // Đọc mới nhất đang dùng không bắt transaction ghi chờ (SQLite: không giữ khoá ghi).
        let latest = a.db().read_latest();
        let rows = latest.find::<Counter>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        let tx = tokio::time::timeout(Duration::from_secs(2), a.db().begin_write()).await;
        let tx = tx.expect("begin_write waited for read_latest").unwrap();
        tx.update::<Counter>()
            .set(Counter::ATTEMPTS, 3)
            .filter(Counter::ID.eq(id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        // Cùng handle, câu sau thấy commit mới (mỗi câu là một lượt đọc, không giữ snapshot).
        let again =
            latest.find::<Counter>().filter(Counter::ID.eq(id)).one().await.unwrap().unwrap();
        assert_eq!(again.attempts, 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doc_moi_nhat_khong_ghi_duoc() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let id = seed_counter(&a, 1).await;
        refuses_writes(&database, &a, id).await;
    })
    .await
    .unwrap();
}

/// Postgres có bản sao đọc: `read_latest` đọc trên pool chỉ đọc của database chính (thấy commit ngay, không lấy kết
/// nối ghi) và database từ chối câu ghi.
#[tokio::test]
async fn doc_moi_nhat_khi_co_ban_sao_doc_van_thay_commit_va_khong_ghi_duoc() {
    TestDatabase::run(async |test| {
        if !test.url().starts_with("postgres") {
            // Bản sao đọc chỉ có trên Postgres (`DATABASE_READ_URL` với SQLite bị cấu hình từ chối).
            return;
        }
        let database = open_with_replica(test).await;
        let a = tenant(&database, 0xA);
        let id = seed_counter(&a, 1).await;
        let tx = a.db().begin_write().await.unwrap();
        tx.update::<Counter>()
            .set(Counter::ATTEMPTS, 5)
            .filter(Counter::ID.eq(id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(latest_attempts(&a, id).await, Some(5));
        // Đọc trên pool `autoxide-latest` (database chính, mọi transaction mặc định chỉ đọc), không trên pool "bản
        // sao" (`autoxide-read`) — bản sao thật có thể trễ — và không trên pool ghi (`autoxide`).
        let names: Vec<(String, String)> = all_tenants_for_tests(&database)
            .read_latest()
            .sql("SELECT current_setting('application_name'), current_setting('transaction_read_only')")
            .all()
            .await
            .unwrap();
        assert_eq!(names, vec![("autoxide-latest".to_owned(), "on".to_owned())]);
        // Giữ hết kết nối ghi trong transaction đang mở: `read_latest` vẫn đọc được (không chờ pool ghi).
        let mut writers = Vec::new();
        for _ in 0..WRITE_CONNECTIONS.parse::<usize>().unwrap() {
            writers.push(a.db().begin_write().await.unwrap());
        }
        // Pool ghi đã hết thật: thêm một transaction thì phải chờ.
        let more = tokio::time::timeout(Duration::from_millis(300), a.db().begin_write()).await;
        assert!(more.is_err(), "the write pool should be exhausted");
        let seen = tokio::time::timeout(Duration::from_secs(2), latest_attempts(&a, id)).await;
        assert_eq!(seen.expect("read_latest waited for a write connection"), Some(5));
        drop(writers);
        let names: Vec<(String,)> = all_tenants_for_tests(&database)
            .read()
            .sql("SELECT current_setting('application_name')")
            .all()
            .await
            .unwrap();
        assert_eq!(names, vec![("autoxide-read".to_owned(),)]);
        // Trên pool `autoxide-latest` (qua SeaORM, như `read()`): giá trị gắn đủ kiểu.
        let at = autoxide_kernel::time::Timestamp::now();
        let rows: Vec<(String, String, i64, Uuid)> = a
            .db()
            .read_latest()
            .sql("SELECT current_setting('transaction_read_only'), :text, :number, :tenant")
            .bind("text", "chữ".to_owned())
            .bind("number", 42_i64)
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![("on".to_owned(), "chữ".to_owned(), 42, a.id().as_uuid())]);
        let seen: Vec<(autoxide_kernel::time::Timestamp,)> = all_tenants_for_tests(&database)
            .read_latest()
            .sql("SELECT :at")
            .bind("at", at)
            .all()
            .await
            .unwrap();
        assert_eq!(seen, vec![(at,)]);
        let json = serde_json::json!({"a": [1, "b"]});
        let mixed: Vec<(Option<String>, bool, serde_json::Value)> =
            all_tenants_for_tests(&database)
                .read_latest()
                .sql("SELECT :none, :flag, :json")
                .bind("none", Option::<String>::None)
                .bind("flag", true)
                .bind("json", json.clone())
                .all()
                .await
                .unwrap();
        assert_eq!(mixed, vec![(None, true, json)]);
        // Có trần thời gian cũng chạy được, và đúng khách.
        let rows: Vec<(Uuid,)> = a
            .db()
            .read_latest()
            .sql("SELECT :tenant")
            .within(Duration::from_secs(5))
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![(a.id().as_uuid(),)]);
        refuses_writes(&database, &a, id).await;
    })
    .await
    .unwrap();
}

async fn refuses_writes(database: &Database, a: &TenantContext, id: Uuid) {
    let latest = a.db().read_latest();
    let update = "UPDATE kernel_t_counter SET attempts = 9 WHERE tenant_id = :tenant";
    assert!(latest.sql(update).execute().await.is_err());
    // Câu ghi lọt qua đường đọc (`RETURNING`): database từ chối (kết nối chỉ đọc / transaction READ ONLY).
    let returning = format!("{update} RETURNING id");
    assert!(latest.sql(&returning).all::<(Uuid,)>().await.is_err());
    let within = latest.sql(&returning).within(Duration::from_secs(5)).all::<(Uuid,)>().await;
    assert!(within.is_err());
    let rows = a.db().read().find::<Counter>().filter(Counter::ID.eq(id)).all().await.unwrap();
    assert!(rows.iter().all(|row| row.attempts != 9), "{rows:?}");
    // Câu gỡ lớp chỉ đọc của phiên, hay giữ advisory lock cấp phiên trên kết nối của pool: chốt của `db.sql` từ chối
    // trước khi tới database, trên mọi handle.
    for text in [
        "SET default_transaction_read_only = off",
        "SELECT set_config('default_transaction_read_only', 'off', false)",
        "SELECT pg_advisory_lock(1)",
        "SELECT query_to_xml('SELECT pg_advisory_lock(4242)', true, false, '')",
        "PRAGMA foreign_keys = OFF",
        "SELECT 1; PRAGMA foreign_keys = OFF",
    ] {
        let latest = all_tenants_for_tests(database).read_latest().sql(text).all::<(i64,)>().await;
        let read = all_tenants_for_tests(database).read().sql(text).execute().await;
        for refused in [latest.map(|_| ()), read.map(|_| ())] {
            // Lỗi của chốt (không phải lỗi của database: SQLite vốn không có `set_config`, Postgres không có `PRAGMA`).
            let message = refused.unwrap_err().to_string();
            assert!(
                message.contains("may not change the session")
                    || message.contains("one statement per call"),
                "{text}: {message}"
            );
        }
    }
    // Mẫu của kiểm độc lập: `$` trước tham số thành `$$1` sau khi thay (mở chuỗi `$$` trên Postgres); biến `$a(…)`
    // của SQLite nuốt cả `'`. Chốt đọc văn bản đã thay tham số nên bắt được cả hai.
    let mut bypasses =
        vec!["SELECT $:tenant $$, set_config('default_transaction_read_only', 'off', false)"];
    if database.backend() == DatabaseBackend::Sqlite {
        bypasses.push("SELECT :tenant, $1(') ; PRAGMA foreign_keys = ON ; SELECT ' '");
    }
    for text in bypasses {
        let message = a.db().read().sql(text).execute().await.unwrap_err().to_string();
        assert!(
            message.contains("may not change the session") || message.contains("may not use `$`"),
            "{text}: {message}"
        );
    }
    // Kết nối vẫn dùng lại được sau các câu bị từ chối.
    assert!(latest_attempts(a, id).await.is_some());
}

#[tokio::test]
async fn doc_moi_nhat_loc_theo_khach_nhu_read() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let mine = seed_counter(&a, 1).await;
        let theirs = seed_counter(&b, 1).await;

        let rows = a.db().read_latest().find::<Counter>().all().await.unwrap();
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), vec![mine]);
        assert_eq!(latest_attempts(&a, theirs).await, None);
        // SQL viết tay trên bảng cấp khách không lọc khách: chốt chặn từ chối như trên `read()`.
        let unscoped =
            a.db().read_latest().sql("SELECT id FROM kernel_t_counter").all::<(Uuid,)>().await;
        assert!(unscoped.is_err());

        // Mọi khách: thấy cả hai; control-plane: bản ghi global.
        let all =
            all_tenants_for_tests(&database).read_latest().find::<Counter>().all().await.unwrap();
        assert_eq!(all.len(), 2);
        let control = control_plane_for_tests(&database, "kernel");
        let tx = control.begin_write().await.unwrap();
        tx.insert(Plan { id: Uuid::now_v7(), code: "basic".to_owned() }).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(control.read_latest().find::<Plan>().all().await.unwrap().len(), 1);
        // Handle của một khách trên database điều khiển: bảng cấp khách không khai control-plane bị từ chối.
        assert!(control.tenant(a.id()).read_latest().find::<Counter>().all().await.is_err());

        // Chia trang như `read()`: chỉ dòng của khách.
        let page = a
            .db()
            .read_latest()
            .find::<Counter>()
            .page(Counter::ID, &PageRequest::default())
            .await
            .unwrap();
        assert_eq!(page.data.iter().map(|row| row.id).collect::<Vec<_>>(), vec![mine]);
    })
    .await
    .unwrap();
}

/// Nhiều task cùng ghi rồi đọc mới nhất: mỗi task luôn thấy ít nhất giá trị chính nó vừa commit.
#[tokio::test]
async fn doc_moi_nhat_dong_thoi_luon_thay_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let id = seed_counter(&a, 0).await;
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let a = a.clone();
            tasks.push(tokio::spawn(async move {
                for _ in 0..10 {
                    let db = a.db();
                    let committed = db
                        .write_with_retry(move || async move {
                            let tx = db.begin_write().await?;
                            tx.update::<Counter>()
                                .adjust(Counter::ATTEMPTS, 1, Bounds::ANY)
                                .filter(Counter::ID.eq(id))
                                .exec()
                                .await?;
                            let row = tx.find::<Counter>().filter(Counter::ID.eq(id)).one().await?;
                            tx.commit().await?;
                            Ok(row.map_or(0, |row| row.attempts))
                        })
                        .await
                        .unwrap();
                    let seen = latest_attempts(&a, id).await.unwrap();
                    assert!(seen >= committed, "saw {seen}, committed {committed}");
                }
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(latest_attempts(&a, id).await, Some(80));
    })
    .await
    .unwrap();
}

/// Số đo: độ trễ của một lượt đọc "bản mới nhất" khi một task khác liên tục ghi (mỗi transaction ghi giữ ~5 ms) —
/// kiểu cũ `begin_write` + rollback so với `read_latest`.
#[tokio::test]
async fn do_doc_moi_nhat_so_voi_begin_write_khi_co_ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let id = seed_counter(&a, 0).await;
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let (a, stop) = (a.clone(), Arc::clone(&stop));
            tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    let tx = a.db().begin_write().await.unwrap();
                    tx.update::<Counter>()
                        .adjust(Counter::ATTEMPTS, 1, Bounds::ANY)
                        .filter(Counter::ID.eq(id))
                        .exec()
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    tx.commit().await.unwrap();
                }
            })
        };
        const ROUNDS: usize = 40;
        let mut old = Vec::with_capacity(ROUNDS);
        let mut new = Vec::with_capacity(ROUNDS);
        for _ in 0..ROUNDS {
            let started = Instant::now();
            let tx = a.db().begin_write().await.unwrap();
            tx.find::<Counter>().filter(Counter::ID.eq(id)).one().await.unwrap();
            tx.rollback().await.unwrap();
            old.push(started.elapsed());

            let started = Instant::now();
            latest_attempts(&a, id).await;
            new.push(started.elapsed());
        }
        stop.store(true, Ordering::Relaxed);
        writer.await.unwrap();
        old.sort();
        new.sort();
        let (old_p50, old_max) = (old[ROUNDS / 2], old[ROUNDS - 1]);
        let (new_p50, new_max) = (new[ROUNDS / 2], new[ROUNDS - 1]);
        eprintln!(
            "read latest under writes ({:?}): begin_write+rollback p50 {old_p50:?} max {old_max:?}; \
             read_latest p50 {new_p50:?} max {new_max:?}",
            database.backend()
        );
        // SQLite: kiểu cũ chờ kết nối ghi duy nhất (cả lượt ghi ~5 ms), `read_latest` thì không. Postgres: hai kiểu
        // ngang nhau (không ai chờ ai) — chỉ in số đo, so sánh ở đó dễ lật do nhiễu máy.
        if database.backend() == DatabaseBackend::Sqlite {
            assert!(new_p50 < old_p50, "read_latest p50 {new_p50:?} >= begin_write p50 {old_p50:?}");
        }
    })
    .await
    .unwrap();
}
