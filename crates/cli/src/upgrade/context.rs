//! Getter và hàm đăng ký cũ của `StartContext` (0.21) → `context.kernel::<…>()` / `context.contribute::<dyn …>(…)`.
//! Chỉ đổi lời gọi trên tên tham số kiểu `&mut StartContext` của chính file đó.

use crate::source::{find_word, is_ident_byte};

use super::edit::{Edit, Log};
use super::endpoint::matching;

/// (getter cũ, kiểu handle mới, getter cũ đã trả `Result`).
const HANDLES: &[(&str, &str, bool)] = &[
    ("outbox", "autoxide_kernel::event::Outbox", true),
    ("jobs", "autoxide_kernel::job::JobQueue", false),
    ("sync_log", "autoxide_kernel::unstable::sync::SyncLog", false),
    ("control_plane", "autoxide_kernel::db::ControlPlane", false),
    ("tenancy", "autoxide_kernel::unstable::tenancy::DatabaseRegistry", false),
    ("org_settings", "autoxide_kernel::unstable::tenancy::OrgSettingCatalog", false),
    ("entitlements", "autoxide_kernel::entitlement::EntitlementsHandle", false),
    ("personal_data_export", "autoxide_kernel::privacy::PersonalDataExport", false),
    ("retention_catalog", "autoxide_kernel::privacy::RetentionCatalog", false),
    ("resources", "autoxide_kernel::resource::ResourceDirectory", false),
    ("posting_verification", "autoxide_kernel::unstable::access::PostingVerification", false),
    ("suggest_sources", "autoxide_kernel::unstable::suggest::SuggestSources", false),
    ("summary_metrics", "autoxide_kernel::unstable::summary::SummaryMetrics", false),
    ("reason_codes", "autoxide_kernel::unstable::reasons::ReasonCodes", false),
    ("custom_fields", "autoxide_kernel::unstable::custom_fields::CustomFields", false),
    ("text_overrides", "autoxide_kernel::unstable::texts::TextOverrides", false),
    ("connection_status", "autoxide_kernel::unstable::connections::ConnectionStatus", false),
    ("blocks", "autoxide_kernel::unstable::blocks::Blocks", false),
    ("analytics_catalog", "autoxide_kernel::unstable::analytics::AnalyticsCatalog", false),
    ("automation_directory", "autoxide_kernel::unstable::automation::AutomationDirectory", false),
    ("distributor", "autoxide_kernel::unstable::tenancy::distribution::Distributor", false),
];

/// (hàm đăng ký cũ, trait mới, hàm cũ đã trả `Result`).
const CONTRIBUTIONS: &[(&str, &str, bool)] = &[
    ("personal_data", "autoxide_kernel::privacy::PersonalData", true),
    ("work_source", "autoxide_kernel::unstable::work::WorkSource", true),
    ("finder_source", "autoxide_kernel::unstable::find::FinderSource", true),
    ("suggest_source", "autoxide_kernel::unstable::suggest::SuggestSource", true),
    ("summary_metric", "autoxide_kernel::unstable::summary::SummaryMetric", true),
    ("export_source", "autoxide_kernel::unstable::list_exports::ExportSource", true),
    ("bulk_action", "autoxide_kernel::unstable::bulk::BulkAction", true),
    ("code_resolver", "autoxide_kernel::unstable::resolve::CodeResolver", true),
    ("setup_step", "autoxide_kernel::setup::SetupStep", true),
    ("connection_probe", "autoxide_kernel::unstable::connections::ConnectionProbe", true),
    ("reference_source", "autoxide_kernel::unstable::usages::ReferenceSource", false),
    ("posting_verifier", "autoxide_kernel::unstable::access::PostingVerifier", true),
];

