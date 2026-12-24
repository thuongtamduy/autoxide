//! Tên permission mà listener của `notifications` viết thẳng (nhắc hạn của `privacy`) phải là permission `privacy`
//! còn khai. Tên đổi bên `privacy` mà quên sửa bên `notifications` thì permission không còn khai, và nhắc hạn lặng lẽ
//! rơi về quản trị viên của khách (không mất tin, nhưng sai người nhận) — test này làm việc đó đỏ.
//!
//! Danh sách tên đọc thẳng từ mã nguồn `listeners.rs` (mọi chuỗi `"privacy.<nhóm>.<việc>"`, tức đúng hình dạng tên
//! permission của `privacy`; tên event như `privacy.request_deadline` chỉ có một dấu chấm nên không lẫn), vì vậy
//! permission mới thêm vào `listeners.rs` được bao tự động, không cần sửa test.

use std::collections::BTreeSet;

use autoxide_kernel::module::Module as _;

/// Mọi chuỗi `"privacy.a.b"` (đúng hai dấu chấm, chữ thường / số / `_`) trong `source`.
fn privacy_permission_literals(source: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = source;
    while let Some(start) = rest.find("\"privacy.") {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else { break };
        let literal = &after[..end];
        let parts: Vec<&str> = literal.split('.').collect();
        let valid = parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            });
        if valid {
            found.insert(literal.to_owned());
        }
        rest = &after[end + 1..];
    }
    found
}

#[test]
fn permission_listener_notifications_dung_la_permission_privacy_khai() {
    // `include_str!` (đọc lúc biên dịch): sửa `listeners.rs` thì cargo dựng lại bài này, không cần đọc file lúc chạy.
    let source = include_str!("../../../../modules/notifications/src/listeners.rs");
    let used = privacy_permission_literals(source);
    // Chống bộ quét hỏng: hai tên hiện có phải thấy được.
    for known in ["privacy.requests.manage", "privacy.breaches.manage"] {
        assert!(used.contains(known), "không quét thấy `{known}` trong listeners.rs: {used:?}");
    }

    let manifest = autoxide_privacy::module().manifest();
    let declared: BTreeSet<&str> =
        manifest.declared_permissions().iter().map(|permission| permission.name()).collect();
    let missing: Vec<&String> =
        used.iter().filter(|name| !declared.contains(name.as_str())).collect();
    assert!(
        missing.is_empty(),
        "listeners.rs của notifications dùng permission mà privacy không khai: {missing:?} (privacy khai: {declared:?})"
    );
}

/// `const TÊN: &str = "…";` không `pub` trong `source`: cách `incidents.rs` và `approval_notices.rs` khai tên permission (tên
/// event thì `pub(crate) const`).
fn private_names(source: &str) -> BTreeSet<&str> {
    source
        .lines()
        .filter_map(|line| {
            line.strip_prefix("const ")?.split_once(": &str = \"")?.1.split('"').next()
        })
        .collect()
}

/// `pub(crate) const TÊN: &str = "…";` trong `source`: tên event mà module nghe.
fn event_names(source: &str) -> BTreeSet<&str> {
    let lines = source.lines().filter_map(|line| line.strip_prefix("pub(crate) const "));
    lines.filter_map(|line| line.split_once(": &str = \"")?.1.split('"').next()).collect()
}

/// Tin tới người phụ trách và tin chờ duyệt: permission và event viết thẳng tên phải còn khai ở app thật. Sai tên thì tin
/// lặng lẽ rơi về quản trị viên, hay không bao giờ tới.
#[tokio::test]
async fn ten_permission_va_event_cua_tin_su_co_con_khai() {
    // Event do module nguồn sẽ khai sau; `notifications` chỉ nghe khi nó có.
    const NOT_YET: [&str; 2] = ["files.scan_failed", "audit.chain_broken"];
    autoxide_testkit::TestDatabase::run(async |test| {
        let mut builder = autoxide_testkit::TestApp::builder(test);
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let sources = [
            include_str!("../../../../modules/notifications/src/incidents.rs"),
            include_str!("../../../../modules/notifications/src/approval_notices.rs"),
        ];
        let permissions: BTreeSet<&str> = sources.iter().flat_map(|s| private_names(s)).collect();
        assert!(permissions.len() >= 9, "{permissions:?}");
        for name in permissions {
            assert!(
                app.modules().permissions().contains(name),
                "permission `{name}` is not declared"
            );
        }
        let events: BTreeSet<&str> = sources.iter().flat_map(|s| event_names(s)).collect();
        assert!(events.len() >= 12, "{events:?}");
        for name in events {
            let known = app.modules().events().contains(name) || NOT_YET.contains(&name);
            assert!(known, "event `{name}` is not declared");
        }
    })
    .await
    .unwrap();
}

#[test]
fn bo_quet_ten_permission_chi_lay_dung_hinh_dang() {
    let source = r#"
        const A: &str = "privacy.requests.manage";
        const B: &str = "privacy.request_deadline"; // event, không phải permission
        const C: &str = "privacy.breaches.manage";
        const D: &str = "notes.read.all";
        const E: &str = "privacy.Bad.name";
    "#;
    let found: Vec<String> = privacy_permission_literals(source).into_iter().collect();
    assert_eq!(found, ["privacy.breaches.manage", "privacy.requests.manage"]);
}
