use super::CreatedByThisRun;

fn config_for(path: &std::path::Path) -> autoxide_kernel::unstable::config::DatabaseConfig {
    let url = format!("sqlite://{}", path.display());
    let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs([(
        "DATABASE_URL",
        url.as_str(),
    )]);
    crate::settings::read_with(&source, Vec::new()).unwrap().config.database
}

fn sqlite_settings(file: &std::path::Path, address: &str) -> crate::settings::Settings {
    let url = format!("sqlite://{}", file.display());
    let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs([
        ("DATABASE_URL", url.as_str()),
        ("AUTOXIDE_HTTP_ADDRESS", address),
    ]);
    crate::settings::read_with(&source, Vec::new()).unwrap()
}

fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("autoxide-serve-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

// Lỗi khởi động (còn migration chưa áp dụng) trên thư mục mới: tệp trống và `data/` do chính lần chạy tạo bị dọn.
#[tokio::test]
async fn serve_loi_khoi_dong_don_tep_sqlite_rong_do_chinh_no_tao() {
    let root = scratch("clean");
    let file = root.join("data").join("a.sqlite");
    let error = super::serve(sqlite_settings(&file, "127.0.0.1:0"), std::future::ready(()))
        .await
        .unwrap_err();
    assert!(error.contains("migrate up"), "{error}");
    assert!(!root.join("data").exists(), "thư mục data/ rỗng phải được dọn");
    let _ = std::fs::remove_dir_all(&root);
}

// Tệp đã có bảng (dù dữ liệu còn nằm trong `-wal`, kết nối còn mở) không bao giờ bị xoá.
#[tokio::test]
async fn don_dep_khong_xoa_tep_da_co_bang_ke_ca_khi_nam_trong_wal() {
    let root = scratch("wal");
    let file = root.join("data").join("b.sqlite");
    let created = CreatedByThisRun::watch(&config_for(&file));
    let settings = sqlite_settings(&file, "127.0.0.1:0");
    let db = autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
    settings.modules.migrator().unwrap().up(&db).await.unwrap();
    // Chưa đóng `db`: chưa checkpoint, phần lớn dữ liệu còn trong `-wal`.
    created.clean_up().await;
    assert!(file.exists(), "tệp đã có bảng không bị xoá");
    let _ = db.close().await;
    let _ = std::fs::remove_dir_all(&root);
}

// Tệp có từ trước (dù trống) thì lần chạy này không coi là của mình: không bao giờ xoá.
#[tokio::test]
async fn don_dep_bo_qua_tep_co_tu_truoc() {
    let root = scratch("existing");
    let file = root.join("data").join("d.sqlite");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"").unwrap();
    CreatedByThisRun::watch(&config_for(&file)).clean_up().await;
    assert!(file.exists());
    let _ = std::fs::remove_dir_all(&root);
}

// Tiến trình khác (`migrate up`, `serve` khác) đang giữ khoá migration: không xoá gì, dù tệp chưa có bảng.
#[tokio::test]
async fn don_dep_nhuong_khi_khoa_migration_dang_bi_giu() {
    use autoxide_host::migration::MigrationLock;
    let root = scratch("locked");
    let file = root.join("data").join("e.sqlite");
    let config = config_for(&file);
    let created = CreatedByThisRun::watch(&config);
    let settings = sqlite_settings(&file, "127.0.0.1:0");
    let db = autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
    let other = MigrationLock::acquire(&config, std::time::Duration::from_secs(5)).await.unwrap();
    created.clean_up().await;
    assert!(file.exists(), "khoá đang bị giữ thì không dọn");
    other.release().await.unwrap();
    let _ = db.close().await;
    let _ = std::fs::remove_dir_all(&root);
}

// Thư mục lồng nhau do lần chạy tạo, kèm tệp khoá migration: dọn sạch tới thư mục sâu nhất chưa có từ trước.
#[tokio::test]
async fn don_dep_xoa_ca_tep_khoa_va_thu_muc_long_nhau() {
    let root = scratch("nested");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a").join("b").join("f.sqlite");
    let config = config_for(&file);
    let created = CreatedByThisRun::watch(&config);
    let settings = sqlite_settings(&file, "127.0.0.1:0");
    let db = autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
    let _ = db.close().await;
    created.clean_up().await;
    assert!(!root.join("a").exists(), "a/b/ do lần chạy tạo phải được dọn, kể cả tệp khoá");
    assert!(root.exists(), "thư mục có từ trước không bị đụng");
    let _ = std::fs::remove_dir_all(&root);
}

