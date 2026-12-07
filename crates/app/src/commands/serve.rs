//! Lệnh `autoxide serve`: chạy máy chủ HTTP tới khi nhận tín hiệu dừng.
//!
//! Mặc định lệnh này KHÔNG tự áp dụng migration: còn migration chưa áp dụng thì nó từ chối
//! chạy và nói phải chạy `autoxide migrate up` — production chạy lệnh đó một lần mỗi lần deploy.
//! `AUTOXIDE_MIGRATE_ON_START=true` (cho một máy chủ, chạy thử) thì tự migrate trước, dưới khoá
//! migration để nhiều bản khởi động cùng lúc không chạy chồng (`startup.rs`).

use autoxide_kernel::time::Timestamp;
use std::future::Future;
use std::process::ExitCode;

use autoxide_host::http::Shutdown;
use autoxide_kernel::unstable::tenancy::TenancyMode;
use tokio::net::TcpListener;

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime::{self, Migrations, Runtime};
use crate::settings::{self, Settings};
use crate::startup;

mod detached;
mod open_files;
#[cfg(test)]
mod shutdown_tests;

pub fn run() -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let task = async move {
        for (name, nearest) in settings::unknown_variables() {
            tracing::warn!(
                variable = %name,
                did_you_mean = ?nearest,
                "this AUTOXIDE_ variable is not a setting and is ignored (run `autoxide config` for the list)"
            );
        }
        // Biến đặt bằng tên cũ (`Setting::renamed_from`, docs/COMPATIBILITY.md): vẫn chạy, nhắc đổi tên.
        for (old, new, warning) in settings::rename_warnings(&settings.values) {
            tracing::warn!(variable = old, renamed_to = new, "{warning}");
        }
        let shutdown = async {
            autoxide_host::http::shutdown_signal().await;
            // Tín hiệu thứ hai (Ctrl-C lần nữa, SIGTERM lại) trong lúc đang tắt êm: người vận hành muốn dừng ngay — không
            // nuốt nó (tokio đã giữ bộ bắt tín hiệu, nên tín hiệu mặc định của hệ điều hành không còn tác dụng).
            tokio::spawn(async {
                autoxide_host::http::shutdown_signal().await;
                tracing::warn!("second stop signal: exiting now, without finishing the shutdown");
                std::process::exit(130);
            });
        };
        serve(settings, shutdown).await
    };
    match run_with_observability(&config, task) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report_failure(&error),
    }
}

/// Tệp SQLite (và các thư mục chứa nó) chưa có trước lần chạy này. `Database::connect` tạo chúng ngay cả khi
/// `serve` rồi từ chối chạy (còn migration chưa áp dụng, cổng bận…), để lại tệp 4 KB không có bảng nào.
struct CreatedByThisRun {
    config: autoxide_kernel::unstable::config::DatabaseConfig,
    file: Option<std::path::PathBuf>,
    /// Thư mục chưa có lúc bắt đầu, từ sâu nhất lên (xoá theo thứ tự này, thư mục nào còn gì thì dừng).
    directories: Vec<std::path::PathBuf>,
}

impl CreatedByThisRun {
    fn watch(config: &autoxide_kernel::unstable::config::DatabaseConfig) -> Self {
        let Some(file) = config.url.sqlite_path().filter(|path| !path.exists()) else {
            return Self { config: config.clone(), file: None, directories: Vec::new() };
        };
        let mut directories = Vec::new();
        let mut next = file.parent();
        while let Some(directory) = next.filter(|d| !d.as_os_str().is_empty() && !d.exists()) {
            directories.push(directory.to_path_buf());
            next = directory.parent();
        }
        Self { config: config.clone(), file: Some(file), directories }
    }

