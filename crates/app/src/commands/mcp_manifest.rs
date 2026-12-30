//! Lệnh `autoxide mcp-manifest`: in hợp đồng tool MCP của cả chương trình.
//!
//! `docs/mcp-tools.json` (sinh bằng lệnh này) với tool như `docs/openapi.json` với endpoint: agent
//! viết cho bản cũ gọi tool theo tên và tham số đã biết, nên `cargo xtask api-diff` so file này với
//! bản ở tag phát hành trước và chặn thay đổi phá vỡ.

use std::process::ExitCode;

use autoxide_kernel::mcp::Tool;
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

/// Manifest dạng JSON dễ đọc, kết thúc bằng một dòng trống. Tất định: tool sắp theo tên, khoá của
/// object tự sắp (`serde_json` của workspace không bật `preserve_order`).
pub async fn render(settings: Settings) -> Result<String, String> {
    let runtime = runtime::start(settings, runtime::Migrations::Ignore).await?;
    let declared = runtime.modules.tools().and_then(|tools| {
        Ok((tools, runtime.modules.mcp_resources()?, runtime.modules.prompts()?))
    });
    runtime.close().await?;
    let (mut tools, mut resources, mut prompts) = declared.map_err(|error| error.to_string())?;
    tools.sort_by(|a, b| a.name().cmp(b.name()));
    resources.sort_by(|a, b| a.uri().cmp(b.uri()));
    prompts.sort_by(|a, b| a.name().cmp(b.name()));
    // Resource và prompt: hai resource của kernel (`llms.txt`, `openapi.json`) do lớp
    // HTTP thêm, không nằm ở đây.
    let manifest = json!({
        "manifest_version": 1,
        "tools": tools.iter().map(describe).collect::<Vec<Value>>(),
        "resources": resources.iter().map(|resource| json!({
            "uri": resource.uri(),
            "name": resource.name(),
            "description": resource.description(),
            "mime_type": resource.mime_type(),
            "permissions": resource.permission().map(|permission| permission.name()).into_iter().collect::<Vec<_>>(),
        })).collect::<Vec<Value>>(),
        "prompts": prompts.iter().map(|prompt| json!({
            "name": prompt.name(),
            "description": prompt.description(),
            "arguments": prompt.arguments().iter().map(|argument| json!({
                "name": argument.name,
                "description": argument.description,
                "required": argument.required,
            })).collect::<Vec<Value>>(),
            "tools": prompt.tools(),
        })).collect::<Vec<Value>>(),
    });
    let mut document = serde_json::to_string_pretty(&manifest)
        .map_err(|error| format!("cannot serialize the MCP tool manifest: {error}"))?;
    document.push('\n');
    Ok(document)
}

fn describe(tool: &Tool) -> Value {
    let permissions: Vec<&str> = tool.permissions().map(|permission| permission.name()).collect();
    let also: Vec<&str> = tool.also_required().iter().map(|permission| permission.name()).collect();
    let mut described = json!({
        "name": tool.name(),
        "title": tool.title(),
        "description": tool.description(),
        "permissions": permissions,
        "annotations": {
            "read_only": tool.is_read_only(),
            "destructive": tool.is_destructive(),
            "idempotent": tool.is_idempotent(),
            "open_world": tool.is_open_world(),
            "returns_secret": tool.is_secret(),
            "requires_approval_for_agent": tool.needs_approval_for_agent(),
        },
        "input_schema": tool.input_schema(),
        // Schema của kết quả thành công (`outputSchema` của `tools/list`), sinh từ kiểu trả về của tool.
        "output_schema": tool.output_schema(),
        // Việc nền theo dõi bằng task MCP: tool đọc trạng thái và tool huỷ (nếu có), tên đầy đủ.
        "background": tool.background().map(|background| {
            let module = tool.name().split('.').next().unwrap_or_default();
            json!({
                "status_tool": format!("{module}.{}", background.status_tool()),
                "cancel_tool": background.cancel_tool().map(|cancel| format!("{module}.{cancel}")),
            })
        }),
        // `experimental`: tool của module thử nghiệm, có thể đổi giữa các bản.
        "stability": if tool.is_experimental() { "experimental" } else { "official" },
        "deprecation": tool.deprecation().map(|deprecation| json!({
            "since": deprecation.since,
            "sunset": deprecation.sunset,
            "successor": deprecation.successor,
        })),
    });
    // Permission cần THÊM (mọi cái, ngoài một trong `permissions`); chỉ ghi khi có, để tool khác không đổi dòng nào.
    if !also.is_empty() {
        described["also_requires"] = json!(also);
    }
    // Mọi lời gọi MCP phải chờ duyệt (`requires_approval_over_mcp`), không chỉ của agent; chỉ ghi khi có.
    if tool.needs_approval_over_mcp() {
        described["annotations"]["requires_approval_over_mcp"] = json!(true);
    }
    // Đầu vào chạy ngay dù tool cần duyệt (`requires_approval_for_agent_unless`); cũng chỉ ghi khi có.
    if !tool.approval_unless().is_empty() {
        described["annotations"]["approval_unless"] = json!(tool.approval_unless());
    }
    described
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_testkit::TestDatabase;

    /// `docs/mcp-tools.json` là hợp đồng tool MCP; phải luôn khớp code. Lệch thì sinh lại:
    ///   cargo xtask regen
    #[tokio::test]
    async fn file_mcp_tools_trong_repo_khop_voi_code() {
        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let settings = settings::read(&source).unwrap();

            let generated = render(settings).await.unwrap();

            let committed = include_str!("../../../../docs/mcp-tools.json");
            assert_eq!(
                committed, generated,
                "`docs/mcp-tools.json` is out of date; regenerate it with \
                 `cargo xtask regen`"
            );
        })
        .await
        .unwrap();
    }
}
