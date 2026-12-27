//! Dựng chương trình đang chạy từ cấu hình đã kiểm: kết nối database, khởi động
//! các module, ghép router. Mọi lệnh cần "cả hệ thống" (`serve`, `openapi`) đi qua
//! [`start`], nên chúng thấy đúng cùng một hệ thống.

use autoxide_host::metrics::{self, Metrics};
use autoxide_host::telemetry;
use autoxide_kernel::database::Database;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::config::Config;
use autoxide_kernel::unstable::event::Dispatcher;
use autoxide_kernel::unstable::http::Api;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::job::Worker;
use autoxide_kernel::unstable::module::Modules;

use crate::settings::Settings;

/// Lỗi khi bật `/metrics` mà không có port riêng; nói rõ cách sửa.
const METRICS_WITHOUT_ADDRESS: &str = "AUTOXIDE_HTTP_METRICS is on but AUTOXIDE_HTTP_METRICS_ADDRESS is not set: \
     /metrics has no authentication and would be public on the API port. Set AUTOXIDE_HTTP_METRICS_ADDRESS to a \
     separate address that only your monitoring can reach (for example 127.0.0.1:9100), or turn AUTOXIDE_HTTP_METRICS \
     off (metrics can still be sent with OTEL_EXPORTER_OTLP_ENDPOINT and AUTOXIDE_OTEL_METRICS=true).";

/// `/metrics` không có xác thực: trên port công khai ai cũng đọc được, nên cấu hình bật nó mà không có port riêng bị
/// từ chối (người vận hành chọn: port riêng hay tắt). Chỉ `serve` và `doctor` kiểm: lệnh CLI khác (`backup`,
/// `graphql-schema`…) không phục vụ `/metrics` nên không có gì để chặn.
pub fn check_metrics_address(config: &Config) -> Result<(), String> {
    if config.http.metrics && config.http.metrics_address.is_none() {
        return Err(METRICS_WITHOUT_ADDRESS.to_owned());
    }
    Ok(())
}

/// Chương trình đã khởi động xong, sẵn sàng phục vụ.
pub struct Runtime {
    pub config: Config,
    pub database: Database,
    /// Giữ các module sống cùng chương trình: chúng sở hữu service của mình.
    pub modules: Modules,
    pub api: Api,
    /// Bộ phát event; `serve` chạy nó nền, lệnh khác không cần.
    pub dispatcher: Dispatcher,
    /// Worker chạy job; `serve` chạy nó nền; `autoxide jobs` dùng nó để xem, chạy lại.
    pub worker: Worker,
    /// Cờ "đang tắt" mà `/health/ready` đọc; `serve` bật nó khi nhận tín hiệu dừng.
    pub draining: autoxide_host::http::Draining,
    /// Router chỉ có `/metrics`, khi số đo có port riêng (`AUTOXIDE_HTTP_METRICS_ADDRESS`):
    /// `serve` mở port đó; `/metrics` khi ấy không có trên port của API.
    pub metrics: Option<axum::Router>,
}

impl Runtime {
    /// Đóng mọi kết nối của chương trình: pool của từng placement rồi database chính, và chờ chúng đóng xong. Mọi lệnh
    /// CLI kết thúc bằng hàm này. Chỉ bỏ biến `Runtime` thì pool cũng được giải phóng (bỏ `Modules` dọn các sổ chung
    /// giữa module và kernel, không còn vòng tham chiếu), nhưng kết nối đóng ở nền, không ai chờ.
    pub async fn close(self) -> Result<(), String> {
        if let Some(registry) = self.modules.tenancy() {
            autoxide_host::tenancy::close_placements(&registry).await;
        }
        self.database.close().await.map_err(|error| format!("database: {error}"))
    }

    /// Like [`close`](Self::close), at the end of a command whose result is already known: a failure while closing
    /// is only logged and never replaces that result — the work is committed, and a generated password or key shown
    /// only once must still be printed.
    pub async fn close_after<T>(self, outcome: Result<T, String>) -> Result<T, String> {
        outcome_after_close(outcome, self.close().await)
    }
}

/// [`Runtime::close_after`] without the runtime: the command's `outcome` stays, a `closed` error is logged.
fn outcome_after_close<T>(
    outcome: Result<T, String>,
    closed: Result<(), String>,
) -> Result<T, String> {
    if let Err(error) = closed {
        tracing::warn!(error = %error, "the command finished, but closing the database connections failed");
    }
    outcome
}

