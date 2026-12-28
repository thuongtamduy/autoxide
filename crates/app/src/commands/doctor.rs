//! Lệnh `autoxide doctor`: kiểm bản cài đặt từng bước và nói cách sửa.
//!
//! Thứ tự: cấu hình → database (đọc và ghi, bản có được hỗ trợ không) → migration → khoá ký → từng bước kiểm module khai
//! (`StartContext::check`). Bước nền hỏng thì các bước dựa vào nó không chạy (báo `skipped`), để
//! người đọc thấy đúng một nguyên nhân thay vì một loạt lỗi kéo theo.

mod database_version;
mod update_check;

use std::process::ExitCode;

use autoxide_kernel::database::Database;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::doctor::{Finding, Status};
use autoxide_kernel::unstable::module::Modules;
use serde::Serialize;

use super::{EXIT_FAILURE, EXIT_INVALID_CONFIGURATION};
use crate::settings::{self, Settings};

#[derive(Debug, clap::Args)]
pub struct Arguments {
    /// Print the report as JSON (for scripts and AI agents) instead of text.
    #[arg(long)]
    json: bool,
}

/// Một dòng của báo cáo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Line {
    name: String,
    /// `ok`, `warning`, `failed`, hoặc `skipped` (không chạy vì bước nền trước đó hỏng).
    status: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

#[derive(Debug, Serialize)]
struct Report {
    healthy: bool,
    checks: Vec<Line>,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let (report, configuration_valid) = match settings::load() {
        Ok(settings) => match super::block_on(async { Ok(diagnose(settings, true).await) }) {
            Ok(lines) => (lines, true),
            Err(error) => return super::report_failure(&error),
        },
        Err(errors) => {
            let finding = Finding::failed(errors.to_string()).with_hint(
                "Settings come from environment variables and `.env`; see `.env.example` for \
                 every setting and its default.",
            );
            (vec![line("configuration", Some(finding))], false)
        }
    };
    let healthy = report.iter().all(|line| matches!(line.status, "ok" | "warning"));
    if arguments.json {
        let report = Report { healthy, checks: report };
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => return super::report_failure(&error.to_string()),
        }
    } else {
        print!("{}", render(&report, healthy));
    }
    if !configuration_valid {
        ExitCode::from(EXIT_INVALID_CONFIGURATION)
    } else if healthy {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_FAILURE)
    }
}

/// Cảnh báo vẫn tính là đạt: chạy được, chỉ nên sửa.
fn passes(finding: &Finding) -> bool {
    finding.status != Status::Failed
}

/// `None`: bước không chạy vì bước nền trước đó hỏng.
fn line(name: &str, finding: Option<Finding>) -> Line {
    match finding {
        Some(finding) => Line {
            name: name.to_owned(),
            status: match finding.status {
                Status::Ok => "ok",
                Status::Warning => "warning",
                Status::Failed => "failed",
            },
            message: finding.message,
            hint: finding.hint,
        },
        None => Line {
            name: name.to_owned(),
            status: "skipped",
            message: "Not run: an earlier check failed.".to_owned(),
            hint: None,
        },
    }
}

/// Các bước kiểm hỏng (`tên`, lời báo) — `autoxide upgrade` chạy lại `doctor` sau khi nâng. Không hỏi bản mới (vừa
/// nâng xong, và bước đó không bao giờ hỏng).
pub(crate) async fn failed_checks(settings: Settings) -> Vec<(String, String)> {
    diagnose(settings, false)
        .await
        .into_iter()
        .filter(|line| line.status == "failed")
        .map(|line| (line.name, line.message))
        .collect()
}

/// Chạy mọi bước sau khi cấu hình đã hợp lệ. `ask_update`: thêm bước `update` (gọi mạng) khi
/// `AUTOXIDE_UPDATE_CHECK` bật; nó chạy song song với các bước khác nên không làm lệnh chậm thêm.
async fn diagnose(settings: Settings, ask_update: bool) -> Vec<Line> {
    let update =
        (ask_update && settings.startup.update_check).then(|| tokio::spawn(update_check::probe()));
    let mut lines = diagnose_local(settings).await;
    if let Some(update) = update {
        let finding = update.await.unwrap_or_else(|error| {
            Finding::ok(format!("Could not check for a newer release ({error})."))
        });
        lines.push(line("update", Some(finding)));
    }
    lines
}

