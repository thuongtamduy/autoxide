//! Luật `outside-plan`: loại job chạy vượt gói dịch vụ của khách (`JobRegistration::allowed_outside_plan`) nằm trong [`ALLOWED`], và ngược
//! lại.
//!
//! Gói của khách không có module thì module không làm gì ở khách đó; dấu này gỡ cả hàng rào ấy. Chỉ việc xoá dữ liệu của một người đã xoá tài
//! khoản (và việc làm nốt sau nó) được vượt, như chính event xoá. Danh sách làm mỗi loại job mới hiện ra trong diff để được rà.
//!
//! Đọc theo token, trong mã không phải test: đối số đầu của `JobRegistration::new(` gần nhất đứng trước lời gọi. Không thấy thì báo, để không
//! loại job nào lọt vì viết khác kiểu.

use std::fs;
use std::path::Path;

use crate::boundaries::Violation;
use crate::source::{Source, is_test_file, tokens};

pub const RULE: &str = "outside-plan";

/// Module và hằng tên loại job, như viết ở chỗ đăng ký.
const ALLOWED: [(&str, &str); 3] = [
    ("modules/privacy/", "finishing::FINISH"),
    ("modules/privacy/", "gone::FORGET_GONE"),
    ("modules/privacy/", "settle::SETTLE"),
];

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut found = Vec::new();
    for file in crate::lengths::rust_files(root)? {
        let ours = file.starts_with("modules/") || file.starts_with("crates/");
        if !ours || !file.contains("/src/") || is_test_file(&file) {
            continue;
        }
        let text = fs::read_to_string(root.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        if text.contains("allowed_outside_plan") {
            found.extend(kinds(&file, &text));
        }
    }
    Ok(compare(&found))
}

/// Một lời gọi: file, dòng, loại job (`None`: không đọc được).
type Call = (String, usize, Option<String>);

fn kinds(file: &str, text: &str) -> Vec<Call> {
    let source = Source::new(text);
    let tokens = tokens(&source.code);
    let is =
        |index: usize, wanted: &str| tokens.get(index).is_some_and(|(text, _)| *text == wanted);
    let mut found = Vec::new();
    for (index, (token, offset)) in tokens.iter().enumerate() {
        if *token != "allowed_outside_plan" || index == 0 || is(index - 1, "fn") {
            continue;
        }
        let start = (0..index).rev().find(|at| {
            is(*at, "JobRegistration") && is(at + 1, "::") && is(at + 2, "new") && is(at + 3, "(")
        });
        let kind = start.map(|at| {
            let rest = tokens[at + 4..index].iter().map(|(text, _)| *text);
            rest.take_while(|text| *text != ",").collect::<String>()
        });
        found.push((
            file.to_owned(),
            source.line_of(*offset),
            kind.filter(|kind| !kind.is_empty()),
        ));
    }
    found
}

fn compare(found: &[Call]) -> Vec<Violation> {
    let allows = |(module, name): &(&str, &str), (file, _, kind): &Call| {
        file.starts_with(module) && kind.as_deref() == Some(name)
    };
    let mut violations: Vec<Violation> = found
        .iter()
        .filter(|call| !ALLOWED.iter().any(|allowed| allows(allowed, call)))
        .map(|(file, line, kind)| Violation {
            rule: RULE,
            location: format!("{file}:{line}"),
            message: format!(
                "job kind `{}` runs whatever the tenant's plan says, and is not in the list of xtask/src/outside_plan.rs",
                kind.as_deref().unwrap_or("(cannot be read)")
            ),
        })
        .collect();
    let unused = ALLOWED.iter().filter(|allowed| !found.iter().any(|call| allows(allowed, call)));
    violations.extend(unused.map(|(module, kind)| Violation {
        rule: RULE,
        location: "xtask/src/outside_plan.rs".to_owned(),
        message: format!("`{kind}` of {module} no longer runs outside the plan: remove its line"),
    }));
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(text: &str) -> Vec<String> {
        let found = kinds("modules/privacy/src/lib.rs", text);
        compare(&found).into_iter().map(|violation| violation.message).collect()
    }

    const OURS: &str =
        "let a = JobRegistration::new(settle::SETTLE, x()); job(a.allowed_outside_plan());
        let b = JobRegistration::new(\n finishing::FINISH,\n y); job(b.allowed_outside_plan());
        job(JobRegistration::new(gone::FORGET_GONE, z).allowed_outside_plan());";

    #[test]
    fn dung_danh_sach_thi_xanh() {
        assert_eq!(messages(OURS), Vec::<String>::new());
        // Comment, định nghĩa hàm và mã test không tính.
        let more = format!("{OURS}\n// allowed_outside_plan\npub fn allowed_outside_plan() {{}}");
        assert_eq!(messages(&more), Vec::<String>::new());
    }

    #[test]
    fn loai_la_hay_dong_thua_thi_do() {
        let other = format!("{OURS}\njob(JobRegistration::new(REMIND, r).allowed_outside_plan());");
        let found = messages(&other);
        assert!(found.len() == 1 && found[0].contains("`REMIND`"), "{found:?}");
        let elsewhere = kinds(
            "modules/notes/src/lib.rs",
            "JobRegistration::new(settle::SETTLE, s).allowed_outside_plan()",
        );
        assert_eq!(compare(&elsewhere).len(), 1 + ALLOWED.len());
        assert!(messages("registration.allowed_outside_plan()")[0].contains("cannot be read"));
        assert_eq!(messages("").len(), ALLOWED.len());
    }
}