// Lỗi SAU khởi động (cổng bận, đã migrate) thì không đụng tới dữ liệu: `prepare` lỗi nhưng tệp có bảng.
#[tokio::test]
async fn serve_loi_cong_ban_sau_migrate_giu_nguyen_tep_co_du_lieu() {
    let root = scratch("busy");
    let file = root.join("data").join("c.sqlite");
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let settings = sqlite_settings(&file, &address);
    let db = autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
    settings.modules.migrator().unwrap().up(&db).await.unwrap();
    let _ = db.close().await;
    let error = super::serve(settings, std::future::ready(())).await.unwrap_err();
    assert!(error.contains("cannot listen"), "{error}");
    assert!(file.exists(), "tệp có bảng phải còn");
    let _ = std::fs::remove_dir_all(&root);
}

use super::*;
use autoxide_kernel::module::Manifest;
use std::io::{Read, Write};

use autoxide_kernel::database::Database;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;

struct CreateNote;

impl Migration for CreateNote {
    fn name(&self) -> &'static str {
        "m0001_create_note"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(Table::new("notes_note").column(schema::pk_uuid("id")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("notes_note");
    }
}

struct Notes;

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "").migrations(|| vec![Box::new(CreateNote)])
    }
}

/// Cấu hình trỏ tới database của test, máy chủ nghe ở port do hệ điều hành chọn.
fn settings(database: &TestDatabase) -> Settings {
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", database.url()),
        ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
    ]);
    settings::read_with(&source, vec![Box::new(Notes)]).unwrap()
}

/// Gửi `GET path` và trả về toàn bộ response dạng chữ. Dùng thư viện chuẩn
/// trong một thread riêng: đủ cho một request, không cần thêm HTTP client.
async fn get(address: std::net::SocketAddr, path: &str) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    tokio::task::spawn_blocking(move || {
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn con_migration_chua_ap_dung_thi_tu_choi_chay() {
    TestDatabase::run(async |database| {
        // Danh sách bước chưa chạy lấy từ chính migrator (gồm bước nâng cấp bảng phụ `h…` của kernel), để thêm
        // migration sau này không phải sửa con số trong test.
        let pending = {
            let settings = settings(database);
            let db = Database::connect(&settings.config.database).await.unwrap();
            let pending = settings.modules.migrator().unwrap().pending(&db).await.unwrap();
            db.close().await.unwrap();
            pending
        };
        let error = serve(settings(database), std::future::ready(())).await.unwrap_err();

        assert!(
            error.contains(&format!("{} migration(s) have not been applied", pending.len())),
            "{error}"
        );
        assert!(error.contains("first: kernel/m0001_create_kernel"), "{error}");
        // Chỉ ba tên đầu được liệt kê; phần còn lại (gồm `notes/m0001_create_note`) nằm trong "and N more".
        assert!(error.contains(&format!("and {} more", pending.len() - 3)), "{error}");
        assert!(error.contains("`autoxide migrate up`"), "{error}");
        assert!(error.len() < 400, "thông báo phải ngắn: {} byte", error.len());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phuc_vu_request_roi_dung_em_khi_nhan_tin_hieu() {
    TestDatabase::run(async |database| {
        let settings = settings(database);
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let db = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();
        db.close().await.unwrap();

        let (runtime, listeners) = prepare(settings).await.unwrap();
        let address = listeners.api.local_addr().unwrap();
        // `oneshot`: kênh gửi đúng một lần, đóng vai tín hiệu dừng.
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(run_server(runtime, listeners, async {
            let _ = stopped.await;
        }));

        let live = get(address, "/health/live").await;
        let ready = get(address, "/health/ready").await;
        stop.send(()).unwrap();

        assert!(live.starts_with("HTTP/1.1 200 OK\r\n"), "{live}");
        assert!(ready.starts_with("HTTP/1.1 200 OK\r\n"), "{ready}");
        assert_eq!(server.await.unwrap(), Ok(()));
    })
    .await
    .unwrap();
}

/// Tiến trình chỉ làm việc nền: không phục vụ API của module, vẫn trả health check.
#[tokio::test]
async fn vai_tro_worker_chi_co_health_check() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
            ("AUTOXIDE_PROCESS_ROLE", "worker"),
        ]);
        let settings = settings::read_with(&source, vec![Box::new(Notes)]).unwrap();
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let db = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();
        db.close().await.unwrap();

        let (runtime, listeners) = prepare(settings).await.unwrap();
        let address = listeners.api.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(run_server(runtime, listeners, async {
            let _ = stopped.await;
        }));

        let live = get(address, "/health/live").await;
        let docs = get(address, "/api/v1/openapi.json").await;
        stop.send(()).unwrap();

        assert!(live.starts_with("HTTP/1.1 200 OK\r\n"), "{live}");
        assert!(!docs.contains("/api/v1/notes"), "{docs}");
        assert_eq!(server.await.unwrap(), Ok(()));
    })
    .await
    .unwrap();
}