/// Có đòi database đã áp dụng đủ migration trước khi khởi động không.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Migrations {
    /// Không kiểm: lệnh không chạm tới bảng của module (vd `openapi`).
    Ignore,
    /// Còn migration chưa áp dụng thì từ chối khởi động (vd `serve`): module chạy
    /// trên bảng chưa có hay bảng cũ sẽ hỏng giữa chừng, khó hiểu hơn nhiều.
    RequireApplied,
}

/// Kết nối database, khởi động từng module, rồi ghép router và tài liệu OpenAPI.
pub async fn start(settings: Settings, migrations: Migrations) -> Result<Runtime, String> {
    let Settings { config, mut modules, stand_ins, .. } = settings;
    // Lệnh in tài liệu là bên duy nhất đọc cấu hình bằng giá trị thế chỗ, và nó không đòi migration. Chạy thật thì không bao giờ.
    if migrations == Migrations::RequireApplied && !stand_ins.is_empty() {
        return Err(format!("required settings are not set: {}", stand_ins.join(", ")));
    }
    let database = Database::connect(&config.database).await.map_err(|error| error.to_string())?;
    if migrations == Migrations::RequireApplied
        && let Err(error) = require_applied(&modules, &database).await
    {
        let _ = database.close().await;
        return Err(error);
    }
    // Record của module khớp schema thật; chỉ khi migration đã đủ.
    if migrations == Migrations::RequireApplied
        && let Err(error) = modules.check_records(&database).await
    {
        let _ = database.close().await;
        return Err(error.to_string());
    }
    // Sổ database: chế độ (`AUTOXIDE_TENANCY_MODE`) và các placement.
    let registry = autoxide_host::tenancy::registry(
        database.clone(),
        config.database.clone(),
        config.tenancy.clone(),
    );
    let mut metrics_router = None;
    // Bộ thu số đo là toàn tiến trình: bật một lần, ở đây — khi phục vụ `/metrics`, khi gửi số đo qua OTLP,
    // hay cả hai (mỗi số đo đi tới cả hai nơi). TRƯỚC khi các module start: số đo module đăng ký ở 0 lúc start mà chưa có bộ thu
    // thì mất, và Prometheus không thấy một bộ đếm xuất hiện lần đầu ở 1 là đã tăng.
    let otlp_meter = telemetry::otlp_meter();
    if config.http.metrics || otlp_meter.is_some() {
        match Metrics::install(otlp_meter) {
            Ok(metrics) => {
                metrics.spawn_upkeep();
                // Port riêng: số đo không có xác thực, nên không để chung port công khai. (Chỉ gửi qua OTLP, hay
                // lệnh CLI không phục vụ: không mở `/metrics`; `serve` đã từ chối cấu hình thiếu port riêng.)
                if config.http.metrics && config.http.metrics_address.is_some() {
                    metrics_router = Some(metrics::router(metrics));
                }
            }
            Err(error) => {
                let _ = database.close().await;
                return Err(error.to_string());
            }
        }
    }
    if let Err(error) = modules.start_in(&registry) {
        // Đóng kết nối trước khi báo lỗi; lỗi khởi động quan trọng hơn lỗi lúc đóng.
        let _ = database.close().await;
        return Err(error.to_string());
    }
    // Khoá ký nằm trong database: ai có bản sao database cũng tính ngược được dấu IP của khách.
    // Chỉ cảnh báo ở tiến trình phục vụ API — lệnh CLI không cần nghe điều này.
    if config.process.role.serves_api()
        && modules.api::<SecretKey>().is_some_and(|key| !key.is_configured())
    {
        tracing::warn!(
            "AUTOXIDE_SECRET_KEY is not set: the root key is kept in the database, so anyone with \
             a copy of the database (a backup) can open the secrets stored encrypted and work \
             visitors' IP blocks back out of the stored hashes. Set it (outside the database, \
             the same on every server) in production."
        );
    }
    let background = modules.dispatcher().and_then(|dispatcher| {
        let worker = modules
            .worker(config.process.job_concurrency)?
            .blocked_delay(std::time::Duration::from_secs(config.process.job_blocked_delay));
        Ok((dispatcher, worker))
    });
    let (dispatcher, worker) = match background {
        Ok(background) => background,
        Err(error) => {
            let _ = database.close().await;
            return Err(error.to_string());
        }
    };
    let draining = autoxide_host::http::Draining::default();
    let root = autoxide_host::http::health_routes(database.clone(), draining.clone());
    // Bản sao đọc được hỏi ở nền (không trong request của probe): xem `watch_read_replica`. Chỉ tiến trình phục vụ
    // mới cần số đo này.
    if config.process.role.serves_api() {
        autoxide_host::http::watch_read_replica(database.clone(), draining.clone());
    }
    // Tiến trình chỉ làm việc nền (`worker`) không phục vụ API của module, chỉ health
    // check (và số đo) để hệ thống vận hành theo dõi.
    let (routes, authenticator, mcp) = if config.process.role.serves_api() {
        // Bộ xác thực (nếu một module công bố) được gắn vào mọi request.
        let mcp = modules
            .tools()
            .and_then(|tools| Ok((tools, modules.mcp_resources()?, modules.prompts()?)));
        let mcp = match mcp {
            Ok(mcp) => mcp,
            Err(error) => {
                let _ = database.close().await;
                return Err(error.to_string());
            }
        };
        (modules.routes(), modules.api::<dyn Authenticator>(), mcp)
    } else {
        (Vec::new(), None, (Vec::new(), Vec::new(), Vec::new()))
    };
    let (tools, resources, prompts) = mcp;
    let public_url = modules
        .api::<autoxide_kernel::public_url::PublicUrl>()
        .and_then(|url| url.base().ok().map(str::to_owned));
    let mut extras = autoxide_kernel::unstable::http::Extras::default()
        .authenticator(authenticator)
        .authorization_server(
            modules.api::<dyn autoxide_kernel::unstable::access::AuthorizationServer>(),
        )
        .idempotency(modules.api::<dyn IdempotencyStore>())
        .translations(modules.translations().clone())
        .permissions(modules.permissions().clone())
        .deprecations(modules.deprecations())
        .cors_headers(modules.cors_headers())
        .experimental(modules.experimental())
        .entitlements(modules.entitlements())
        .sync(modules.sync_resources())
        .graphql(modules.graphql())
        .tools(tools)
        .resources(resources)
        .prompts(prompts)
        .modules(modules.descriptions())
        .public_url(public_url);
    if let Some(registry) = modules.tenancy() {
        extras = extras.tenancy(registry);
    }
    let api = autoxide_kernel::unstable::http::build(&config.http, root, routes, extras);
    Ok(Runtime {
        config,
        database,
        modules,
        api,
        dispatcher,
        worker,
        draining,
        metrics: metrics_router,
    })
}

