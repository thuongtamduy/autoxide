//! Luật `tenant-context`: code của module (ngoài test) không tự dựng hay sửa ngữ cảnh khách.
//!
//! `TenantContext` mang những gì kernel đọc từ sổ khách: khách nào, trạng thái, chỉ đọc, sandbox, placement đã migrate
//! xong chưa. Module nhận nó từ request / job / event; dựng tay (`TenantContext::new`, `default_on`, sổ riêng
//! `DatabaseRegistry::single(…).default_tenant()`) hay đổi cờ
//! (`with_read_only(false)`…) là tự cấp cho mình khách khác hay gỡ chặn ghi của khách đang chỉ đọc. Kernel đã đóng
//! các hàm đó sau feature `testing` (chỉ testkit bật), nên bản build thật không gọi được; luật này báo sớm, bằng lời
//! rõ, cả khi workspace gộp feature (testkit trong dev-dependency làm chúng biên dịch được). Test (`#[cfg(test)]`,
//! file test) và lệnh đo `bench_seed` (chỉ có khi bật feature `bench-seed`, kéo testkit) được dùng.

use crate::boundaries::Violation;
use crate::source::{Source, is_test_file};
use crate::workspace::Package;

/// Lời gọi bị chặn ngoài test.
const CALLS: [&str; 6] = [
    "TenantContext::new(",
    "DatabaseRegistry::single(",
    "TenantContext::default_on(",
    ".with_read_only(",
    ".with_schema_ready(",
    ".with_sandbox_of(",
];

/// Luật cho một file `src/…` của module.
pub(super) fn check_source(module: &Package, file: &str, text: &str) -> Vec<Violation> {
    if is_test_file(file) || file.ends_with("/bench_seed.rs") || file.contains("/bench_seed/") {
        return Vec::new();
    }
    let source = Source::new(text);
    let mut found: Vec<(usize, &str)> = Vec::new();
    for call in CALLS {
        let mut from = 0;
        while let Some(at) = source.code[from..].find(call) {
            found.push((source.line_of(from + at), call));
            from += at + call.len();
        }
    }
    found.sort_unstable();
    found
        .into_iter()
        .map(|(line, call)| Violation {
            rule: "tenant-context",
            location: format!("{}/{}:{}", module.dir, file, line),
            message: format!(
                "`{}…)` builds or changes a tenant context: a module uses the context it receives (request, job, \
                 event); only the kernel and the test kit build one",
                call.trim_start_matches('.')
            ),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Package, Role};

    fn notes() -> Package {
        Package {
            name: "autoxide-notes".to_owned(),
            license: None,
            dir: "modules/notes".to_owned(),
            role: Role::Module,
            deps: Vec::new(),
        }
    }

    fn rules(file: &str, text: &str) -> Vec<String> {
        check_source(&notes(), file, text).into_iter().map(|v| v.location).collect()
    }

    #[test]
    fn module_go_co_chi_doc_hay_dung_khach_bi_bao() {
        let text = "fn f(tenant: TenantContext) {\n    let open = tenant.with_read_only(false);\n}\n\
                    fn g(db: Database) {\n    let t = TenantContext::default_on(db);\n}\n";
        assert_eq!(
            rules("src/service.rs", text),
            ["modules/notes/src/service.rs:2", "modules/notes/src/service.rs:5"]
        );
    }

    #[test]
    fn test_va_bench_seed_thi_duoc() {
        let text =
            "#[cfg(test)]\nmod tests {\n    fn t() { TenantContext::new(a, b, c, d, e, f); }\n}\n";
        assert_eq!(rules("src/service.rs", text), Vec::<String>::new());
        let call = "fn t() { x.with_sandbox_of(id, None); }\n";
        assert_eq!(rules("src/tests/api.rs", call), Vec::<String>::new());
        assert_eq!(rules("src/service_tests.rs", call), Vec::<String>::new());
        assert_eq!(rules("src/bench_seed.rs", call), Vec::<String>::new());
    }

    #[test]
    fn chuoi_va_comment_khong_tinh() {
        let text = "// tenant.with_read_only(false)\nconst S: &str = \".with_schema_ready(\";\n";
        assert_eq!(rules("src/lib.rs", text), Vec::<String>::new());
    }
}