async fn diagnose_local(settings: Settings) -> Vec<Line> {
    let Settings { config, mut modules, values, .. } = settings;
    let mut lines = vec![line("configuration", Some(Finding::ok("The configuration is valid.")))];
    lines.push(line("modules", Some(Finding::ok(crate::modules::summary(&modules)))));
    if let Some(finding) = probe_renamed(&values) {
        lines.push(line("renamed_settings", Some(finding)));
    }
    if let Some(finding) = probe_hsts(&values, &config.http) {
        lines.push(line("hsts", Some(finding)));
    }
    if let Some(finding) = probe_rate_limit_store(&config) {
        lines.push(line("rate_limit_store", Some(finding)));
    }
    if let Err(message) = crate::runtime::check_metrics_address(&config) {
        lines.push(line(
            "metrics",
            Some(Finding::failed(message).with_hint(format!(
                "`{program} serve` refuses to start with this configuration.",
                program = autoxide_kernel::program::name()
            ))),
        ));
    }
    let database = match Database::connect(&config.database).await {
        Ok(database) => database,
        Err(error) => {
            lines.push(line(
                "database",
                Some(Finding::failed(error.to_string()).with_hint(
                    "Check DATABASE_URL, that the database server is running and that this \
                     server can reach it.",
                )),
            ));
            lines.extend(skipped(["migrations", "secret_key"]));
            return lines;
        }
    };
    let database_ok = probe_database(&database).await;
    let usable = passes(&database_ok);
    lines.push(line("database", Some(database_ok)));
    // Bản sao đọc không nằm trong `ping()` (hỏng thì server vẫn sẵn sàng): báo riêng, ở mức cảnh báo.
    if usable && let Some(Err(error)) = database.ping_read_replica().await {
        lines.push(line(
            "read_replica",
            Some(
                Finding::warning(format!("the read replica does not answer: {error}"))
                    .with_hint("Check DATABASE_READ_URL; reads fail until the replica is back."),
            ),
        ));
    }
    // Bản database ngoài danh sách được hỗ trợ chỉ là cảnh báo (docs/COMPATIBILITY.md).
    if usable {
        lines.push(line("database_version", Some(database_version::probe(&database).await)));
    }
    let migrations = if usable { Some(probe_migrations(&modules, &database).await) } else { None };
    let migrated = migrations.as_ref().is_some_and(passes);
    lines.push(line("migrations", migrations));
    // Module chạy trên bảng chưa có thì mọi bước sau chỉ báo lỗi kéo theo.
    // Record của module khớp schema rồi mới khởi động; lỗi nào cũng báo ở `modules`.
    let started = if migrated {
        match modules.check_records(&database).await {
            // Sổ database như lúc chạy thật (`runtime.rs`): bước kiểm của module thấy mọi khách trên mọi placement.
            Ok(()) => modules.start_in(&autoxide_host::tenancy::registry(
                database.clone(),
                config.database.clone(),
                config.tenancy.clone(),
            )),
            Err(error) => Err(error),
        }
    } else {
        Ok(())
    };
    if migrated && let Err(error) = started {
        lines.push(line(
            "modules",
            Some(Finding::failed(error.to_string()).with_hint(
                "A module could not start, or a record does not match its table; the message names the module and \
                 what is missing.",
            )),
        ));
        lines.extend(skipped(["secret_key"]));
    } else if migrated {
        let key = modules.api::<SecretKey>();
        lines.push(line("secret_key", Some(probe_secret_key(key.as_deref()).await)));
        for (module, check) in modules.checks() {
            let name = format!("{module}.{}", check.name);
            lines.push(line(&name, Some(check.run().await)));
        }
        if let Some(finding) = probe_stale_settings(&modules).await {
            lines.push(line("tenant_settings", Some(finding)));
        }
    } else {
        lines.extend(skipped(["secret_key"]));
    }
    // Sau khi (thử) khởi động module: lúc đó xem được cả database của từng placement.
    if usable && let Some(finding) = probe_dormant(&modules, &database).await {
        lines.push(line("modules_turned_off", Some(finding)));
    }
    // Bảng có dữ liệu mà không module nào sở hữu (module đã gỡ khỏi chương trình): backup dừng vì chúng.
    if migrated {
        match super::backup::unowned_problem(&modules, &database).await {
            Ok(None) => {}
            Ok(Some(problem)) => lines.push(line(
                "unowned_tables",
                Some(Finding::warning(problem).with_hint(format!(
                    "`{program} backup` and `{program} upgrade` stop on them. Install the program that has their \
                     module, drop the tables if their data is not needed, or pass `--leave-out-unowned` to back up \
                     without them.", program = autoxide_kernel::program::name(),
                ))),
            )),
            Err(error) => lines.push(line(
                "unowned_tables",
                Some(Finding::warning(format!("cannot look for tables of no module: {error}"))),
            )),
        }
    }
    // Như `Runtime::close`: `upgrade` gọi `doctor` trong cùng tiến trình, nên pool placement phải đóng thật.
    if let Some(registry) = modules.tenancy() {
        autoxide_host::tenancy::close_placements(&registry).await;
    }
    let _ = database.close().await;
    lines
}

