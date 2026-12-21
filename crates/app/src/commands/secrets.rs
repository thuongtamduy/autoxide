//! Lệnh `autoxide secrets reseal`: mã hoá lại mọi secret đã lưu bằng khoá hiện tại sau khi xoay `AUTOXIDE_SECRET_KEY`
//! (khoá cũ ở `AUTOXIDE_SECRET_KEY_PREVIOUS`). Kernel tự biết mọi cột niêm phong (cột module khai cho tách / gộp khách,
//! URL placement), làm theo lô, chạy lại được ([`SecretKey::reseal_stored`]). Rồi báo từng khoá `_PREVIOUS` còn được
//! giá trị nào cần không — chỉ gỡ khoá cũ khi lệnh báo không còn gì cần nó.
//!
//! Lệnh `autoxide secrets remove-generated-key`: khi đã đặt `AUTOXIDE_SECRET_KEY`, gỡ khoá gốc chương trình từng tự
//! sinh trong database ([`retire_stored_key`]) — chỉ khi không còn giá trị mã hoá nào cần nó; còn thì báo chỗ. Lệnh
//! riêng, người vận hành tự gọi: blind index, link huỷ nhận, URL webhook làm bằng khoá đó không đếm được, gỡ là chúng
//! hết khớp — không tự gỡ ở cuối lệnh khác.
//!
//! Lệnh `autoxide secrets reinstate-key`: gỡ dấu "đã nghỉ" mà `reseal` đặt cho khoá gốc cũ, khi người vận hành cố ý
//! quay lại khoá đó (đặt nó vào `AUTOXIDE_SECRET_KEY`, khoá mới hơn vào `_PREVIOUS`, rồi chạy `reseal`). Lệnh riêng,
//! không phải tác dụng phụ của `reseal`: shell còn biến cũ chạy `reseal` thì bị từ chối, không lặng lẽ quay về khoá cũ.

use std::process::ExitCode;

use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::{DataKeys, ResealReport};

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
    /// Encrypt every stored secret again with the current AUTOXIDE_SECRET_KEY.
    ///
    /// Run it after setting a new AUTOXIDE_SECRET_KEY (with the old one in
    /// AUTOXIDE_SECRET_KEY_PREVIOUS) on every server, and run `keys rotate-kek`; then
    /// remove each old key this command reports as no longer needed. Safe to run again. Once
    /// every value is encrypted with the current key, it retires the old keys: a server that
    /// starts with one as AUTOXIDE_SECRET_KEY refuses to start (it lists them).
    Reseal,
    /// Remove the root key generated earlier in the database, once AUTOXIDE_SECRET_KEY is set.
    ///
    /// Refused while an encrypted value still needs it (run `reseal` and `keys
    /// rotate-kek` first). Keyed hashes, unsubscribe links and provider webhook URLs made with it
    /// stop matching: run it once those may.
    RemoveGeneratedKey,
    /// Return to a root key that `reseal` retired, on purpose.
    ///
    /// Run it with that key as AUTOXIDE_SECRET_KEY (the newer key in AUTOXIDE_SECRET_KEY_PREVIOUS),
    /// then `secrets reseal`: it encrypts every stored secret with this key again and
    /// retires the newer one. Servers that start with a retired key refuse to start.
    ReinstateKey,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    let action = arguments.action;
    let settings = match settings::load() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    let outcome = run_with_observability(&config, async move {
        let runtime = runtime::start(settings, Migrations::RequireApplied).await?;
        let outcome = match action {
            Action::Reseal => reseal_all(&runtime.modules).await,
            Action::RemoveGeneratedKey => match retire_stored_key(&runtime.modules).await {
                Ok(note) => Ok(note.unwrap_or_else(|| {
                    "No root key generated earlier is stored in the database (or AUTOXIDE_SECRET_KEY is not set)."
                        .to_owned()
                })),
                Err(error) => Err(error),
            },
            Action::ReinstateKey => reinstate_key(&runtime.modules).await,
        };
        runtime.close_after(Ok(outcome)).await
    });
    match outcome {
        Ok(Ok(report)) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Ok(Err(message)) => {
            eprintln!("{} secrets: {message}", autoxide_kernel::program::name());
            ExitCode::from(EXIT_FAILURE)
        }
        Err(error) => report_failure(&error),
    }
}