/// Lỗi nếu database còn migration chưa áp dụng; thông báo nêu số lượng, vài tên đầu và
/// lệnh cần chạy (`kernel.migrations_pending`).
pub(crate) async fn require_applied(modules: &Modules, database: &Database) -> Result<(), String> {
    let migrator = modules.migrator().map_err(|error| error.to_string())?;
    // Database mới hơn binary: báo lỗi `kernel.database_newer` (cách sửa), không phải lỗi migration chung.
    let pending =
        migrator.pending(database).await.map_err(|error| match error.database_newer() {
            Some(newer) => newer.error().message(),
            None => error.to_string(),
        })?;
    if pending.is_empty() {
        return Ok(());
    }
    Err(autoxide_host::migration::pending_error(&pending).message())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lỗi lúc đóng kết nối không thay kết quả đã có của lệnh.
    #[test]
    fn loi_luc_dong_khong_che_ket_qua() {
        let done =
            outcome_after_close(Ok::<_, String>("created"), Err("database: busy".to_owned()));
        assert_eq!(done, Ok("created"));
        let failed =
            outcome_after_close(Err::<(), _>("refused".to_owned()), Err("busy".to_owned()));
        assert_eq!(failed, Err("refused".to_owned()));
    }

    /// Chỉ `serve` và `doctor` hỏi `check_metrics_address`: bật `/metrics` mà thiếu port riêng thì lỗi, có port riêng
    /// hay tắt thì qua. Lệnh CLI khác (`backup`, `graphql-schema`…) không gọi nó nên không bị chặn.
    #[test]
    fn bat_so_do_thieu_port_rieng_chi_bi_kiem_o_ham_kiem() {
        use autoxide_kernel::unstable::config::ConfigSource;
        let config = |pairs: &[(&str, &str)]| {
            let source = ConfigSource::from_pairs(pairs.iter().copied());
            crate::settings::read(&source).unwrap().config
        };
        let error =
            check_metrics_address(&config(&[("AUTOXIDE_HTTP_METRICS", "true")])).unwrap_err();
        assert!(error.contains("AUTOXIDE_HTTP_METRICS_ADDRESS"), "{error}");
        assert!(check_metrics_address(&config(&[])).is_ok());
        let own_port = [
            ("AUTOXIDE_HTTP_METRICS", "true"),
            ("AUTOXIDE_HTTP_METRICS_ADDRESS", "127.0.0.1:9100"),
        ];
        assert!(check_metrics_address(&config(&own_port)).is_ok());
    }
}