/// Mỗi hàm nhận `&mut StartContext`: (tên tham số, đầu thân hàm, cuối thân hàm). Chỉ đổi lời gọi trong thân hàm
/// đó — `dormant` cũng hay đặt tên tham số là `context`, nhưng `DormantContext` vẫn giữ `personal_data`, `tenancy`.
fn context_functions(code: &str) -> Vec<(String, usize, usize)> {
    let mut found = Vec::new();
    for at in find_word(code, "StartContext") {
        let before = code[..at].trim_end();
        let Some(before) = before.strip_suffix("&mut").map(str::trim_end) else {
            continue;
        };
        let Some(before) = before.strip_suffix(':').map(str::trim_end) else {
            continue;
        };
        let start = before.bytes().rposition(|byte| !is_ident_byte(byte)).map_or(0, |p| p + 1);
        let name = &before[start..];
        let Some(open) = code[at..].find('{').map(|p| at + p) else {
            continue;
        };
        let Some(close) = matching(code, open) else {
            continue;
        };
        if !name.is_empty() {
            found.push((name.to_owned(), open, close));
        }
    }
    found
}

pub(crate) fn rewrite(raw: &str, code: &str, log: &mut Log) -> Vec<Edit> {
    let mut edits = Vec::new();
    for (name, body_start, body_end) in context_functions(code) {
        for at in find_word(code, &name) {
            if at < body_start || at > body_end {
                continue;
            }
            let after = at + name.len();
            let Some(rest) = code[after..].strip_prefix('.') else {
                continue;
            };
            let method_len = rest.bytes().take_while(|byte| is_ident_byte(*byte)).count();
            let method = &rest[..method_len];
            let open = after + 1 + method_len;
            if code.as_bytes().get(open) != Some(&b'(') {
                continue;
            }
            let Some(close) = matching(code, open) else {
                continue;
            };
            let question = if code[close + 1..].starts_with('?') { "" } else { "?" };
            if let Some((_, handle, was_result)) = HANDLES.iter().find(|(old, _, _)| *old == method)
            {
                if close != open + 1 {
                    continue;
                }
                let suffix = if *was_result { "" } else { question };
                edits.push(Edit::new(after, close + 1, &format!(".kernel::<{handle}>(){suffix}")));
                log.change("`StartContext` getter → `context.kernel::<…>()`");
            } else if let Some((_, trait_path, was_result)) =
                CONTRIBUTIONS.iter().find(|(old, _, _)| *old == method)
            {
                let suffix = if *was_result { "" } else { question };
                let arguments = &raw[open + 1..close];
                edits.push(Edit::new(
                    after,
                    close + 1,
                    &format!(".contribute::<dyn {trait_path}>({arguments}){suffix}"),
                ));
                log.change("`StartContext` registration → `context.contribute::<dyn …>(…)`");
            }
        }
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::mask;

    #[test]
    fn doi_getter_va_dang_ky() {
        let raw = "fn start(&mut self, ctx: &mut StartContext<'_>) -> Result<(), Error> {\n    \
                   let s = S::new(ctx.outbox()?, ctx.jobs());\n    ctx.personal_data(Arc::new(P))?;\n    \
                   ctx.reference_source(Arc::new(R));\n    ctx.database();\n    Ok(())\n}\n\
                   fn dormant(&self, ctx: &mut DormantContext<'_>) -> Result<(), Error> {\n    \
                   ctx.personal_data(Arc::new(D))\n}\n";
        let mut log = Log::default();
        let out = super::super::edit::apply(raw, rewrite(raw, &mask(raw), &mut log));
        assert!(out.contains(
            "S::new(ctx.kernel::<autoxide_kernel::event::Outbox>()?, ctx.kernel::<autoxide_kernel::job::JobQueue>()?)"
        ));
        assert!(out.contains(
            "ctx.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(P))?;"
        ));
        assert!(out.contains(
            "ctx.contribute::<dyn autoxide_kernel::unstable::usages::ReferenceSource>(Arc::new(R))?;"
        ));
        assert!(out.contains("ctx.database();"));
        assert!(out.contains("ctx.personal_data(Arc::new(D))"));
        assert_eq!(log.changes.len(), 4);
    }
}
