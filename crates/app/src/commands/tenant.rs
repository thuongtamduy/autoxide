//! Lệnh `autoxide tenant`: quản lý khách từ máy chủ — tạo, xem, tạm khoá, mở lại, cấp
//! phát lại khách tạo hỏng giữa chừng. Chạy với quyền của người vận hành máy chủ (như `autoxide user`), gọi
//! cùng service với REST (`TenantAdmin`).

use std::process::ExitCode;

use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{PageQuery, PageRequest};
use autoxide_kernel::unstable::tenancy::{
    NewTenant, Tenant, TenantAdmin, TenantChanges, TenantFilter,
};

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime::{self, Migrations};
use crate::settings;

#[derive(Debug, clap::Args)]
pub struct Arguments {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Clone, clap::Subcommand)]
enum Action {
    /// Create a tenant and prepare it (needs AUTOXIDE_TENANCY_MODE=multi).
    Create {
        /// Short name: lower-case letters, digits and `-`.
        #[arg(long)]
        slug: String,
        /// Display name.
        #[arg(long)]
        name: String,
        /// Placement (database) for its data; `main` when omitted.
        #[arg(long)]
        placement: Option<String>,
        /// Parent tenant (id), for chains.
        #[arg(long)]
        parent: Option<uuid::Uuid>,
    },
    /// List the tenants, newest first.
    List,
    /// Show one tenant (id or slug).
    Show { tenant: String },
    /// Suspend a tenant: every request to it answers 403 until it is resumed.
    Suspend { tenant: String },
    /// Resume a suspended tenant.
    Resume { tenant: String },
    /// Make a tenant read-only: its data can still be read and exported and its users can sign
    /// in, but every change answers 403 until `writable`.
    ReadOnly { tenant: String },
    /// Let a read-only tenant change its data again.
    Writable { tenant: String },
    /// Prepare again a tenant whose creation stopped half-way (safe to run again).
    Provision { tenant: String },
    /// Tenant settings stored in the database.
    Settings {
        #[command(subcommand)]
        action: super::tenant_settings::SettingsAction,
    },
    /// List the rows of a tenant attached to an organization unit that is not in its tree (written
    /// before units had to exist): people with a tenant-wide grant see them in lists but cannot
    /// open them. With `--attach-to`, attach them to that unit.
    StrayUnits {
        /// Id or slug of the tenant.
        tenant: String,
        /// Attach the rows of the tables named with `--table` to this unit (the tenant's root, whose
        /// id is the tenant id, or a node of its tree).
        #[arg(long, requires = "table")]
        attach_to: Option<uuid::Uuid>,
        /// With `--attach-to`: a table to fix (repeat for several). Choose each table on purpose:
        /// a unit can mean more than a label (a rule, a bank account, a tax profile).
        #[arg(long, requires = "attach_to")]
        table: Vec<String>,
    },
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let action = arguments.action.clone();
    let outcome = run_with_observability(&config, async move {
        let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
        if let Action::Settings { action } = action {
            let outcome = super::tenant_settings::run(&runtime.modules, action)
                .await
                .map_err(|error| super::describe_error(&error));
            return runtime.close_after(Ok(outcome)).await;
        }
        let outcome = match runtime.modules.api::<TenantAdmin>() {
            Some(admin) => {
                execute(&admin, action).await.map_err(|error| super::describe_error(&error))
            }
            None => Err("the kernel did not start its tenant service".to_owned()),
        };
        runtime.close_after(Ok(outcome)).await
    });
    match outcome {
        Ok(Ok(report)) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Ok(Err(message)) => {
            eprintln!("{} tenant: {message}", autoxide_kernel::program::name());
            ExitCode::from(EXIT_FAILURE)
        }
        Err(error) => report_failure(&error),
    }
}

