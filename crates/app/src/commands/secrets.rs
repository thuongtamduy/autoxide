//! Lệnh `autoxide secrets reseal`: mã hoá lại mọi secret đã lưu bằng khoá hiện tại
//! — sau khi xoay `AUTOXIDE_SECRET_KEY` (khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`), hay để mã hoá
//! secret chữ thường còn sót của bản cũ. Chạy mọi task `<module>.reseal_secrets` module khai
//! (`StartContext::task`), theo thứ tự đăng ký; chạy lại được.
//!
//! Khi đã đặt `AUTOXIDE_SECRET_KEY`, lệnh này và `autoxide keys rotate-kek` kết thúc bằng việc gỡ khoá gốc chương
//! trình từng tự sinh trong database ([`retire_stored_key`]) — chỉ khi không còn giá trị nào cần nó; còn thì báo chỗ.

use std::process::ExitCode;

use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::DataKeys;

use super::{EXIT_FAILURE, report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime::{self, Migrations};
use crate::settings;

/// Tên task một module khai để mã hoá lại secret của nó.
const RESEAL_TASK: &str = "reseal_secrets";

#[derive(Debug, clap::Args)]
pub struct Arguments {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Encrypt every stored secret again with the current AUTOXIDE_SECRET_KEY.
    ///
    /// Run it after setting a new AUTOXIDE_SECRET_KEY (with the old one in
    /// AUTOXIDE_SECRET_KEY_PREVIOUS); then remove the old key. With AUTOXIDE_SECRET_KEY set, it
    /// then removes the key generated earlier in the database once nothing needs it. Safe to run
    /// again.
    Reseal,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let Action::Reseal = arguments.action;
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let outcome = run_with_observability(&config, async move {
        let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
        // Bước gỡ khoá lỗi (vd không mở được một placement) thì vẫn in phần đã mã hoá lại.
        let outcome = match reseal(&runtime.modules).await {
            Ok(report) => match retire_stored_key(&runtime.modules).await {
                Ok(Some(note)) => Ok(format!("{report}\n{note}")),
                Ok(None) => Ok(report),
                Err(error) => Err(format!("{report}\n{error}")),
            },
            Err(error) => Err(error),
        };
        runtime.close_after(Ok(outcome)).await
    });
    match outcome {
        Ok(Ok(report)) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Ok(Err(message)) => {
            eprintln!("autoxide secrets reseal: {message}");
            ExitCode::from(EXIT_FAILURE)
        }
        Err(error) => report_failure(&error),
    }
}

/// Chạy mọi task `<module>.reseal_secrets`; trả câu báo (mỗi module một dòng).
async fn reseal(modules: &Modules) -> Result<String, String> {
    let tasks = modules.tasks().map_err(|error| error.to_string())?;
    let mut lines = Vec::new();
    for (name, task) in &tasks {
        if name.rsplit_once('.').map(|(_, task)| task) != Some(RESEAL_TASK) {
            continue;
        }
        let args = task.parse(&[]).map_err(|error| error.to_string())?;
        tracing::info!(task = name.as_str(), "re-encrypting stored secrets");
        let done = task.run(&args).await.map_err(|error| format!("{name}: {error}"))?;
        lines.push(format!("{name}: {done}"));
    }
    if lines.is_empty() {
        return Ok("No module keeps encrypted secrets yet; nothing to do.".to_owned());
    }
    Ok(lines.join("\n"))
}

/// Gỡ khoá gốc tự sinh còn lưu trong database, khi đã đặt `AUTOXIDE_SECRET_KEY`: câu báo cho người vận hành
/// (`None`: không có khoá nào để gỡ). Còn giá trị cần khoá đó thì báo chỗ, không lỗi — lệnh gọi (mã hoá lại) vẫn
/// thành công; `autoxide doctor` tiếp tục cảnh báo tới khi gỡ được.
pub(super) async fn retire_stored_key(modules: &Modules) -> Result<Option<String>, String> {
    let Some(key) = modules.api::<SecretKey>() else { return Ok(None) };
    if !key.is_configured() {
        return Ok(None);
    }
    let registry = modules.tenancy().ok_or("the kernel did not start its tenant registry")?;
    let keys = modules.api::<DataKeys>();
    let store = keys.as_ref().and_then(|keys| keys.store());
    match key.retire_stored_key(&registry, store).await {
        Ok(true) => Ok(Some(
            "Removed the key generated earlier from the database: AUTOXIDE_SECRET_KEY is now the only root \
             key. Restart every server; database backups made before now still hold the old key."
                .to_owned(),
        )),
        Ok(false) => Ok(None),
        // Từ chối (còn giá trị cần khoá, đang chuyển khách): khoá ở lại, lệnh vẫn thành công — `doctor` còn cảnh báo.
        Err(error)
            if matches!(
                error.code(),
                "kernel.stored_root_key_in_use" | "kernel.stored_root_key_busy"
            ) =>
        {
            Ok(Some(error.message()))
        }
        Err(error) => Err(error.message()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use autoxide_kernel::error::Error;
    use autoxide_kernel::module::Module;
    use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};

    use super::*;
    use autoxide_kernel::module::Manifest;

    struct Reseal;

    #[async_trait::async_trait]
    impl TaskRun for Reseal {
        async fn run(&self, _: &TaskArgs) -> Result<String, Error> {
            Ok("2 secret(s) encrypted again".to_owned())
        }
    }

    struct Vault;

    impl Module for Vault {
        fn manifest(&self) -> Manifest {
            Manifest::new("vault", "")
        }

        fn start(
            &mut self,
            context: &mut autoxide_kernel::module::StartContext<'_>,
        ) -> Result<(), Error> {
            context.task(Task::new(RESEAL_TASK, "Encrypt the secrets again.", Arc::new(Reseal)))?;
            context.task(Task::new("other", "Something else.", Arc::new(Reseal)))?;
            Ok(())
        }
    }

    #[tokio::test]
    async fn chay_moi_task_reseal_secrets() {
        // Task chỉ đăng ký trong `start`: khởi động module trên database thử rồi mới chạy.
        autoxide_testkit::TestDatabase::run(async |database| {
            let modules =
                crate::commands::task::tests::started(database.url(), vec![Box::new(Vault)]).await;
            assert_eq!(
                reseal(&modules).await.unwrap(),
                "vault.reseal_secrets: 2 secret(s) encrypted again"
            );
            let none = crate::commands::task::tests::started(database.url(), Vec::new()).await;
            assert!(reseal(&none).await.unwrap().contains("nothing to do"));
        })
        .await
        .unwrap();
    }
}
