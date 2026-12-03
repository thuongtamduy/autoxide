//! Lệnh `autoxide graphql-schema`: in schema GraphQL (SDL) chiếu từ tài liệu OpenAPI của cả chương trình (bước 71
//! G7). Giữ ở `docs/schema.graphql` (sinh bằng `cargo xtask regen`) để mọi thay đổi schema hiện ra khi xem lại.

use std::process::ExitCode;

use super::{report_failure, report_invalid_configuration, run_with_observability};
use crate::runtime;
use crate::settings::{self, Settings};

pub fn run() -> ExitCode {
    // Hợp đồng đầy đủ: mọi module, kể cả module bản cài này đang tắt (như `autoxide openapi`).
    let settings = match settings::load_everything() {
        Ok(settings) => settings,
        Err(errors) => return report_invalid_configuration(&errors),
    };
    let config = settings.config.clone();
    match run_with_observability(&config, render(settings)) {
        Ok(schema) => {
            print!("{schema}");
            ExitCode::SUCCESS
        }
        Err(error) => report_failure(&error),
    }
}

/// Schema GraphQL dạng SDL, kết thúc bằng một dòng trống. Lỗi khi quan hệ module khai không chiếu được.
pub async fn render(settings: Settings) -> Result<String, String> {
    let runtime = runtime::start(settings, runtime::Migrations::Ignore).await?;
    let schema = runtime.api.graphql_schema();
    runtime.close().await?;
    let mut schema = schema?;
    if !schema.ends_with('\n') {
        schema.push('\n');
    }
    Ok(schema)
}