/// `AUTOXIDE_HTTP_METRICS_ADDRESS`: `/metrics` chỉ có ở port riêng, không có ở port của API
/// (số đo không có xác thực). Test duy nhất của chương trình bật bộ thu số đo toàn tiến trình.
#[tokio::test]
async fn so_do_o_port_rieng_khong_o_port_api() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
            ("AUTOXIDE_HTTP_METRICS", "true"),
            ("AUTOXIDE_HTTP_METRICS_ADDRESS", "127.0.0.1:0"),
        ]);
        let settings = settings::read_with(&source, vec![Box::new(Notes)]).unwrap();
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let db = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();
        db.close().await.unwrap();

        let (runtime, listeners) = prepare(settings).await.unwrap();
        let address = listeners.api.local_addr().unwrap();
        let metrics_address = listeners.metrics.as_ref().unwrap().local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(run_server(runtime, listeners, async {
            let _ = stopped.await;
        }));

        let on_api = get(address, "/metrics").await;
        let docs = get(address, "/api/v1/openapi.json").await;
        let scraped = get(metrics_address, "/metrics").await;
        let other = get(metrics_address, "/health/live").await;
        stop.send(()).unwrap();

        assert!(on_api.starts_with("HTTP/1.1 404"), "{on_api}");
        assert!(!docs.contains("\"/metrics\""), "{docs}");
        assert!(scraped.starts_with("HTTP/1.1 200 OK\r\n"), "{scraped}");
        assert!(scraped.contains("text/plain"), "{scraped}");
        // Bộ thu bật trước khi module start: số đo đăng ký ở 0 lúc start có mặt ngay, cảnh báo bắn được từ lần hỏng đầu.
        assert!(scraped.contains("kernel_people_failures_total{module=\"kernel\"} 0"), "{scraped}");
        assert!(other.starts_with("HTTP/1.1 404"), "{other}");
        assert_eq!(server.await.unwrap(), Ok(()));
    })
    .await
    .unwrap();
}

/// Bật `/metrics` mà không có port riêng: từ chối khởi động (không có xác thực thì không được ở port công khai), lỗi
/// nói cách sửa.
#[tokio::test]
async fn so_do_khong_co_port_rieng_thi_tu_choi_khoi_dong() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
            ("AUTOXIDE_HTTP_METRICS", "true"),
        ]);
        let settings = settings::read_with(&source, vec![Box::new(Notes)]).unwrap();
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let Err(message) = prepare(settings).await else {
            panic!("phải từ chối khởi động")
        };
        assert!(message.contains("AUTOXIDE_HTTP_METRICS_ADDRESS"), "{message}");
        assert!(message.contains("no authentication"), "{message}");
    })
    .await
    .unwrap();
}

