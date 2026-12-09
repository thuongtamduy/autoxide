//! `autoxide tenant settings prune`: cài đặt khách mà không module nào còn khai (module đã gỡ khỏi chương trình, hay
//! module đổi / bỏ một cài đặt) vẫn nằm trong database, kể cả secret đã mã hoá; REST trả `tenant_setting_unknown` cho
//! mọi thao tác trên nó, nên chỉ dọn được ở đây. Cài đặt của module đang tắt (có trong chương trình) được giữ.

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{StaleReport, StaleTenantSettings};

#[derive(Debug, Clone, clap::Subcommand)]
pub(crate) enum SettingsAction {
    /// Remove the stored tenant settings no module of this program declares any more (a module removed
    /// from the program, a setting a module renamed or dropped), in every tenant, secrets included. Settings
    /// of a module that is only turned off are kept. Each removal is recorded as `kernel.setting_changed`
    /// (audit log). Try `--dry-run` first.
    Prune {
        /// List what would be removed, change nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Chạy `tenant settings …`; trả nội dung in ra.
pub(crate) async fn run(modules: &Modules, action: SettingsAction) -> Result<String, Error> {
    let stale = modules
        .api::<StaleTenantSettings>()
        .ok_or_else(|| Error::internal("the kernel did not start its tenant settings"))?;
    let keep = turned_off(modules);
    match action {
        SettingsAction::Prune { dry_run: true } => {
            let found = stale.find(&keep).await?;
            Ok(describe(
                &found,
                "Would remove",
                "Run the same command without `--dry-run` to remove them.",
            ))
        }
        SettingsAction::Prune { dry_run: false } => {
            let removed = stale.prune(&keep).await?;
            Ok(describe(&removed, "Removed", ""))
        }
    }
}

/// Module có trong chương trình nhưng đang tắt: cài đặt của chúng không bị coi là thừa.
pub(crate) fn turned_off(modules: &Modules) -> Vec<&'static str> {
    modules.inactive().iter().map(|module| module.name).collect()
}

/// Một dòng mỗi cài đặt, rồi một dòng tổng; khách không mở được thì nói rõ (không để "không còn gì" che chúng).
pub(crate) fn describe(report: &StaleReport, verb: &str, next: &str) -> String {
    let skipped = match report.skipped_tenants {
        0 => String::new(),
        count => format!(
            "\nWARNING: {count} tenant(s) could not be opened (see the log) and were not looked at; run the \
             command again once they can be."
        ),
    };
    let settings = &report.settings;
    if settings.is_empty() {
        return format!(
            "No tenant setting is left over: every stored setting is declared by a module.{skipped}"
        );
    }
    let mut lines: Vec<String> = settings
        .iter()
        .map(|setting| {
            let secret = if setting.secret { " (secret)" } else { "" };
            format!("{}  {}{secret}", setting.tenant, setting.name)
        })
        .collect();
    lines.push(
        format!("{verb} {} setting(s) no module declares. {next}", settings.len())
            .trim_end()
            .to_owned(),
    );
    lines.join("\n") + &skipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::time::Timestamp;
    use autoxide_testkit::{TestApp, TestDatabase};
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

    /// Chương trình có mọi module của binary: cài đặt của `notifications` bản cũ (`link.unsubscribe`, nay không ai
    /// khai) và kết nối secret của một module đã gỡ — chạy thử chỉ liệt kê, chạy thật xoá và audit ghi lại.
    #[tokio::test]
    async fn prune_liet_ke_roi_xoa_va_ghi_audit() {
        TestDatabase::run(async |test| {
            let dir = std::env::temp_dir().join(format!("autoxide-prune-{}", uuid::Uuid::now_v7()));
            let mut builder = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
                .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
            for module in crate::modules::all() {
                builder = builder.boxed_module(module);
            }
            let app = builder.build().await.unwrap();
            let tenant = app.default_tenant();
            for (name, secret) in
                [("notifications.link.unsubscribe", false), ("gone.connection.smtp.password", true)]
            {
                let insert = Query::insert()
                    .into_table(Alias::new("kernel_tenant_settings"))
                    .columns(
                        ["tenant_id", "name", "value", "secret", "updated_by", "updated_at"]
                            .map(Alias::new),
                    )
                    .values_panic([
                        tenant.id().as_uuid().into(),
                        name.into(),
                        "old value".into(),
                        secret.into(),
                        Option::<uuid::Uuid>::None.into(),
                        Timestamp::now().into(),
                    ])
                    .to_owned();
                tenant.database().write().execute(&insert).await.unwrap();
            }

            let listed = run(app.modules(), SettingsAction::Prune { dry_run: true }).await.unwrap();
            assert!(listed.contains("gone.connection.smtp.password (secret)"), "{listed}");
            assert!(listed.contains("notifications.link.unsubscribe"), "{listed}");
            assert!(listed.contains("Would remove 2 setting(s)"), "{listed}");
            let removed =
                run(app.modules(), SettingsAction::Prune { dry_run: false }).await.unwrap();
            assert!(removed.contains("Removed 2 setting(s)"), "{removed}");
            let again = run(app.modules(), SettingsAction::Prune { dry_run: true }).await.unwrap();
            assert!(again.starts_with("No tenant setting is left over"), "{again}");

            // Event `kernel.setting_changed` tới audit: mỗi cài đặt bị xoá một dòng audit.
            let dispatcher = app.modules().dispatcher().unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
            let select = Query::select()
                .column(Alias::new("subject"))
                .from(Alias::new("audit_entry"))
                .and_where(Expr::col(Alias::new("action")).eq("kernel.setting_changed"))
                .to_owned();
            let rows = tenant.database().read().query_all(&select).await.unwrap();
            let mut subjects: Vec<String> =
                rows.iter().map(|row| row.try_get::<String>("", "subject").unwrap()).collect();
            subjects.sort();
            assert_eq!(
                subjects,
                [
                    "kernel.setting:gone.connection.smtp.password",
                    "kernel.setting:notifications.link.unsubscribe"
                ]
            );
            let _ = std::fs::remove_dir_all(&dir);
        })
        .await
        .unwrap();
    }
}