/// `reseal`: mã hoá lại, báo khoá cũ, nhắc khoá tự sinh còn trong database.
async fn reseal_all(modules: &Modules) -> Result<String, String> {
    // Bước sau lỗi (vd không mở được một placement) thì vẫn in phần đã làm.
    match reseal(modules).await {
        Ok(report) => {
            let mut lines = vec![report];
            match previous_keys(modules).await {
                Ok(note) => lines.extend(note),
                Err(error) => return Err(format!("{}\n{error}", lines.join("\n"))),
            }
            match generated_key_note(modules).await {
                Ok(note) => lines.extend(note),
                Err(error) => return Err(format!("{}\n{error}", lines.join("\n"))),
            }
            Ok(lines.join("\n"))
        }
        Err(error) => Err(error),
    }
}

/// Những thứ dẫn từ khoá gốc mà không mang `key_id`: không đếm được, gỡ khoá là chúng hết khớp.
const NOT_COUNTED: &str = "keyed hashes made with it (privacy data subjects and requests, the `mail` message log), \
     unsubscribe links in emails already sent, provider webhook URLs (copy them again from `GET \
     /api/v1/kernel/connections/webhooks`), and links or tokens signed before the rotation";

/// Đã đặt `AUTOXIDE_SECRET_KEY` mà khoá tự sinh còn trong database: câu nhắc lệnh gỡ (người vận hành tự quyết).
pub(super) async fn generated_key_note(modules: &Modules) -> Result<Option<String>, String> {
    let Some(key) = modules.api::<SecretKey>() else { return Ok(None) };
    if !key.is_configured() || !key.has_stored_key().await.map_err(|error| error.message())? {
        return Ok(None);
    }
    Ok(Some(format!(
        "The root key generated earlier is still stored in the database (a backup can open what it \
         encrypted). Once no old-key place is reported and these may stop matching — {NOT_COUNTED} — run \
         `{program} secrets remove-generated-key`.",
        program = autoxide_kernel::program::name(),
    )))
}

/// Mã hoá lại mọi giá trị niêm phong bằng khoá cũ; trả câu báo (mỗi cột một dòng).
async fn reseal(modules: &Modules) -> Result<String, String> {
    let key = modules.api::<SecretKey>().ok_or("the kernel did not start its secret key")?;
    let registry = modules.tenancy().ok_or("the kernel did not start its tenant registry")?;
    let columns = modules.sealed_columns().map_err(|error| error.to_string())?;
    let report = key.reseal_stored(&registry, &columns).await.map_err(|error| error.message())?;
    outcome(&report)
}

/// Câu báo của một lượt `reseal`; lỗi (thoát khác 0) khi còn giá trị mang khoá khác sau lượt quét.
fn outcome(report: &ResealReport) -> Result<String, String> {
    let mut lines = if report.total() == 0 {
        vec!["Every stored secret is already encrypted with the current key.".to_owned()]
    } else {
        let mut lines = vec![format!("{} secret(s) encrypted again:", report.total())];
        lines.extend(report.resealed.iter().map(|(place, count)| format!("  {place}: {count}")));
        lines
    };
    // Còn giá trị mang khoá khác sau lượt quét: không khoá nào nghỉ — thoát lỗi để script / CI không coi là xong.
    if !report.left.is_empty() {
        lines.push(format!(
            "Values encrypted with another key were written during this run ({}), by a process with another \
             AUTOXIDE_SECRET_KEY (a server still running with an old key, or another `reseal` run), so no key was \
             retired. Restart every server with the current key, then run this command again.",
            report.left.join(", ")
        ));
        return Err(lines.join("\n"));
    }
    if !report.retired.is_empty() {
        lines.push(format!(
            "Retired: {}. A server that starts with a retired key as AUTOXIDE_SECRET_KEY refuses to start.",
            report.retired.join(", ")
        ));
    }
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
                    "Old key {position} of AUTOXIDE_SECRET_KEY_PREVIOUS: no encrypted value needs it any more. \
                     Removing it still makes these stop matching: {NOT_COUNTED}. Keep it at least as long as that \
                     data must match."
                )
            } else {
                let places = uses
                    .iter()
                    .map(|(place, count)| format!("{place} ({count})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Old key {position} of AUTOXIDE_SECRET_KEY_PREVIOUS: still needed by {places}. Keep it: run \
                     `{program} keys rotate-kek` for wrapped keys and this command again; values in short-lived \
                     tokens go away when the tokens expire.", program = autoxide_kernel::program::name()
                )
            }
        })
        .collect())
}