/// Các bước không chạy được vì bước nền hỏng. Bước kiểm của module chỉ có sau `start`, nên ở
/// đây chỉ liệt kê các bước của chính lệnh.
fn skipped<const N: usize>(names: [&str; N]) -> Vec<Line> {
    names.iter().map(|name| line(name, None)).collect()
}

/// Hỏi database chính (kết nối ghi và đọc bản mới nhất); bản sao đọc riêng, xem `read_replica`.
async fn probe_database(database: &Database) -> Finding {
    match database.ping().await {
        Ok(()) => {
            Finding::ok(format!("Connected to {:?} for reading and writing.", database.backend()))
        }
        Err(error) => Finding::failed(format!("the database does not answer: {error}"))
            .with_hint("Check DATABASE_URL."),
    }
}

async fn probe_migrations(modules: &Modules, database: &Database) -> Finding {
    let pending = match modules.migrator() {
        Ok(migrator) => match migrator.pending(database).await {
            Ok(pending) => Ok(pending),
            Err(error) => match error.database_newer() {
                // Database mới hơn binary: không phải migration hỏng, cách sửa khác hẳn.
                Some(newer) => {
                    return Finding::failed(newer.error().message())
                        .with_hint(newer_database_hint(newer.module()));
                }
                None => Err(error.to_string()),
            },
        },
        Err(error) => Err(error.to_string()),
    };
    match pending {
        Ok(pending) if pending.is_empty() => Finding::ok("Every migration has been applied."),
        Ok(pending) => {
            let names: Vec<String> =
                pending.iter().map(|state| format!("{}/{}", state.module, state.name)).collect();
            // Bản cài mới có hàng chục migration: nêu vài cái đầu là đủ biết chuyện gì.
            const SHOWN: usize = 5;
            let mut listed = names.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
            if names.len() > SHOWN {
                listed.push_str(&format!(" and {} more", names.len() - SHOWN));
            }
            Finding::failed(format!("{} migration(s) have not been applied: {listed}", names.len()))
                .with_hint(format!(
                    "Run `{program} migrate up`.",
                    program = autoxide_kernel::program::name()
                ))
        }
        Err(error) => Finding::failed(error),
    }
}

/// Cách sửa khi database mới hơn binary. `rollback --to` chỉ lùi module có trong bảng phiên bản nhúng (`releases.rs`):
/// module ghép từ ngoài (`.module(…)`) bị nó để nguyên, nên khi đó chỉ khuyên chạy bản mới hay khôi phục backup.
fn newer_database_hint(module: &str) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let tracked = crate::releases::MigrationReleases::embedded()
        .is_ok_and(|releases| releases.tracks_module(module));
    if tracked {
        format!(
            "Run the newer Autoxide that migrated this database, or go back with `{program} rollback --to \
             {version}` run by that newer binary.",
            program = autoxide_kernel::program::name()
        )
    } else {
        format!(
            "Run the newer binary that migrated this database, or restore the backup taken before the upgrade: \
             module `{module}` is not in the release table of Autoxide {version}, so `{program} rollback --to` \
             leaves it as it is.",
            program = autoxide_kernel::program::name()
        )
    }
}

