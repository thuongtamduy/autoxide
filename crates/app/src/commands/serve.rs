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
    let settings = match settings::load_for_server() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let task = async move {
        for (name, nearest) in settings::unknown_variables() {
            tracing::warn!(
                variable = %name,
                did_you_mean = ?nearest,
                "this AUTOXIDE_ variable is not a setting and is ignored (run `{program} config` for the list)", program = autoxide_kernel::program::name()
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
        if autoxide_host::database::sqlite_file_has_no_tables(file).await {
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
    runtime::check_metrics_address(&settings.config)?;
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
    // Khoá gốc đã bị `secrets reseal` cho nghỉ: từ chối khởi động ngay (không chờ request đầu tiên cần khoá mới lỗi,
    // và health check của lượt thay máy chủ không xanh nhầm).
    if let Some(key) = runtime.modules.api::<autoxide_kernel::secret::SecretKey>()
        && let Err(error) = key.check_current().await
    {
        startup::release(prepared).await;
        let _ = runtime.close().await;
        return Err(error.message());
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
        // Gauge tồn đọng: chỉ khi có `/metrics`, và chỉ ở tiến trình chạy việc nền —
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
        // Chế độ nhiều khách: kiểm migration của các placement mỗi phút.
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

    // Số request API theo khách (hạn mức `kernel.api_requests`): tiến trình phục vụ API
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
    // máy chủ khác bằng `Last-Event-ID`.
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
    let outcome =
        autoxide_host::http::serve_with_config(listener, router, shutdown, &config.http).await;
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
mod tests;