/// Gỡ khoá gốc tự sinh còn lưu trong database, khi đã đặt `AUTOXIDE_SECRET_KEY`: câu báo cho người vận hành
/// (`None`: không có khoá nào để gỡ). Còn giá trị cần khoá đó, hay đang chuyển khách: lỗi nêu chỗ, khoá ở lại;
/// `autoxide doctor` tiếp tục cảnh báo tới khi gỡ được.
async fn retire_stored_key(modules: &Modules) -> Result<Option<String>, String> {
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
             key. Restart every server; database backups made before now still hold the old key. These made with \
             it no longer match: "
                .to_owned()
                + NOT_COUNTED
                + ".",
        )),
        Ok(false) => Ok(None),
        Err(error) => Err(error.message()),
    }
}

/// Gỡ dấu "đã nghỉ" của khoá gốc hiện tại: câu báo cho người vận hành.
async fn reinstate_key(modules: &Modules) -> Result<String, String> {
    let key = modules.api::<SecretKey>().ok_or("the kernel did not start its secret key")?;
    match key.reinstate_current().await {
        Ok(true) => Ok(format!(
            "The current root key is no longer retired: servers may start with it again. Run \
                        `{program} secrets reseal` now (the newer key in AUTOXIDE_SECRET_KEY_PREVIOUS): it encrypts \
                        every stored secret with this key and retires the newer one.",
            program = autoxide_kernel::program::name()
        )),
        Ok(false) => Ok("The current root key is not retired: nothing to do.".to_owned()),
        Err(error) => Err(error.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Câu báo của `reseal`: liệt kê khoá đã nghỉ; còn giá trị mang khoá khác thì lỗi (lệnh thoát khác 0), nêu chỗ.
    #[test]
    fn bao_khoa_da_nghi_va_loi_khi_con_gia_tri_khoa_khac() {
        let mut report = ResealReport::default();
        report.resealed.insert("main: vault_items.secret".to_owned(), 2);
        report.retired.push("old key 1 of AUTOXIDE_SECRET_KEY_PREVIOUS".to_owned());
        let text = outcome(&report).unwrap();
        assert!(text.starts_with("2 secret(s) encrypted again:"), "{text}");
        assert!(text.contains("Retired: old key 1 of AUTOXIDE_SECRET_KEY_PREVIOUS."), "{text}");

        let mut report = ResealReport::default();
        report.left.push("main: vault_items.secret".to_owned());
        let error = outcome(&report).unwrap_err();
        assert!(error.contains("(main: vault_items.secret)"), "{error}");
        assert!(error.contains("no key was retired"), "{error}");
    }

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
            assert_eq!(
                reinstate_key(&modules).await.unwrap(),
                "The current root key is not retired: nothing to do."
            );

            // Khoá tự sinh bị `reseal` (với khoá cấu hình) cho nghỉ: `reinstate-key` gỡ dấu, khoá dùng lại được.
            let configured = autoxide_kernel::secret::SecretKey::new(
                connected.clone(),
                Some(b"a-configured-secret-that-is-long-enough-0123".to_vec()),
            );
            let registry = modules.tenancy().unwrap();
            configured.reseal_stored(&registry, &[]).await.unwrap();
            // Khoá của `modules` đã kiểm lúc `reseal` ở trên (tiến trình đang chạy giữ khoá): kiểm bằng tiến trình mới.
            let restarted = || autoxide_kernel::secret::SecretKey::new(connected.clone(), None);
            let error = restarted().check_current().await.unwrap_err();
            assert_eq!(error.code(), "kernel.secret_key_retired");
            assert!(reinstate_key(&modules).await.unwrap().contains("no longer retired"));
            restarted().check_current().await.unwrap();
        })
        .await
        .unwrap();
    }
}
