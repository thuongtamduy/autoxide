//! Luật `tenant-context`: code của module (ngoài test) không tự dựng hay sửa ngữ cảnh khách (hay ngữ cảnh job, thứ mang
//! khách và lý do xuyên khách), không mở đường thô vào dữ liệu khách khác.
//!
//! `TenantContext` mang những gì kernel đọc từ sổ khách: khách nào, trạng thái, chỉ đọc, sandbox, placement đã migrate
//! xong chưa, kho file. Module nhận nó từ request / job / event; dựng tay (`TenantContext::new`, `default_on`, sổ riêng
//! `DatabaseRegistry::single(…)`) hay đổi cờ / kho (`with_read_only(false)`, `with_storage`…) là tự cấp cho mình khách
//! khác hay gỡ chặn ghi của khách đang chỉ đọc. Ngữ cảnh job dựng tay (`JobContext::for_database`, `for_tenant`)
//! nạp được lý do xuyên khách từ một manifest bất kỳ (`declared_by`), nên module dựng nó ngoài test là tự cấp quyền
//! quét mọi khách. Kernel đã đóng các hàm đó sau feature `testing` (chỉ testkit bật), nên module build một mình không
//! gọi được (`cargo autoxide check` thử build như vậy); luật này báo sớm, bằng lời rõ, cả
//! khi workspace gộp feature (testkit trong dev-dependency làm chúng biên dịch được).
//!
//! Đọc theo token trên mã đã bỏ comment, chuỗi và phần `#[cfg(test)]`, nên bắt cả cú pháp đầy đủ
//! (`TenantContext::with_read_only(t, false)`), tham chiếu hàm không ngoặc (`.map(TenantContext::with_read_only)`),
//! khoảng trắng quanh `::`, và tên khác (`use … TenantContext as T`, `type T = TenantContext`). Vẫn là lưới chặn lỗi vô
//! ý: tên dựng bằng macro thì lọt — lớp chặn thật là build một mình. Chỉ miễn code test (`#[cfg(test)]`, file test)
//! và dòng có `// tenant-context: <lý do>` (hàm của chính module trùng tên); không miễn theo tên file khác.

use crate::boundaries::Violation;
use crate::source::{Source, aliases, is_test_file, tokens};
use crate::workspace::Package;

/// Chú thích miễn trừ cho một dòng: hàm của chính module trùng tên với hàm kernel bị chặn.
const MARKER: &str = "tenant-context:";

/// Tên bị chặn ở mọi vị trí (phương thức, đường đầy đủ, tham chiếu hàm): hàm kernel chỉ test kit được gọi.
const NAMES: [&str; 5] =
    ["default_on", "with_read_only", "with_schema_ready", "with_sandbox_of", "with_storage"];

/// `<kiểu>::<hàm>` bị chặn; `<kiểu>` tính cả tên khác của nó trong file (`use … as`, `type … =`).
const PATHS: [(&str, &str); 4] = [
    ("TenantContext", "new"),
    ("DatabaseRegistry", "single"),
    ("JobContext", "for_database"),
    ("JobContext", "for_tenant"),
];