    /// Xoá tệp SQLite do lần chạy này tạo, nhưng CHỈ khi (1) lấy được khoá migration — `migrate up` hay một
    /// `serve` khác đang chạy thì khoá bận và ta bỏ qua — và (2) SQLite tự xác nhận nó không có bảng nào (kể cả
    /// phần còn nằm trong `-wal`: kích thước tệp chính không nói lên gì ở chế độ WAL). Tệp có bảng, hay nghi ngờ
    /// gì thì giữ nguyên. Còn một khe hở cỡ micro giây: tiến trình khác vừa mở tệp mà chưa kịp lấy khoá. Lỗi xoá
    /// bỏ qua: dọn là việc tốt thêm, không được che lỗi thật.
    async fn clean_up(&self) {
        use autoxide_host::migration::MigrationLock;
        let Some(file) = &self.file else { return };
        let wait = std::time::Duration::from_millis(500);
        let Ok(lock) = MigrationLock::acquire(&self.config, wait).await else { return };
        if autoxide_kernel::database::sqlite_file_has_no_tables(file).await {
            let _ = std::fs::remove_file(file);
            for suffix in ["-wal", "-shm"] {
                let mut side = file.clone().into_os_string();
                side.push(suffix);
                let _ = std::fs::remove_file(side);
            }
            // Tệp khoá xoá KHI CÒN GIỮ khoá: xoá sau khi nhả thì tiến trình đang chờ khoá cũ giữ inode đã mất,
            // một tiến trình thứ ba tạo tệp khoá mới và hai bên cùng migrate. (Windows không xoá được tệp đang
            // giữ: lỗi bỏ qua, thư mục ở lại, không hại dữ liệu.)
            for lock_file in MigrationLock::lock_files(&self.config) {
                let _ = std::fs::remove_file(lock_file);
            }
        }
        let _ = lock.release().await;
        if !file.exists() {
            for directory in &self.directories {
                // `remove_dir` chỉ xoá thư mục rỗng.
                if std::fs::remove_dir(directory).is_err() {
                    break;
                }
            }
        }
    }
}

/// Khởi động chương trình rồi phục vụ tới khi `shutdown` hoàn thành.
pub async fn serve<F>(settings: Settings, shutdown: F) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    // Chỉ lỗi KHỞI ĐỘNG mới dọn (xem `CreatedByThisRun`): qua `prepare` rồi là máy chủ đã nhận request, mọi lỗi
    // sau đó không được đụng tới dữ liệu.
    let created = CreatedByThisRun::watch(&settings.config.database);
    let (runtime, listeners) = match prepare(settings).await {
        Ok(started) => started,
        Err(error) => {
            created.clean_up().await;
            return Err(error);
        }
    };
    run_server(runtime, listeners, shutdown).await
}

/// Các port đã mở: port của API, và port riêng của `/metrics` khi có.
struct Listeners {
    api: TcpListener,
    metrics: Option<TcpListener>,
}

/// Khởi động mọi thứ và mở port, nhưng chưa nhận request. Tách riêng để test biết
/// port thật (khi cấu hình port `0`, hệ điều hành chọn một port trống).
async fn prepare(settings: Settings) -> Result<(Runtime, Listeners), String> {
    let startup = settings.startup.clone();
    let prepared = startup::before_start(&settings).await?;
    let runtime = match runtime::start(settings, Migrations::RequireApplied).await {
        Ok(runtime) => runtime,
        Err(error) => {
            startup::release(prepared).await;
            return Err(error);
        }
    };
    if let Err(error) = crate::modules::check_at_start(
        &runtime.modules,
        &runtime.database,
        &startup.unchecked_placements,
    )
    .await
    {
        startup::release(prepared).await;
        let _ = runtime.close().await;
        return Err(error);
    }
    if let Err(error) = startup::after_start(&runtime, &startup, prepared).await {
        let _ = runtime.close().await;
        return Err(error);
    }
    let address = runtime.config.http.address;
    let api = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            let _ = runtime.close().await;
            return Err(listen_error(&address.to_string(), "AUTOXIDE_HTTP_ADDRESS", &error));
        }
    };
    let metrics = match runtime.config.http.metrics_address {
        Some(address) if runtime.metrics.is_some() => match TcpListener::bind(address).await {
            Ok(listener) => Some(listener),
            Err(error) => {
                let _ = runtime.close().await;
                return Err(listen_error(
                    &address.to_string(),
                    "AUTOXIDE_HTTP_METRICS_ADDRESS",
                    &error,
                ));
            }
        },
        _ => None,
    };
    Ok((runtime, Listeners { api, metrics }))
}

/// Lỗi mở cổng nghe, kèm cách sửa: cổng bận là lỗi người mới hay gặp nhất (máy chủ khác, hay lần chạy trước
/// chưa tắt), và biến đổi địa chỉ khó đoán ra (`AUTOXIDE_PORT` không tồn tại).
fn listen_error(address: &str, variable: &str, error: &std::io::Error) -> String {
    let fix = match error.kind() {
        std::io::ErrorKind::AddrInUse => format!(
            "another program (maybe a previous Autoxide) is using that port. Stop it, or pick a free \
             address with {variable}, for example {variable}=127.0.0.1:8081 (with Docker, publish \
             another host port instead: -p 127.0.0.1:8081:8080)"
        ),
        std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::PermissionDenied => {
            format!(
                "check the address in {variable} (this machine has no such address, or ports below \
                 1024 need extra privileges)"
            )
        }
        _ => format!("check the address in {variable}"),
    };
    format!("http: cannot listen on `{address}`: {error}. {fix}")
}

