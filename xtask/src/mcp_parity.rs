//! Luật `mcp-parity` trên tài liệu của repo core (`docs/openapi.json`, `docs/mcp-tools.json`). Phần kiểm ở
//! `autoxide_cli::mcp_parity`, dùng chung với `cargo autoxide check` (module ở repo riêng).

use std::fs;
use std::path::Path;

use autoxide_cli::mcp_parity::{Names, Report, check_documents};
use serde_json::Value;

const NAMES: Names<'static> = Names {
    openapi: "docs/openapi.json",
    tools: "docs/mcp-tools.json",
    allow: "xtask/mcp-parity-allow.txt",
    pairs: "xtask/mcp-parity-pairs.txt",
};

pub fn check(root: &Path) -> Result<Report, String> {
    let read = |file: &str| -> Result<Value, String> {
        let text =
            fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
        serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))
    };
    let (openapi, tools) = (read(NAMES.openapi)?, read(NAMES.tools)?);
    let allow = fs::read_to_string(root.join(NAMES.allow)).unwrap_or_default();
    let pairs = fs::read_to_string(root.join(NAMES.pairs)).unwrap_or_default();
    check_documents(&openapi, &tools, &allow, &pairs, &NAMES)
}