/// Module đang tắt mà database còn dữ liệu của nó: người nâng cấp phải thấy điều này. Tắt có chủ ý
/// (`-tên` trong `AUTOXIDE_MODULES`) thì chỉ là thông tin; không ai nói mà module không được chọn (vd vì bản mới đổi
/// hạng nó sang thử nghiệm) thì là LỖI, như lúc `serve` khởi động. Không có module nào
/// như vậy thì không có bước này.
pub(crate) async fn probe_dormant(modules: &Modules, database: &Database) -> Option<Finding> {
    match crate::modules::dormant_with_data(modules, database).await {
        Ok(dormant) if dormant.is_empty() => None,
        Ok(dormant) => {
            let (on_purpose, silent) = crate::modules::split_dormant(modules, dormant);
            if silent.is_empty() {
                let (message, hint) = crate::modules::dormant_notice(modules, &on_purpose);
                return Some(Finding::ok(message).with_hint(hint));
            }
            let (message, hint) = crate::modules::silent_dormant_error(modules, &silent);
            Some(Finding::failed(message).with_hint(hint))
        }
        Err(error) => Some(Finding::warning(format!(
            "cannot check for data of modules that are turned off: {error}"
        ))),
    }
}

/// Cài đặt khách đã lưu mà không module nào còn khai (module đã gỡ khỏi chương trình): không đọc, sửa hay xoá được qua
/// API, secret vẫn nằm đó. Chỉ là cảnh báo; không có thì không có bước này.
async fn probe_stale_settings(modules: &Modules) -> Option<Finding> {
    let stale = modules.api::<autoxide_kernel::unstable::tenancy::StaleTenantSettings>()?;
    let found = match stale.find(&super::tenant_settings::turned_off(modules)).await {
        Ok(report) if report.settings.is_empty() => return None,
        Ok(report) => report.settings,
        Err(error) => {
            return Some(Finding::warning(format!(
                "cannot look for left-over tenant settings: {error}"
            )));
        }
    };
    // Hàng nghìn khách có thể cùng một cài đặt thừa: nêu vài cái đầu là đủ biết chuyện gì.
    const SHOWN: usize = 5;
    let mut listed: Vec<String> = found
        .iter()
        .take(SHOWN)
        .map(|setting| format!("{} ({})", setting.name, setting.tenant))
        .collect();
    if found.len() > SHOWN {
        listed.push(format!("and {} more", found.len() - SHOWN));
    }
    Some(
        Finding::warning(format!(
            "{} stored tenant setting(s) are declared by no module of this program (a removed module?): {}",
            found.len(),
            listed.join(", ")
        ))
        .with_hint(format!(
            "Run `{program} tenant settings prune --dry-run` to list them all, then without `--dry-run` to remove \
             them.", program = autoxide_kernel::program::name(),
        )),
    )
}

/// Biến đặt bằng tên cũ (`Setting::renamed_from`): vẫn chạy tới bản major sau, nên chỉ cảnh báo.
fn probe_renamed(values: &[autoxide_kernel::unstable::config::SettingValue]) -> Option<Finding> {
    let warnings: Vec<String> =
        settings::rename_warnings(values).into_iter().map(|(_, _, warning)| warning).collect();
    (!warnings.is_empty()).then(|| {
        Finding::warning(warnings.join("; ")).with_hint(
            "Rename each variable in your environment or `.env`; old names stop working in the next major release.",
        )
    })
}

/// API công khai qua `https` mà không gửi HSTS: gợi ý, không lỗi. Không có URL công
/// khai `https` thì không có bước này.
fn probe_hsts(
    values: &[autoxide_kernel::unstable::config::SettingValue],
    http: &autoxide_kernel::unstable::config::HttpConfig,
) -> Option<Finding> {
    let public = values
        .iter()
        .find(|value| value.setting.name == "AUTOXIDE_HTTP_PUBLIC_URL")
        .map(|value| value.display_value())?;
    // Lược đồ không phân biệt hoa thường, như kernel (`HTTPS://` cũng là production).
    let https =
        public.trim().get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
    if !https {
        return None;
    }
    Some(if !http.security_headers.enabled || http.security_headers.hsts_seconds == 0 {
        Finding::warning(
            "The API is public over HTTPS but sends no Strict-Transport-Security header: a \
             browser may still try plain HTTP first.",
        )
        .with_hint(
            "HSTS is on by default with an `https` public URL: remove AUTOXIDE_HTTP_HSTS_SECONDS=0 \
             (or set it, for example `31536000`, one year) and keep \
             AUTOXIDE_HTTP_SECURITY_HEADERS on, once every client reaches the API over HTTPS.",
        )
    } else {
        Finding::ok(format!(
            "Strict-Transport-Security is sent with max-age={}.",
            http.security_headers.hsts_seconds
        ))
    })
}

