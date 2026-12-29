// Lệnh nào phải chờ duyệt, đọc từ tài liệu OpenAPI của module.

use super::*;

fn document() -> OpenApi {
    let body = |media: &str| {
        let schema = serde_json::json!({
            "type": "object", "properties": {"granted": {"type": "boolean"}},
        });
        serde_json::json!({"required": true, "content": {media: {"schema": schema}}})
    };
    let parameter = |place: &str, name: &str| serde_json::json!([{"in": place, "name": name, "required": false, "schema": {"type": "string"}}]);
    let answers = serde_json::json!({"200": {"description": "Done."}});
    serde_json::from_value(serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "demo", "version": "1"},
        "paths": {
            "/things/{id}": {
                "delete": {
                    "x-approval": "agent", "x-permissions": ["demo.delete"],
                    "parameters": parameter("header", "If-Match"), "responses": answers,
                },
                "put": {
                    "x-approval": "agent", "x-permissions": ["demo.write"],
                    "parameters": parameter("header", "If-None-Match"), "responses": answers,
                },
                "patch": {"x-permissions": ["demo.write"], "responses": answers},
            },
            "/consent": {"put": {
                "x-approval": "agent", "x-approval-unless": {"granted": false},
                "parameters": parameter("query", "if-match"),
                "requestBody": body("application/merge-patch+json"), "responses": answers,
            }},
            // Tên trường khai sai: miễn duyệt bị bỏ hẳn, thân nào cũng chờ.
            "/typo": {"put": {
                "x-approval": "agent", "x-approval-unless": {"grantd": false},
                "requestBody": body("application/json"), "responses": answers,
            }},
            "/charset": {"put": {
                "x-approval": "agent", "x-approval-unless": {"granted": false},
                "requestBody": body("application/json; charset=utf-8"), "responses": answers,
            }},
        },
    }))
    .unwrap()
}

#[test]
fn doc_lenh_phai_cho_duyet_tu_tai_lieu() {
    let mut openapi = document();
    assert!(Rules::default().is_empty());
    let rules = rules("demo", &mut openapi);
    assert!(!rules.is_empty());
    let find = |method: Method, path: &str| rules.find(&method, &format!("/api/v1/demo{path}"));

    // Cùng đường dẫn, mỗi method một luật riêng; method không khai thì không chờ.
    let delete = find(Method::DELETE, "/things/{id}").unwrap();
    assert_eq!(delete.permissions, ["demo.delete"]);
    assert!(delete.takes.version && !delete.takes.absence);
    let put = find(Method::PUT, "/things/{id}").unwrap();
    assert_eq!(put.permissions, ["demo.write"]);
    assert!(!put.takes.version && put.takes.absence);
    assert!(find(Method::PATCH, "/things/{id}").is_none());

    let consent = find(Method::PUT, "/consent").unwrap();
    assert!(unless::spared(&consent.unless, br#"{"granted": false}"#));
    assert!(!consent.takes.version, "`if-match` trên query không phải header");
    let charset = find(Method::PUT, "/charset").unwrap();
    assert!(unless::spared(&charset.unless, br#"{"granted": false}"#));
    let typo = find(Method::PUT, "/typo").unwrap();
    assert!(!unless::spared(&typo.unless, br#"{"grantd": false}"#));

    // Tài liệu của lệnh nói thêm các câu trả lời của bước duyệt.
    let answers = |path: &str, method: &str| {
        let shown = serde_json::to_value(&openapi).unwrap();
        let answers = shown["paths"][path][method]["responses"].as_object().unwrap().clone();
        answers.keys().cloned().collect::<Vec<_>>()
    };
    let versioned = ["200", "202", "409", "412", "422", "428", "503"];
    assert_eq!(answers("/things/{id}", "delete"), versioned);
    assert_eq!(answers("/things/{id}", "put"), versioned);
    assert_eq!(answers("/consent", "put"), ["200", "202", "409", "422", "503"]);
    assert_eq!(answers("/things/{id}", "patch"), ["200"]);
}