/// Luật cho một file `src/…` của module.
pub(super) fn check_source(module: &Package, file: &str, text: &str) -> Vec<Violation> {
    if is_test_file(file) {
        return Vec::new();
    }
    let source = Source::new(text);
    let tokens = tokens(&source.code);
    let mut found: Vec<(usize, String)> = Vec::new();
    for (token, at) in &tokens {
        if NAMES.contains(token) {
            found.push((source.line_of(*at), (*token).to_owned()));
        }
    }
    for (kind, function) in PATHS {
        let mut names = aliases(&tokens, kind);
        names.push(kind);
        // `<kiểu>` `::` `<hàm>`, và `<` `<kiểu>` `>` `::` `<hàm>`.
        for (index, (token, at)) in tokens.iter().enumerate() {
            if !names.contains(token) {
                continue;
            }
            let after = |offset: usize| tokens.get(index + offset).map(|(text, _)| *text);
            let direct = after(1) == Some("::") && after(2) == Some(function);
            let qualified =
                after(1) == Some(">") && after(2) == Some("::") && after(3) == Some(function);
            if direct || qualified {
                found.push((source.line_of(*at), format!("{kind}::{function}")));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    // Hàm riêng của module trùng tên (vd `with_storage` của chính nó): `// tenant-context: <lý do>` trên dòng đó.
    found.retain(|(line, _)| !source.has_marker(*line, MARKER));
    found
        .into_iter()
        .map(|(line, call)| Violation {
            rule: "tenant-context",
            location: format!("{}/{}:{}", module.dir, file, line),
            message: format!(
                "`{call}` builds or changes a tenant or job context: a module uses the context it receives \
                 (request, job, event); only the kernel and the test kit build one"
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
    fn chi_test_duoc_mien() {
        let text =
            "#[cfg(test)]\nmod tests {\n    fn t() { TenantContext::new(a, b, c, d, e, f); }\n}\n";
        assert_eq!(rules("src/service.rs", text), Vec::<String>::new());
        let call = "fn t() { x.with_sandbox_of(id, None); }\n";
        assert_eq!(rules("src/tests/api.rs", call), Vec::<String>::new());
        assert_eq!(rules("src/service_tests.rs", call), Vec::<String>::new());
        // `bench_seed.rs` không còn được miễn: feature `bench-seed` không mở `testing` nữa.
        assert_eq!(rules("src/bench_seed.rs", call), ["modules/notes/src/bench_seed.rs:1"]);
    }

    #[test]
    fn ten_khac_cu_phap_day_du_va_tham_chieu_ham_cung_bi_bao() {
        let text = "use autoxide_kernel::tenancy::TenantContext as Ctx;\n\
                    type T = TenantContext;\n\
                    fn a() { Ctx::new(a, b, c, d, e, f); }\n\
                    fn b() { T :: new(a, b, c, d, e, f); }\n\
                    fn c(t: TenantContext) { TenantContext::with_read_only(t, false); }\n\
                    fn d(v: Vec<TenantContext>) { v.into_iter().map(TenantContext::with_storage); }\n\
                    fn e() { <TenantContext>::new(a, b, c, d, e, f); }\n\
                    fn f() { DatabaseRegistry::single(db); }\n\
                    fn g() { JobContext::for_database(db, K, v, 1); }\n\
                    fn h() { autoxide_kernel::job::JobContext::for_tenant(t, K, v, 1); }\n";
        let found: Vec<String> = rules("src/service.rs", text)
            .into_iter()
            .map(|location| location.trim_start_matches("modules/notes/src/service.rs:").to_owned())
            .collect();
        assert_eq!(found, ["3", "4", "5", "6", "7", "8", "9", "10"]);
    }

    #[test]
    fn ham_cua_module_trung_ten_mien_bang_chu_thich() {
        let text = "// tenant-context: hàm riêng của module, không phải của TenantContext\nfn a() { self.with_storage(x); }\nfn b() { self.with_storage(x); }\n";
        assert_eq!(rules("src/service.rs", text), ["modules/notes/src/service.rs:3"]);
    }

    #[test]
    fn ten_giong_mot_phan_khong_bi_bao() {
        let text = "fn a() { service_with_storage(x); Other::new(); my_default_on(); TenantContexts::new(); \
                    keys.for_tenant(&t); Registry::for_database(d); }\n";
        assert_eq!(rules("src/service.rs", text), Vec::<String>::new());
    }

    #[test]
    fn chuoi_va_comment_khong_tinh() {
        let text = "// tenant.with_read_only(false)\nconst S: &str = \".with_schema_ready(\";\n";
        assert_eq!(rules("src/lib.rs", text), Vec::<String>::new());
    }
}