/// Đếm rate limit trong database mà dùng SQLite: vẫn đúng nhưng vô ích — SQLite chỉ
/// cho một tiến trình máy chủ — và thêm lệnh ghi lên kết nối ghi duy nhất. Gợi ý, không lỗi.
fn probe_rate_limit_store(config: &autoxide_kernel::unstable::config::Config) -> Option<Finding> {
    let shared =
        config.http.rate_limit_store == autoxide_kernel::unstable::config::RateLimitStore::Database;
    let sqlite = config.database.url.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite;
    (shared && sqlite).then(|| {
        Finding::warning(
            "AUTOXIDE_HTTP_RATE_LIMIT_STORE=database with SQLite: SQLite runs one server process, \
             so counting in memory is just as exact and adds no writes.",
        )
        .with_hint("Use `memory` with SQLite; keep `database` for several servers on PostgreSQL.")
    })
}

async fn probe_secret_key(key: Option<&SecretKey>) -> Finding {
    // Khoá gốc hiện tại đã bị `secrets reseal` cho nghỉ: mọi việc cần khoá đều lỗi, `serve` từ chối khởi động.
    if let Some(key) = key
        && let Err(error) = key.check_current().await
        && error.code() == "kernel.secret_key_retired"
    {
        return Finding::failed(error.message()).with_hint(format!(
            "Set AUTOXIDE_SECRET_KEY to the current root key, on every server; or, to return to this key on \
             purpose, run `{program} secrets reinstate-key` then `{program} secrets reseal`.", program = autoxide_kernel::program::name(),
        ));
    }
    match key {
        // Khoá tự sinh đã bị gỡ sau khi đặt biến môi trường, rồi biến môi trường lại mất: mọi việc cần khoá đều lỗi.
        Some(key) if !key.is_configured() && key.stored_key_removed().await.unwrap_or(false) => {
            Finding::failed(
                "AUTOXIDE_SECRET_KEY is not set, and the key generated earlier was removed from the database \
                 after AUTOXIDE_SECRET_KEY replaced it: nothing that needs the root key works.",
            )
            .with_hint("Set AUTOXIDE_SECRET_KEY to the key this installation uses, on every server.")
        }
        Some(key) if !key.is_configured() => Finding::warning(
            "AUTOXIDE_SECRET_KEY is not set: the root key is kept in the database, so a copy of \
             the database (a backup) holds the key too — it can open the secrets stored \
             encrypted (two-step sign-in, webhook signing secrets) and work visitors' IP blocks \
             back out of stored hashes.",
        )
        .with_hint(
            "Set AUTOXIDE_SECRET_KEY (`openssl rand -base64 48`, the same on every server) before going live: \
             the server refuses to start without it once AUTOXIDE_HTTP_PUBLIC_URL is `https://` or \
             AUTOXIDE_TENANCY_MODE=multi.",
        ),
        // Khoá đã đặt bằng biến môi trường nhưng khoá tự sinh trước đó vẫn nằm trong database: bản sao database vẫn
        // mở được những gì khoá cũ đã mã hoá.
        Some(key) => match key.has_stored_key().await {
            Ok(false) => Finding::ok("The signing key is configured outside the database."),
            Ok(true) => Finding::warning(
                "AUTOXIDE_SECRET_KEY is set, but the root key generated earlier is still stored in the \
                 database: a copy of the database (a backup) can still open what that key encrypted.",
            )
            .with_hint(format!(
                "Run `{program} secrets reseal` (encrypts stored secrets again) and `{program} keys \
                 rotate-kek`, then `{program} secrets remove-generated-key` (refused while a table still needs \
                 the old key).", program = autoxide_kernel::program::name(),
            )),
            Err(error) => Finding::warning(format!(
                "cannot tell whether a root key is still stored in the database: {error}"
            )),
        },
        None => Finding::ok("The signing key is configured outside the database."),
    }
}

