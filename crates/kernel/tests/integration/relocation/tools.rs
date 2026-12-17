//! Tool MCP `kernel.relocate_tenant` và `kernel.get_relocation` chạy thành công từ đầu đến cuối: chạy thử rồi chạy
//! thật bằng người của nền tảng, đọc lại lượt chạy bằng tool.

use super::*;

#[tokio::test]
async fn tool_chay_that_roi_doc_lai_luot_tach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let platform = app.mcp("platform").await.unwrap();
        let call = async |name: &str, arguments: Value| {
            let result = platform.call_tool(autoxide_testkit::tool(name, arguments)).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{result:?}");
            result.structured_content.unwrap()
        };
        let body = json!({
            "kind": "split",
            "tenant": "a",
            "org_id": seeded.north.as_uuid(),
            "slug": "a-north",
            "name": "A North",
            "placement": "spare",
            "reason": "contract",
        });
        // Mặc định là chạy thử: báo kế hoạch, không đổi gì.
        let planned = call("kernel.relocate_tenant", body.clone()).await;
        assert_eq!(planned["data"]["ready"], json!(true), "{planned}");
        let mut run = body;
        run["dry_run"] = json!(false);
        let started = call("kernel.relocate_tenant", run).await;
        let id = started["data"]["id"].as_str().unwrap_or_else(|| panic!("{started}")).to_owned();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let got = call("kernel.get_relocation", json!({"id": id})).await;
        assert_eq!(got["data"]["state"], json!("done"), "{got}");
        let rest = app
            .get(&format!("/api/v1/kernel/relocations/{id}"))
            .token("platform")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(got, rest);
    })
    .await
    .unwrap();
}
