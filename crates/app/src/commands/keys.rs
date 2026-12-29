//! Lệnh `autoxide keys`: khoá của khách cho dữ liệu lưu trữ.
//!
//! - `init`: tạo khoá cho mọi khách chưa có (trong kho `AUTOXIDE_KEY_STORE`) và ghi dấu vân tay vào database của
//!   khách. Không bao giờ thay khoá đã ghi nhận; chạy lại được.
//! - `status`: mỗi khách một dòng — trạng thái khoá và số khoá dữ liệu.
//! - `rotate-kek`: sau khi đổi `AUTOXIDE_SECRET_KEY` (khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`), bọc lại mọi khoá
//!   của khách và mọi khoá dữ liệu bọc bằng khoá của bản cài; không đổi khoá nào, không đổi dữ liệu. Xong thì nhắc
//!   `autoxide secrets remove-generated-key` khi khoá gốc tự sinh còn lưu trong database.

use std::process::ExitCode;

use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::{DataKeys, TenantKeyState};
use autoxide_kernel::unstable::tenancy::TenantAdmin;

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime::{self, Migrations};
use crate::settings;

#[derive(Debug, clap::Args)]
pub struct Arguments {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Clone, Copy, clap::Subcommand)]
enum Action {
    /// Create the key of every tenant that has none, in AUTOXIDE_KEY_STORE.
    ///
    /// A key already recorded is never replaced: when the key store lost it, this fails.
    /// Safe to run again.
    Init,
    /// Show, for every tenant, whether its key is in the key store and how many data keys it has.
    Status,
    /// Wrap every key again with the current AUTOXIDE_SECRET_KEY.
    ///
    /// Run it after setting a new AUTOXIDE_SECRET_KEY (with the old one in
    /// AUTOXIDE_SECRET_KEY_PREVIOUS); then remove the old key. Back up the key store again
    /// afterwards. Safe to run again.
    RotateKek,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let action = arguments.action;
    let outcome = run_with_observability(&config, async move {
        let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
        let outcome = act(&runtime.modules, action).await;
        runtime.close_after(Ok(outcome)).await
    });
    match outcome {
        Ok(Ok(report)) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Ok(Err(message)) => {
            eprintln!("{} keys: {message}", autoxide_kernel::program::name());
            ExitCode::from(EXIT_FAILURE)
        }
        Err(error) => report_failure(&error),
    }
}

async fn act(modules: &Modules, action: Action) -> Result<String, String> {
    let keys = modules.api::<DataKeys>().ok_or("the kernel did not start its data keys")?;
    let registry = modules.tenancy().ok_or("the kernel did not start its tenant registry")?;
    let tenants =
        autoxide_host::tenancy::all_tenants(&registry).await.map_err(|error| error.to_string())?;
    let mut lines = Vec::new();
    match action {
        Action::Init => {
            // Qua `TenantAdmin`: không tạo khoá cho khách đang bị xoá hẳn.
            let admin =
                modules.api::<TenantAdmin>().ok_or("the kernel did not start its tenants")?;
            for tenant in &tenants {
                let check = admin
                    .init_key(tenant.id())
                    .await
                    .map_err(|error| format!("tenant {}: {}", tenant.slug(), error.message()))?;
                lines.push(format!("{}: key ready ({})", tenant.slug(), check.as_str()));
            }
        }
        Action::Status => {
            for tenant in &tenants {
                let state = keys
                    .tenant_key_state(&database_of(&registry, tenant).await?, tenant.id())
                    .await
                    .map_err(|error| format!("tenant {}: {}", tenant.slug(), error.message()))?;
                let state = match state {
                    TenantKeyState::None => {
                        format!("no key (run `{}`)", autoxide_kernel::program::command("keys init"))
                    }
                    TenantKeyState::Ready => "key ready".to_owned(),
                    TenantKeyState::Missing => "KEY MISSING from the key store".to_owned(),
                    TenantKeyState::Destroyed => "key destroyed".to_owned(),
                    _ => "unknown".to_owned(),
                };
                let counts = keys
                    .counts(&database_of(&registry, tenant).await?, tenant.id())
                    .await
                    .map_err(|error| error.message())?
                    .into_iter()
                    .map(|count| {
                        format!(
                            "{} {}: {} active, {} retired",
                            count.purpose, count.kind, count.active, count.retired
                        )
                    })
                    .collect::<Vec<_>>();
                let counts = if counts.is_empty() {
                    String::new()
                } else {
                    format!("; {}", counts.join("; "))
                };
                lines.push(format!("{}: {state}{counts}", tenant.slug()));
            }
        }
        Action::RotateKek => {
            let provider = keys.provider().await.map_err(|error| error.message())?;
            let files = provider.rewrap_tenant_keys().await.map_err(|error| error.message())?;
            lines.push(format!("{files} tenant key(s) wrapped again"));
            let databases = registry.databases().await.map_err(|error| error.message())?;
            for (_, name, database) in databases {
                let rows = keys.rewrap(&database).await.map_err(|error| error.message())?;
                lines.push(format!("placement {name}: {rows} data key(s) wrapped again"));
            }
            // Bước kiểm khoá tự sinh lỗi thì vẫn in phần đã bọc lại.
            match super::secrets::generated_key_note(modules).await {
                Ok(Some(note)) => lines.push(note),
                Ok(None) => {}
                Err(error) => {
                    lines.push(error);
                    return Err(lines.join("\n"));
                }
            }
        }
    }
    if lines.is_empty() {
        return Ok("No tenant.".to_owned());
    }
    Ok(lines.join("\n"))
}

// Database của khách lấy qua sổ khách (`placement_database`): `TenantContext::database()` là nội bộ kernel. Kho khoá
// làm việc trên bảng của kernel ở database của khách, không qua handle lọc khách của module.
async fn database_of(
    registry: &autoxide_kernel::unstable::tenancy::DatabaseRegistry,
    tenant: &autoxide_kernel::tenancy::TenantContext,
) -> Result<autoxide_kernel::database::Database, String> {
    registry.placement_database(tenant.placement()).await.map_err(|error| error.message())
}
