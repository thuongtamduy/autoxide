//! Mỗi lệnh của CLI một file. Hàm `run` của lệnh trả mã thoát của tiến trình.

pub mod backup;
mod backup_checks;
mod backup_format;
pub(crate) mod backup_placements;
pub mod cli_manifest;
pub mod config;
pub mod copy;
pub mod demo;
pub mod doctor;
pub mod events_manifest;
pub mod graphql_schema;
pub mod healthcheck;
pub mod initial_password;
pub mod jobs;
pub mod keys;
pub mod mcp_manifest;
pub mod migrate;
pub mod modules;
pub mod openapi;
pub mod placement;
pub mod rollback;
pub mod secrets;
pub mod serve;
pub mod task;
pub mod tenant;
mod tenant_relocate;
mod tenant_settings;
pub mod upgrade;
pub mod user;

use std::future::Future;
use std::process::ExitCode;

use autoxide_kernel::unstable::config::ConfigErrors;

/// Mã thoát khi cấu hình sai: tách khỏi lỗi lúc chạy (1) để script phân biệt được.
pub const EXIT_INVALID_CONFIGURATION: u8 = 2;

/// In lỗi cấu hình ra stderr và trả mã thoát tương ứng. Mọi lệnh dùng chung hàm
/// này để thông báo giống nhau.
pub fn report_invalid_configuration(errors: &ConfigErrors) -> ExitCode {
    eprintln!("autoxide: {errors}");
    eprintln!();
    eprintln!("Settings come from environment variables and from `.env` in the current");
    eprintln!("directory. See `.env.example` for every setting and its default.");
    ExitCode::from(EXIT_INVALID_CONFIGURATION)
}

/// Mã thoát khi lệnh hỏng lúc chạy (không kết nối được database, migration lỗi…).
pub const EXIT_FAILURE: u8 = 1;

/// Một mã thoát của CLI, ghi vào `docs/cli.json` (hợp đồng: script dựa vào nó).
pub struct ExitCodeInfo {
    pub code: u8,
    /// Ý nghĩa, tiếng Anh (cho người viết script).
    pub meaning: &'static str,
    /// Lệnh dùng mã này; rỗng: mọi lệnh.
    pub commands: &'static [&'static str],
}

/// Mọi mã thoát chương trình dùng. Thêm mã mới thì thêm vào đây (`cargo xtask regen` ghi lại `docs/cli.json`); mã đã
/// phát hành không đổi nghĩa.
pub const EXIT_CODES: [ExitCodeInfo; 5] = [
    ExitCodeInfo { code: 0, meaning: "the command succeeded", commands: &[] },
    ExitCodeInfo {
        code: EXIT_FAILURE,
        meaning: "the command failed while running (database unreachable, a check failed, the server is not healthy…)",
        commands: &[],
    },
    ExitCodeInfo {
        code: EXIT_INVALID_CONFIGURATION,
        meaning: "the configuration is invalid, or the command line is wrong (unknown command or option, missing value)",
        commands: &[],
    },
    ExitCodeInfo {
        code: upgrade::EXIT_PARTIAL,
        meaning: "the main database was upgraded but some tenant databases were not; run the command again",
        commands: &["upgrade"],
    },
    ExitCodeInfo {
        code: task::EXIT_USAGE,
        meaning: "the task or one of its arguments is wrong",
        commands: &["task"],
    },
];

/// In lỗi lúc chạy ra stderr và trả mã thoát tương ứng.
pub fn report_failure(error: &str) -> ExitCode {
    eprintln!("autoxide: {error}");
    ExitCode::from(EXIT_FAILURE)
}

/// Chạy một lệnh chạm tới hệ thống: bật log và xuất trace, chạy `task` trong runtime
/// tokio, rồi đẩy nốt trace còn lại. Mọi lệnh như vậy đi qua hàm này để hành vi
/// giống nhau.
pub fn run_with_observability<T>(
    config: &autoxide_kernel::unstable::config::Config,
    task: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    // Thứ tự quan trọng: xuất trace phải được bật và tắt NGOÀI runtime tokio.
    let observability = crate::observability::init(config)?;
    let outcome = block_on(task);
    observability.shutdown();
    outcome
}

/// Cỡ stack mỗi thread của runtime tokio; cùng con số với `RUST_MIN_STACK` trong `.cargo/config.toml` (thread test).
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Chạy một việc `async` tới khi xong, từ hàm thường.
///
/// `main` của chương trình là hàm thường; các lệnh chạm database là `async`. Hàm
/// này dựng runtime tokio (bộ máy chạy code async) rồi chờ `task` chạy xong.
pub fn block_on<T>(task: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // Stack 8 MiB cho thread của tokio (mặc định 2 MiB): một request đi qua khoảng 20 lớp middleware
        // (`http::build`) rồi tới handler; bản debug mỗi lớp tốn nhiều stack nên tổng sát 2 MiB, tràn stack
        // thì cả tiến trình chết. Chỉ tốn bộ nhớ ảo — trang nào chưa dùng thì không chiếm RAM thật.
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
        .map_err(|error| format!("cannot start the async runtime: {error}"))?;
    runtime.block_on(task)
}

/// Lỗi của service cho người chạy lệnh đọc: mã, thông báo, nguyên nhân (lỗi nội bộ chỉ có nguyên
/// nhân ở đây — API thì giấu) và lỗi từng trường.
pub fn describe_error(error: &autoxide_kernel::error::Error) -> String {
    let mut text = error.to_string();
    for field in error.fields() {
        text.push_str(&format!("\n  {}: {}", field.field, field.message));
    }
    text
}

/// Số kết nối ghi và đọc tối đa của mỗi pool lệnh mở (database chính và từng placement).
pub(crate) const COMMAND_CONNECTIONS: u32 = 2;

/// Pool cỡ lệnh thay cho cỡ máy chủ (`AUTOXIDE_DATABASE_*_CONNECTIONS`, mặc định 10 + 10): lệnh không phục vụ request,
/// làm từng việc một (`upgrade`: chỉ `--parallel` placement chạy cùng lúc, mỗi placement pool riêng, mỗi lần ghi lên database
/// chính là một câu lệnh). Pool lớn không làm nhanh hơn mà còn phình ra khi máy bận: sqlx trả kết nối về pool bằng
/// một task nền, câu lệnh kế tiếp chưa thấy kết nối rảnh thì mở kết nối mới. `upgrade` dựng tới ba chương trình (chính
/// nó, bản sao lưu, `doctor`), nên pool cỡ máy chủ làm một Postgres bận hết chỗ (`too many clients`). (`doctor` khởi
/// động module ở chế độ `single`: giới hạn tới được database chính của nó; nó không mở pool placement.) `backup` /
/// `restore` cũng vậy: test chạy song song trên một Postgres bận từng hết chỗ ("pool timed out").
pub(crate) fn command_pools(mut settings: crate::settings::Settings) -> crate::settings::Settings {
    for size in [
        &mut settings.config.database.write_connections,
        &mut settings.config.database.read_connections,
        &mut settings.config.tenancy.write_connections,
        &mut settings.config.tenancy.read_connections,
    ] {
        *size = (*size).min(COMMAND_CONNECTIONS);
    }
    settings
}