/// Báo cáo chữ: một dòng mỗi bước, gợi ý sửa thụt vào bên dưới.
fn render(lines: &[Line], healthy: bool) -> String {
    let mut out = String::new();
    for Line { name, status, message, hint } in lines {
        out.push_str(&format!("{status:<8} {name}: {message}\n"));
        if let Some(hint) = hint {
            out.push_str(&format!("         → {hint}\n"));
        }
    }
    let warnings = lines.iter().filter(|line| line.status == "warning").count();
    out.push_str(&match (healthy, warnings) {
        (true, 0) => "\nNo problems found.\n".to_owned(),
        (true, count) => {
            format!("\nNo failed checks; {count} warning(s) to look at before going live.\n")
        }
        (false, _) => {
            format!(
                "\nFix the failed checks above, then run `{program} doctor` again.\n",
                program = autoxide_kernel::program::name()
            )
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait as _;

    use super::*;

    fn settings(database_url: &str, dir: &std::path::Path) -> Settings {
        let files = dir.join("files").display().to_string();
        let mail = dir.join("mail").display().to_string();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database_url),
            ("AUTOXIDE_FILES_DIR", files.as_str()),
            ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
        ]);
        crate::settings::read(&source).unwrap()
    }

    /// HSTS chỉ được nhắc khi API công khai qua `https`.
    #[test]
    fn nhac_hsts_khi_url_cong_khai_la_https() {
        let probe = |pairs: &[(&str, &str)]| {
            // URL `https` là production: khoá gốc bắt buộc, đặt sẵn cho mọi trường hợp.
            let key = ("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123");
            let source = ConfigSource::from_pairs(pairs.iter().copied().chain([key]));
            let settings = crate::settings::read(&source).unwrap();
            probe_hsts(&settings.values, &settings.config.http).map(|finding| finding.status)
        };
        assert_eq!(probe(&[]), None);
        assert_eq!(probe(&[("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")]), None);
        let https = ("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com");
        // URL `https` tự bật HSTS; chỉ cảnh báo khi người vận hành tắt nó.
        assert_eq!(probe(&[https]), Some(Status::Ok));
        assert_eq!(probe(&[https, ("AUTOXIDE_HTTP_HSTS_SECONDS", "0")]), Some(Status::Warning));
        assert_eq!(
            probe(&[https, ("AUTOXIDE_HTTP_SECURITY_HEADERS", "false")]),
            Some(Status::Warning)
        );
        assert_eq!(probe(&[https, ("AUTOXIDE_HTTP_HSTS_SECONDS", "600")]), Some(Status::Ok));
    }

    /// `database` + SQLite: nhắc dùng `memory`.
    #[test]
    fn nhac_khi_dem_rate_limit_trong_sqlite() {
        let probe = |pairs: &[(&str, &str)]| {
            let source = ConfigSource::from_pairs(pairs.iter().copied());
            let settings = crate::settings::read(&source).unwrap();
            probe_rate_limit_store(&settings.config).map(|finding| finding.status)
        };
        let sqlite = ("DATABASE_URL", "sqlite://data/autoxide.sqlite");
        let shared = ("AUTOXIDE_HTTP_RATE_LIMIT_STORE", "database");
        assert_eq!(probe(&[sqlite]), None);
        assert_eq!(probe(&[sqlite, shared]), Some(Status::Warning));
        assert_eq!(probe(&[("DATABASE_URL", "postgres://u:p@localhost/db"), shared]), None);
    }

    /// Khoá gốc: chưa đặt biến môi trường → cảnh báo; đã đặt mà khoá tự sinh trước đó còn nằm trong database →
    /// cảnh báo kèm lệnh gỡ; không còn → ổn. Trên cả hai database.
    #[tokio::test]
    async fn canh_bao_khi_khoa_goc_con_luu_trong_database() {
        TestDatabase::run(async |test| {
            let dir =
                std::env::temp_dir().join(format!("autoxide-doctor-{}", uuid::Uuid::now_v7()));
            let setup = settings(test.url(), &dir);
            let database = Database::connect(&setup.config.database).await.unwrap();
            // Chỉ bảng của kernel (`kernel_secrets`).
            let modules = Modules::new(Vec::new()).unwrap();
            modules.migrator().unwrap().up(&database).await.unwrap();

            let generated = SecretKey::new(database.clone(), None);
            generated.derive("test/a").await.unwrap();
            let finding = probe_secret_key(Some(&generated)).await;
            assert_eq!(finding.status, Status::Warning);
            assert!(finding.message.contains("is not set"), "{}", finding.message);

            let configured = SecretKey::new(
                database.clone(),
                Some(b"a-configured-secret-that-is-long-enough-0123".to_vec()),
            );
            let finding = probe_secret_key(Some(&configured)).await;
            assert_eq!(finding.status, Status::Warning);
            assert!(finding.message.contains("still stored"), "{}", finding.message);
            assert!(
                finding
                    .hint
                    .as_deref()
                    .is_some_and(|hint| hint.contains("autoxide secrets reseal")),
                "{:?}",
                finding.hint
            );

            let write = database.write();
            let backend = write.get_database_backend();
            let delete = "DELETE FROM kernel_secrets";
            write
                .execute_raw(autoxide_kernel::database::statement(backend, delete, []))
                .await
                .unwrap();
            assert_eq!(probe_secret_key(Some(&configured)).await.status, Status::Ok);

            // Khoá tự sinh đã gỡ (có dấu) mà máy chủ lại không đặt biến môi trường: lỗi, không phải cảnh báo.
            let mark = "INSERT INTO kernel_secrets (name, value, created_at) \
                        VALUES ('signing_key_retired', '', CURRENT_TIMESTAMP)";
            write
                .execute_raw(autoxide_kernel::database::statement(backend, mark, []))
                .await
                .unwrap();
            let unset = SecretKey::new(database.clone(), None);
            let finding = probe_secret_key(Some(&unset)).await;
            assert_eq!(finding.status, Status::Failed, "{}", finding.message);

            // Khoá gốc đã bị `secrets reseal` cho nghỉ: lỗi, gợi ý đặt khoá hiện tại hay quay lại có chủ đích.
            let old = b"an-old-root-key-that-is-long-enough-0123456".to_vec();
            let mut modules = Modules::new(Vec::new()).unwrap();
            modules.start(&database).unwrap();
            configured
                .clone()
                .with_previous(vec![old.clone()])
                .reseal_stored(&modules.tenancy().unwrap(), &[])
                .await
                .unwrap();
            let finding =
                probe_secret_key(Some(&SecretKey::new(database.clone(), Some(old)))).await;
            assert_eq!(finding.status, Status::Failed, "{}", finding.message);
            assert!(finding.message.contains("retired"), "{}", finding.message);
            assert!(
                finding.hint.as_deref().is_some_and(|hint| hint.contains("reinstate-key")),
                "{:?}",
                finding.hint
            );
            assert_eq!(probe_secret_key(Some(&configured)).await.status, Status::Ok);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    fn statuses(lines: &[Line]) -> Vec<(&str, &str)> {
        lines.iter().map(|line| (line.name.as_str(), line.status)).collect()
    }

    /// Bản cài mới: báo migration chưa áp dụng (kèm lệnh), bỏ qua các bước sau. Áp dụng xong
    /// thì chạy bước kiểm của từng module; chỉ có cảnh báo thì vẫn đạt — trên cả hai database.
    #[tokio::test]
    async fn ban_cai_moi_roi_sau_khi_migrate() {
        TestDatabase::run(async |test| {
            let dir =
                std::env::temp_dir().join(format!("autoxide-doctor-{}", uuid::Uuid::now_v7()));

            let lines = diagnose(settings(test.url(), &dir), false).await;
            assert_eq!(
                statuses(&lines),
                [
                    ("configuration", "ok"),
                    ("modules", "ok"),
                    ("database", "ok"),
                    // Bản database của CI (PostgreSQL 19, SQLite nhúng) là bản được hỗ trợ. Dòng này đỏ thì máy đang
                    // chạy test trên bản PostgreSQL khác, hay bản 19 đã hết được vá (13/11/2031): đừng sửa bài test.
                    ("database_version", "ok"),
                    ("migrations", "failed"),
                    ("secret_key", "skipped")
                ]
            );
            // Module đang chạy và đang tắt; test đọc cấu hình với mọi module.
            assert!(lines[1].message.contains("modules run: mail, files,"), "{}", lines[1].message);
            assert!(lines[1].message.ends_with("No module is turned off."), "{}", lines[1].message);
            assert_eq!(lines[4].hint.as_deref(), Some("Run `autoxide migrate up`."));
            assert!(lines[4].message.contains(" more"), "{}", lines[4].message);

            let setup = settings(test.url(), &dir);
            autoxide_testkit::prepare_from_template(
                &setup.config.database,
                &setup.modules.migrator().unwrap(),
            )
            .await;
            let database = Database::connect(&setup.config.database).await.unwrap();
            setup.modules.migrator().unwrap().up(&database).await.unwrap();
            database.close().await.unwrap();

            let lines = diagnose(settings(test.url(), &dir), false).await;
            let found = statuses(&lines);
            for expected in [
                ("migrations", "ok"),
                ("secret_key", "warning"),
                // Bản cài mới chưa có bản backup theo lịch nào.
                ("kernel.backup_age", "warning"),
                ("auth.administrator", "warning"),
                // Chưa đặt khoá ký access token: khoá dẫn từ khoá gốc (ổn định), không phải cảnh báo.
                ("auth.token_secret", "ok"),
                ("files.storage", "ok"),
                ("mail.smtp", "warning"),
                // Chưa nhập danh mục đơn vị hành chính.
                ("address.administrative_units", "warning"),
            ] {
                assert!(found.contains(&expected), "{expected:?} not in {found:?}");
            }
            assert!(lines.iter().all(|line| line.status != "failed"), "{lines:?}");
            let text = render(&lines, true);
            assert!(text.contains("→ Run `autoxide user create"), "{text}");
            assert!(!text.contains("→ Set AUTOXIDE_AUTH_TOKEN_SECRET"), "{text}");
            assert!(
                text.ends_with("No failed checks; 5 warning(s) to look at before going live.\n"),
                "{text}"
            );

            // Database được một bản mới hơn migrate: báo `kernel.database_newer` và cách sửa riêng,
            // không phải "migration hỏng".
            let database = Database::connect(&setup.config.database).await.unwrap();
            let write = database.write();
            let sql = "INSERT INTO kernel_migrations (version, applied_at) \
                       VALUES ('m9999_from_a_newer_release', 0)";
            write
                .execute_raw(autoxide_kernel::database::statement(
                    write.get_database_backend(),
                    sql,
                    [],
                ))
                .await
                .unwrap();
            database.close().await.unwrap();
            let lines = diagnose(settings(test.url(), &dir), false).await;
            let migrations = lines.iter().find(|line| line.name == "migrations").unwrap();
            assert_eq!(migrations.status, "failed");
            assert!(migrations.message.contains("m9999_from_a_newer_release"), "{migrations:?}");
            assert!(migrations.message.contains("newer Autoxide"), "{migrations:?}");
            let hint = migrations.hint.as_deref().unwrap_or_default();
            assert!(hint.contains("rollback --to"), "{hint}");
            assert!(newer_database_hint("bookmarks").contains("restore the backup"));
            let _ = std::fs::remove_dir_all(dir);
        })
        .await
        .unwrap();
    }

    /// Biến đặt bằng tên cũ: cảnh báo kèm cách sửa, không hỏng, không in giá trị.
    #[test]
    fn bao_bien_dat_bang_ten_cu() {
        const RENAMED: autoxide_kernel::config::Setting =
            autoxide_kernel::config::Setting::new("AUTOXIDE_NEW_NAME", "A renamed setting.")
                .with_default("1")
                .renamed_from(&["AUTOXIDE_OLD_NAME"]);
        let probe = |pairs: &[(&str, &str)]| {
            let source = ConfigSource::from_pairs(pairs.iter().copied());
            let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
            let _: u32 = reader.get(&RENAMED).unwrap();
            probe_renamed(reader.values())
        };
        assert!(probe(&[("AUTOXIDE_NEW_NAME", "2")]).is_none());
        let finding = probe(&[("AUTOXIDE_OLD_NAME", "4242")]).unwrap();
        assert_eq!(finding.status, Status::Warning);
        assert!(finding.message.contains("rename it to AUTOXIDE_NEW_NAME"), "{}", finding.message);
        assert!(!finding.message.contains(char::is_numeric), "{}", finding.message);
    }

    #[test]
    fn json_cho_ai_agent() {
        let report = Report {
            healthy: false,
            checks: vec![
                line("migrations", Some(Finding::failed("1 pending").with_hint("Run it."))),
                line("secret_key", None),
            ],
        };
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::json!({
                "healthy": false,
                "checks": [
                    {"name": "migrations", "status": "failed", "message": "1 pending", "hint": "Run it."},
                    {"name": "secret_key", "status": "skipped", "message": "Not run: an earlier check failed."}
                ]
            })
        );
    }
}
