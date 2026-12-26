//! Lệnh `autoxide events-manifest`: in danh mục event của cả chương trình, dạng JSON máy đọc được.
//!
//! `docs/events.json` (sinh bằng lệnh này qua `cargo xtask regen`) là hợp đồng event: module khác nghe event theo
//! tên, webhook gửi tên event trong trường `type`. `cargo xtask api-diff` so file này với bản ở tag phát hành trước:
//! event biến mất hay đổi phạm vi (`org_id`) là phá vỡ. Mọi trường sinh từ khai báo `Manifest::events`, không viết tay.

use std::process::ExitCode;

use autoxide_kernel::event::{EventInfo, EventScope};
use serde_json::{Value, json};

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime;
use crate::settings::{self, Settings};

pub fn run() -> ExitCode {
    // Hợp đồng đầy đủ: mọi module, kể cả module bản cài này đang tắt.
    let settings = match settings::load_for_documents() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    match run_with_observability(&config, render(settings)) {
        Ok(document) => {
            print!("{document}");
            ExitCode::SUCCESS
        }
        Err(error) => report_failure(&error),
    }
}

/// Danh mục dạng JSON dễ đọc, kết thúc bằng một dòng trống. Tất định: event theo tên (thứ tự của `EventCatalog`).
pub async fn render(settings: Settings) -> Result<String, String> {
    let runtime = runtime::start(settings, runtime::Migrations::Ignore).await?;
    let experimental = runtime.modules.experimental();
    let events: Vec<Value> = runtime
        .modules
        .events()
        .with_modules()
        .map(|(module, event)| describe(module, event, experimental.contains(&module)))
        .collect();
    runtime.close().await?;
    let manifest = json!({
        "manifest_version": 1,
        "events": events,
    });
    let mut document = serde_json::to_string_pretty(&manifest)
        .map_err(|error| format!("cannot serialize the event catalog: {error}"))?;
    document.push('\n');
    Ok(document)
}

fn describe(module: &str, event: &EventInfo, experimental: bool) -> Value {
    json!({
        "name": event.name(),
        "module": module,
        "description": event.description(),
        // `unit`: payload nêu `org_id` (người nhận giới hạn theo nhánh dựa vào nó); `tenant`: không có `org_id`.
        "scope": event.scope().map(|scope| match scope {
            EventScope::Unit => "unit",
            EventScope::Tenant => "tenant",
            _ => "other",
        }),
        // Permission để nhận event qua luồng thời gian thực (và để đăng ký webhook nhận nó); `null`: không phát.
        "stream_permission": event.stream_permission().map(|permission| permission.name()),
        "audience": event.has_audience(),
        // `true`: chỉ người nêu trong `recipient` của payload nhận qua luồng; không vào audit, không gửi webhook.
        "recipient": event.is_for_recipient(),
        // `experimental`: event của module thử nghiệm, có thể đổi giữa các bản.
        "stability": if experimental { "experimental" } else { "official" },
        // Trường payload (đường dẫn `after.email`) mà bên lưu lâu dài (audit) chỉ giữ dạng băm.
        "hashed": event.hashed_fields(),
        "deprecation": event.deprecation().map(|(since, successor)| json!({
            "since": since,
            "successor": successor,
        })),
        // JSON Schema của `data.payload` (event khai bằng `EventInfo::of`); `null`: payload chưa có hợp đồng (chỉ được
        // ở module thử nghiệm, luật `event-payload` của `cargo xtask check`).
        "payload": event.payload_schema(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_testkit::TestDatabase;

    /// `docs/events.json` là hợp đồng event; phải luôn khớp code. Lệch thì sinh lại: `cargo xtask regen`.
    #[tokio::test]
    async fn file_events_trong_repo_khop_voi_code() {
        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let settings = settings::read(&source).unwrap();

            let generated = render(settings).await.unwrap();

            let committed = include_str!("../../../../docs/events.json");
            assert_eq!(
                committed, generated,
                "`docs/events.json` is out of date; regenerate it with `cargo xtask regen`"
            );
        })
        .await
        .unwrap();
    }
}