/// Khoảng giữa hai lần kiểm migration của các placement.
const PLACEMENT_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Thời gian tối thiểu việc nền có để dừng khi tắt máy, dù request đã dùng hết `shutdown_grace`.
const BACKGROUND_FLOOR: std::time::Duration = std::time::Duration::from_secs(5);

/// Thời gian thêm, sau hạn của việc nền, để worker trả job nó vừa dừng về hàng đợi.
const PUT_BACK: std::time::Duration = std::time::Duration::from_secs(5);

/// Phục vụ tới khi `shutdown` hoàn thành, rồi đóng kết nối database.
async fn run_server<F>(runtime: Runtime, listeners: Listeners, shutdown: F) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    let Listeners { api: listener, metrics: metrics_listener } = listeners;
    // Tách `runtime` thành từng phần: router được chuyển hẳn (move) cho máy chủ,
    // còn database phải giữ lại để đóng sau khi máy chủ dừng.
    let Runtime { config, database, modules, api, dispatcher, worker, draining, metrics } = runtime;
    // Chỉ giữ router. Tài liệu OpenAPI dạng cấu trúc (`api.openapi`) đã được đổi sẵn thành JSON lúc dựng router; giữ
    // nó (Rust chỉ giải phóng phần còn lại của `api` khi hàm này kết thúc, tức lúc tắt máy) tốn ~70 MiB heap suốt đời
    // tiến trình (đo bằng valgrind massif lúc rảnh).
    let router = api.router;
    let detached = api.detached;
    drop(api.openapi);
    let address = listener.local_addr().map_err(|error| format!("http: {error}"))?;
    let role = config.process.role;
    tracing::info!(%address, modules = ?modules.names(), ?role, "listening");

    // Việc nền (giao event, chạy job) chạy cùng máy chủ; dừng SAU máy chủ, để việc của
    // các request cuối cùng vẫn được làm. Việc chưa làm nằm lại trong database, lần
    // chạy sau làm tiếp — không mất.
    let (stop_background, background_stopped) = tokio::sync::watch::channel(false);
    // Hạn chót của việc nền, gửi lúc tắt máy: worker dừng job còn chạy tới hạn đó và trả chúng về hàng đợi.
    let (cut_off_background, background_cut_off) =
        tokio::sync::watch::channel(None::<tokio::time::Instant>);
    let mut background = tokio::task::JoinSet::new();
    // `/metrics` trên port riêng: phục vụ tới khi việc nền dừng (sau máy chủ API), để máy thu số
    // đo vẫn đọc được trong lúc rút.
    if let (Some(listener), Some(router)) = (metrics_listener, metrics) {
        if let Ok(address) = listener.local_addr() {
            tracing::info!(%address, "serving /metrics");
        }
        let mut stopped = background_stopped.clone();
        let grace = config.http.shutdown_grace;
        background.spawn(async move {
            let stop = async move {
                let _ = stopped.wait_for(|stop| *stop).await;
            };
            if let Err(error) = autoxide_host::http::serve(
                listener,
                autoxide_kernel::unstable::http::AppRouter::from_axum(router),
                stop,
                grace,
            )
            .await
            {
                tracing::error!(error = %error, "the /metrics listener stopped");
            }
        });
    }
    if role.runs_background_work() {
        let mut stopped = background_stopped.clone();
        background.spawn(dispatcher.run(async move {
            let _ = stopped.wait_for(|stop| *stop).await;
        }));
        let mut stopped = background_stopped.clone();
        let mut cut_off = background_cut_off.clone();
        background.spawn(worker.run(
            async move {
                let _ = stopped.wait_for(|stop| *stop).await;
            },
            async move {
                // Chép `Instant` ra (kiểu `Copy`): guard của kênh `watch` không được giữ qua `.await`.
                let deadline = cut_off.wait_for(Option::is_some).await.ok().and_then(|at| *at);
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    // Kênh đóng mà chưa có hạn: không bao giờ cắt (bên gửi sống tới cuối hàm này).
                    None => std::future::pending().await,
                }
            },
        ));
        // Gauge tồn đọng (bước 39): chỉ khi có `/metrics`, và chỉ ở tiến trình chạy việc nền —
        // tiến trình chỉ phục vụ API không đặt cùng gauge lần nữa (Prometheus sẽ thấy chuỗi trùng).
        if config.http.metrics {
            match modules.backlog_monitor() {
                Ok(monitor) => {
                    let monitor = monitor
                        .every(std::time::Duration::from_secs(
                            config.process.metrics_backlog_seconds,
                        ))
                        .max_database_labels(
                            usize::try_from(config.process.metrics_max_database_labels)
                                .unwrap_or(usize::MAX),
                        );
                    let mut stopped = background_stopped.clone();
                    background.spawn(monitor.run(async move {
                        let _ = stopped.wait_for(|stop| *stop).await;
                    }));
                }
                Err(error) => tracing::error!(error = %error, "cannot watch the queue backlog"),
            }
        }
        // Chế độ nhiều khách: kiểm migration của các placement mỗi phút (đặc tả 33).
        if let Some(registry) = modules.tenancy()
            && registry.mode() == TenancyMode::Multi
        {
            // Lỗi khai báo migration đã bị chặn lúc khởi động (`RequireApplied`); ở đây chỉ ghi log.
            match autoxide_host::tenancy::placements(&modules, &registry) {
                Ok(placements) => {
                    let mut stopped = background_stopped.clone();
                    background.spawn(placements.watch(PLACEMENT_CHECK_EVERY, async move {
                        let _ = stopped.wait_for(|stop| *stop).await;
                    }));
                }
                Err(error) => tracing::error!(error = %error, "cannot watch the placements"),
            }
        }
    }

    // Số request API theo khách (bước 35, hạn mức `kernel.api_requests`): tiến trình phục vụ API
    // ghi gộp vào sổ lượng dùng mỗi phút, và một lần nữa khi dừng.
    if role.serves_api() {
        let entitlements = modules.entitlements();
        let mut stopped = background_stopped.clone();
        background.spawn(async move {
            let node = uuid::Uuid::now_v7().to_string();
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                // Chỉ chép giá trị `bool` ra: guard của kênh `watch` không được giữ qua `.await`.
                let stop = tokio::select! {
                    _ = tick.tick() => false,
                    changed = stopped.changed() => changed.is_err() || *stopped.borrow(),
                };
                entitlements.flush_usage(&node, Timestamp::now().as_unix_seconds() / 60).await;
                if stop {
                    break;
                }
            }
        });
    }

    // Tín hiệu dừng tới thì chưa ngừng nhận kết nối ngay: bật cờ để `/health/ready` trả 503, vẫn
    // phục vụ thêm `drain` để bộ cân bằng tải kịp chuyển request sang tiến trình khác. Hết khoảng
    // đó future này mới xong, và `autoxide_host::http::serve` mới bắt đầu tắt (đếm `shutdown_grace` từ lúc ấy).
    open_files::warn_if_over_open_files(config.http.max_connections);
    let drain = config.http.drain;
    // Stream event (SSE) không tự kết thúc: đóng chúng ngay khi bắt đầu tắt, client nối lại sang
    // máy chủ khác bằng `Last-Event-ID` (bước 40 P5).
    let streams = modules.api::<autoxide_kernel::unstable::event::StreamHub>();
    // Lúc máy chủ bắt đầu tắt (hết `drain`): hạn `shutdown_grace` tính từ đó cho cả request lẫn task tách ra.
    let (closing_tx, closing) = tokio::sync::oneshot::channel();
    let shutdown = async move {
        shutdown.await;
        draining.start();
        if let Some(streams) = &streams {
            streams.close();
        }
        if !drain.is_zero() {
            tracing::info!(drain_seconds = drain.as_secs(), "shutting down: draining");
            tokio::time::sleep(drain).await;
        }
        let _ = closing_tx.send(tokio::time::Instant::now());
    };
    let outcome = autoxide_host::http::serve_with_limit(
        listener,
        router,
        shutdown,
        config.http.shutdown_grace,
        config.http.max_connections,
    )
    .await;
    match outcome {
        Ok(Shutdown::Graceful) => tracing::info!("stopped"),
        Ok(Shutdown::TimedOut) => tracing::warn!(
            grace_seconds = config.http.shutdown_grace.as_secs(),
            "stopped before every request finished; the remaining requests were cut off"
        ),
        Err(_) => {}
    }
    // Task request để lại chạy tiếp (lệnh có `Idempotency-Key` mà client đã ngắt, cùng việc lưu kết quả của nó): chờ
    // trong phần còn lại của `shutdown_grace`, trước khi đóng database — không thì kết quả đã làm mất, key bị khoá tới
    // hết hạn khoá.
    let deadline =
        closing.await.unwrap_or_else(|_| tokio::time::Instant::now()) + config.http.shutdown_grace;
    // Máy chủ đã ngừng: request còn sót (khi hết `shutdown_grace`) không được mở lệnh mới trong lúc đóng database.
    detached.close();
    let finished = detached::wait(&detached, deadline).await;
    let _ = stop_background.send(true);
    // Việc nền (worker chờ job đang chạy xong, có job hẹn tới vài giờ) cũng có hạn: cùng hạn `shutdown_grace`, tối thiểu
    // vài giây để việc ngắn (ghi gộp lượng dùng) kịp xong. Tới hạn, worker dừng job còn chạy và trả chúng về hàng đợi
    // (worker khác nhận ngay, không chờ hết lease 5 phút); quá thêm `PUT_BACK` thì dừng mọi việc nền — để còn đóng
    // database và đẩy log/trace trước khi orchestrator SIGKILL.
    let background_deadline = deadline.max(tokio::time::Instant::now() + BACKGROUND_FLOOR);
    let _ = cut_off_background.send(Some(background_deadline));
    let background_finished = loop {
        match tokio::time::timeout_at(background_deadline + PUT_BACK, background.join_next()).await
        {
            Ok(Some(Ok(()))) => {}
            Ok(Some(Err(error))) => {
                tracing::error!(error = %error, "background work stopped abnormally");
            }
            Ok(None) => break true,
            Err(_) => {
                tracing::warn!(
                    grace_seconds = config.http.shutdown_grace.as_secs(),
                    "stopped background work still running (jobs run again once their lease ends)"
                );
                background.abort_all();
                while background.join_next().await.is_some() {}
                break false;
            }
        }
    };
    // Module sống tới khi máy chủ dừng hẳn: service của chúng nằm trong module. Đóng pool placement (chờ kết nối trả
    // về) rồi mới bỏ module, như `Runtime::close` — chỉ khi máy chủ dừng êm: request bị cắt khi quá hạn vẫn chạy nền
    // và có thể giữ kết nối placement, chờ chúng thì tiến trình không bao giờ thoát. Khi đó bỏ module là đủ (pool tự
    // đóng khi bản sao cuối bị bỏ).
    // Task tách ra chưa xong cũng có thể giữ kết nối placement: như request bị cắt.
    if matches!(outcome, Ok(Shutdown::Graceful))
        && finished
        && background_finished
        && let Some(registry) = modules.tenancy()
    {
        autoxide_host::tenancy::close_placements(&registry).await;
    }
    drop(modules);
    let closed = database.close().await.map_err(|error| format!("database: {error}"));
    outcome.map_err(|error| format!("http: {error}"))?;
    closed
}