/// Khoá gốc đã bị `secrets reseal` cho nghỉ: từ chối khởi động (không mở port), lỗi nói cách sửa; khoá hiện tại thì
/// khởi động bình thường. Trên cả hai database.
#[tokio::test]
async fn khoa_goc_da_nghi_thi_tu_choi_khoi_dong() {
    const OLD: &str = "Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";
    const NEW: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
    TestDatabase::run(async |database| {
        let with = |pairs: &[(&str, &str)]| {
            let mut all =
                vec![("DATABASE_URL", database.url()), ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0")];
            all.extend_from_slice(pairs);
            settings::read_with(&ConfigSource::from_pairs(all), vec![Box::new(Notes)]).unwrap()
        };
        let old = with(&[("AUTOXIDE_SECRET_KEY", OLD)]);
        autoxide_testkit::prepare_from_template(
            &old.config.database,
            &old.modules.migrator().unwrap(),
        )
        .await;
        // Xoay khoá: NEW hiện tại, OLD ở `_PREVIOUS`, niêm phong lại → OLD nghỉ.
        let rotated = with(&[("AUTOXIDE_SECRET_KEY", NEW), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)]);
        let runtime = runtime::start(rotated, runtime::Migrations::RequireApplied).await.unwrap();
        let key = runtime.modules.api::<autoxide_kernel::secret::SecretKey>().unwrap();
        let registry = runtime.modules.tenancy().unwrap();
        let columns = runtime.modules.sealed_columns().unwrap();
        key.reseal_stored(&registry, &columns).await.unwrap();
        runtime.close().await.unwrap();

        let Err(message) = prepare(old).await else { panic!("phải từ chối khởi động") };
        assert!(message.contains("retired by `autoxide secrets reseal`"), "{message}");
        assert!(message.contains("autoxide secrets reinstate-key"), "{message}");
        let (runtime, _listeners) = prepare(with(&[("AUTOXIDE_SECRET_KEY", NEW)])).await.unwrap();
        runtime.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Trong khoảng rút: `/health/ready` trả 503 `shutting_down`, mà máy chủ vẫn nhận kết nối mới
/// và vẫn sống; hết khoảng rút thì dừng êm.
#[tokio::test]
async fn khi_tat_rut_truoc_roi_moi_ngung_nhan_ket_noi() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
            ("AUTOXIDE_HTTP_DRAIN_SECONDS", "4"),
        ]);
        let settings = settings::read_with(&source, vec![Box::new(Notes)]).unwrap();
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let db = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();
        db.close().await.unwrap();

        let (runtime, listeners) = prepare(settings).await.unwrap();
        let address = listeners.api.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(run_server(runtime, listeners, async {
            let _ = stopped.await;
        }));
        assert!(get(address, "/health/ready").await.starts_with("HTTP/1.1 200 OK\r\n"));

        let started = std::time::Instant::now();
        stop.send(()).unwrap();
        // Cờ được bật trong task của máy chủ: chờ tới khi nó thấy tín hiệu.
        let mut ready = get(address, "/health/ready").await;
        while ready.starts_with("HTTP/1.1 200") && started.elapsed().as_secs() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            ready = get(address, "/health/ready").await;
        }
        let live = get(address, "/health/live").await;

        assert!(ready.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{ready}");
        assert!(ready.contains(r#""code":"shutting_down""#), "{ready}");
        assert!(live.starts_with("HTTP/1.1 200 OK\r\n"), "{live}");
        assert!(started.elapsed().as_secs() < 4, "kiểm xong trước khi hết khoảng rút");
        assert_eq!(server.await.unwrap(), Ok(()));
        assert!(started.elapsed() >= std::time::Duration::from_secs(4), "dừng trước khi rút xong");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn port_dang_bi_chiem_thi_bao_ro() {
    TestDatabase::run(async |database| {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = taken.local_addr().unwrap().to_string();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", address.as_str()),
        ]);
        // Không module nghiệp vụ nào, migration của module nội bộ `kernel` đã chạy: không có
        // migration chờ, lỗi duy nhất là port.
        let settings = settings::read_with(&source, Vec::new()).unwrap();
        let db =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();

        let error = serve(settings, std::future::ready(())).await.unwrap_err();

        assert!(error.starts_with(&format!("http: cannot listen on `{address}`: ")), "{error}");
        assert!(error.contains("AUTOXIDE_HTTP_ADDRESS=127.0.0.1:8081"), "gợi ý cách sửa: {error}");
    })
    .await
    .unwrap();
}
