//! Lệnh `autoxide secrets reseal`: mã hoá lại mọi secret đã lưu bằng khoá hiện tại sau khi xoay `AUTOXIDE_SECRET_KEY`
//! (khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`). Kernel tự biết mọi cột niêm phong (cột module khai cho tách / gộp khách,
//! URL placement), làm theo lô, chạy lại được ([`SecretKey::reseal_stored`]). Rồi báo từng khoá `_PREVIOUS` còn được
//! giá trị nào cần không — chỉ gỡ khoá cũ khi lệnh báo không còn gì cần nó.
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
    /// AUTOXIDE_SECRET_KEY_PREVIOUS) on every server, and run `autoxide keys rotate-kek`; then
    /// remove each old key this command reports as no longer needed. With AUTOXIDE_SECRET_KEY set,
    /// it then removes the key generated earlier in the database once nothing needs it. Safe to
    /// run again.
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
        // Bước sau lỗi (vd không mở được một placement) thì vẫn in phần đã làm.
        let outcome = match reseal(&runtime.modules).await {
            Ok(report) => {
                let mut lines = vec![report];
                let mut failed = None;
                match previous_keys(&runtime.modules).await {
                    Ok(note) => lines.extend(note),
                    Err(error) => failed = Some(error),
                }
                if failed.is_none() {
                    match retire_stored_key(&runtime.modules).await {
                        Ok(note) => lines.extend(note),
                        Err(error) => failed = Some(error),
                    }
                }
                let text = lines.join("\n");
                match failed {
                    None => Ok(text),
                    Some(error) => Err(format!("{text}\n{error}")),
                }
            }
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

/// Mã hoá lại mọi giá trị niêm phong bằng khoá cũ; trả câu báo (mỗi cột một dòng).
async fn reseal(modules: &Modules) -> Result<String, String> {
    let key = modules.api::<SecretKey>().ok_or("the kernel did not start its secret key")?;
    let registry = modules.tenancy().ok_or("the kernel did not start its tenant registry")?;
    let columns = modules.sealed_columns().map_err(|error| error.to_string())?;
    let report = key.reseal_stored(&registry, &columns).await.map_err(|error| error.message())?;
    if report.total() == 0 {
        return Ok("Every stored secret is already encrypted with the current key.".to_owned());
    }
    let mut lines = vec![format!("{} secret(s) encrypted again:", report.total())];
    lines.extend(report.resealed.iter().map(|(place, count)| format!("  {place}: {count}")));
    Ok(lines.join("\n"))
}

/// Mỗi khoá của `AUTOXIDE_SECRET_KEY_PREVIOUS` còn được giá trị lưu nào cần không: câu báo (rỗng khi không đặt biến).
async fn previous_keys(modules: &Modules) -> Result<Vec<String>, String> {
    let key = modules.api::<SecretKey>().ok_or("the kernel did not start its secret key")?;
    let registry = modules.tenancy().ok_or("the kernel did not start its tenant registry")?;
    let keys = modules.api::<DataKeys>();
    let store = keys.as_ref().and_then(|keys| keys.store());
    let uses = match key.previous_key_uses(&registry, store).await {
        Ok(uses) => uses,
        // Đang dời khách: chưa nói chắc được; lệnh (mã hoá lại) vẫn thành công.
        Err(error) if error.code() == "kernel.stored_root_key_busy" => {
            return Ok(vec![error.message()]);
        }
        Err(error) => return Err(error.message()),
    };
    Ok(uses
        .iter()
        .enumerate()
        .map(|(index, uses)| {
            let position = index + 1;
            if uses.is_empty() {
                format!(
                    "Old key {position} of AUTOXIDE_SECRET_KEY_PREVIOUS: no stored value needs it. Remove it once \
                     links and tokens issued before the rotation may stop working (they last hours, not days)."
                )
            } else {
                let places = uses
                    .iter()
                    .map(|(place, count)| format!("{place} ({count})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Old key {position} of AUTOXIDE_SECRET_KEY_PREVIOUS: still needed by {places}. Keep it; run \
                     `autoxide keys rotate-kek` for wrapped keys, and this command again."
                )
            }
        })
        .collect())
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
    use super::*;

    #[tokio::test]
    async fn khong_co_gi_de_ma_hoa_lai() {
        // Khoá gốc tự sinh, không khoá cũ: không giá trị nào cần mã hoá lại, không có gì để báo về khoá cũ.
        autoxide_testkit::TestDatabase::run(async |database| {
            let source = autoxide_kernel::unstable::config::ConfigSource::from_pairs([(
                "DATABASE_URL",
                database.url(),
            )]);
            let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
            let config = autoxide_kernel::unstable::config::DatabaseConfig::read(&mut reader);
            let config = reader.finish(config).unwrap().0;
            let connected = autoxide_kernel::database::Database::connect(&config).await.unwrap();
            let mut modules = Modules::new(Vec::new()).unwrap();
            modules.migrator().unwrap().up(&connected).await.unwrap();
            modules.start(&connected).unwrap();
            assert_eq!(
                reseal(&modules).await.unwrap(),
                "Every stored secret is already encrypted with the current key."
            );
            assert!(previous_keys(&modules).await.unwrap().is_empty());
        })
        .await
        .unwrap();
    }
}