#[cfg(test)]
mod tests {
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
        let root =
            std::env::temp_dir().join(format!("autoxide-serve-{name}-{}", std::process::id()));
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
        let db =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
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
        let db =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
        let other =
            MigrationLock::acquire(&config, std::time::Duration::from_secs(5)).await.unwrap();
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
        let db =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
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
        let db =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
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
            let error = serve(settings(database), std::future::ready(())).await.unwrap_err();

            assert!(error.contains("migration(s) have not been applied"), "{error}");
            assert!(error.contains("first: kernel/m0001_create_secrets"), "{error}");
            assert!(error.contains("and ") && error.contains(" more"), "{error}");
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
            assert!(other.starts_with("HTTP/1.1 404"), "{other}");
            assert_eq!(server.await.unwrap(), Ok(()));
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
                ("AUTOXIDE_HTTP_DRAIN_SECONDS", "2"),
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
            while ready.starts_with("HTTP/1.1 200") && started.elapsed().as_secs() < 1 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                ready = get(address, "/health/ready").await;
            }
            let live = get(address, "/health/live").await;

            assert!(ready.starts_with("HTTP/1.1 503 Service Unavailable\r\n"), "{ready}");
            assert!(ready.contains(r#""code":"shutting_down""#), "{ready}");
            assert!(live.starts_with("HTTP/1.1 200 OK\r\n"), "{live}");
            assert!(started.elapsed().as_secs() < 2, "kiểm xong trước khi hết khoảng rút");
            assert_eq!(server.await.unwrap(), Ok(()));
            assert!(
                started.elapsed() >= std::time::Duration::from_secs(2),
                "dừng trước khi rút xong"
            );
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
            let db = autoxide_kernel::database::Database::connect(&settings.config.database)
                .await
                .unwrap();
            settings.modules.migrator().unwrap().up(&db).await.unwrap();

            let error = serve(settings, std::future::ready(())).await.unwrap_err();

            assert!(error.starts_with(&format!("http: cannot listen on `{address}`: ")), "{error}");
            assert!(
                error.contains("AUTOXIDE_HTTP_ADDRESS=127.0.0.1:8081"),
                "gợi ý cách sửa: {error}"
            );
        })
        .await
        .unwrap();
    }
}