async fn execute(
    admin: &TenantAdmin,
    action: Action,
) -> Result<String, autoxide_kernel::error::Error> {
    match action {
        Action::StrayUnits { tenant, attach_to, table } => {
            let id = autoxide_kernel::tenancy::TenantId::from_uuid(admin.get(&tenant).await?.id);
            match attach_to {
                None => Ok(describe_stray(&tenant, &admin.stray_units(id).await?, None)),
                Some(to) => {
                    let to = autoxide_kernel::tenancy::OrgId::from_uuid(to);
                    let attached = admin.attach_stray_units(id, to, &table).await?;
                    Ok(describe_stray(&tenant, &attached, Some(to)))
                }
            }
        }
        Action::Create { slug, name, placement, parent } => {
            let input = NewTenant::new(slug, name).parent_id(parent).placement(placement);
            Ok(line(&admin.create(Actor::system(), input).await?))
        }
        Action::List => {
            let mut lines = Vec::new();
            let mut cursor = None;
            loop {
                let query = PageQuery::new(Some("200".to_owned()), cursor, None);
                let page =
                    admin.list(&TenantFilter::default(), &PageRequest::try_from(query)?).await?;
                lines.extend(page.data.iter().map(line));
                cursor = page.pagination.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(lines.join("\n"))
        }
        Action::Show { tenant } => Ok(line(&admin.get(&tenant).await?)),
        Action::Suspend { tenant } => set_status(admin, &tenant, "suspended").await,
        Action::Resume { tenant } => set_status(admin, &tenant, "active").await,
        Action::ReadOnly { tenant } => set_read_only(admin, &tenant, true).await,
        Action::Writable { tenant } => set_read_only(admin, &tenant, false).await,
        Action::Provision { tenant } => Ok(line(&admin.provision(Actor::system(), &tenant).await?)),
        // Chạy ở `run`, trước khi cần dịch vụ khách.
        Action::Settings { .. } => Err(autoxide_kernel::error::Error::internal(
            "tenant settings run before tenant services",
        )),
    }
}

async fn set_status(
    admin: &TenantAdmin,
    tenant: &str,
    status: &str,
) -> Result<String, autoxide_kernel::error::Error> {
    let found = admin.get(tenant).await?;
    let changes = TenantChanges::new().status(status);
    Ok(line(&admin.update(Actor::system(), found.id, changes, None).await?))
}

async fn set_read_only(
    admin: &TenantAdmin,
    tenant: &str,
    read_only: bool,
) -> Result<String, autoxide_kernel::error::Error> {
    let found = admin.get(tenant).await?;
    let changes = TenantChanges::new().read_only(read_only);
    Ok(line(&admin.update(Actor::system(), found.id, changes, None).await?))
}

/// Bản ghi gắn đơn vị ngoài cây, cho người đọc; `attached`: đã gắn về đơn vị này.
fn describe_stray(
    tenant: &str,
    units: &[autoxide_kernel::unstable::tenancy::StrayUnit],
    attached: Option<autoxide_kernel::tenancy::OrgId>,
) -> String {
    if units.is_empty() {
        return format!("Every row of tenant `{tenant}` is attached to a unit of its tree.");
    }
    let mut lines: Vec<String> = units
        .iter()
        .map(|unit| format!("{:>10}  {}.{} = {}", unit.rows, unit.table, unit.column, unit.org_id))
        .collect();
    let total: u64 = units.iter().map(|unit| unit.rows).sum();
    lines.push(match attached {
        Some(to) => format!("Attached {total} rows of tenant `{tenant}` to unit {to}."),
        None => format!(
            "{total} rows of tenant `{tenant}` are attached to a unit that is not in its tree; \
             attach a table's rows with `{program} tenant stray-units {tenant} --attach-to <unit> \
             --table <table>`.",
            program = autoxide_kernel::program::name()
        ),
    });
    lines.join("\n")
}

/// Một dòng mô tả khách.
fn line(tenant: &Tenant) -> String {
    format!(
        "{}  {}  {}{}  placement={}  \"{}\"",
        tenant.id,
        tenant.slug,
        tenant.status,
        if tenant.read_only { " (read-only)" } else { "" },
        tenant.placement,
        tenant.name
    )
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::database::Database;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_testkit::TestDatabase;

    use super::*;

    #[tokio::test]
    async fn liet_ke_va_tu_choi_tao_khach_o_che_do_mot_khach() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let settings = crate::settings::read(&source).unwrap();
            autoxide_testkit::prepare_from_template(
                &settings.config.database,
                &settings.modules.migrator().unwrap(),
            )
            .await;
            let database = Database::connect(&settings.config.database).await.unwrap();
            settings.modules.migrator().unwrap().up(&database).await.unwrap();
            database.close().await.unwrap();
            let runtime = runtime::start(settings, Migrations::RequireApplied).await.unwrap();
            let admin = runtime.modules.api::<TenantAdmin>().unwrap();
            let execute = async |action| execute(&admin, action).await;
            let listed = execute(Action::List).await.unwrap();
            assert!(listed.contains("default  active  placement=main"), "{listed}");
            let shown = execute(Action::Show { tenant: "default".to_owned() }).await.unwrap();
            assert_eq!(shown, listed);
            let create = Action::Create {
                slug: "acme".to_owned(),
                name: "Acme".to_owned(),
                placement: None,
                parent: None,
            };
            assert_eq!(execute(create).await.unwrap_err().code(), "tenant_single_mode");
            let refused = execute(Action::Suspend { tenant: "default".to_owned() }).await;
            assert_eq!(refused.unwrap_err().code(), "validation_failed");
            runtime.database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
