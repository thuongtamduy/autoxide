// The test starts a real server with this module (on SQLite, or on PostgreSQL when `TEST_DATABASE_URL`
// names one) and calls the endpoint over HTTP, as a client would.

use autoxide_testkit::{TestApp, TestDatabase};

#[tokio::test]
async fn greets_the_caller() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let response = app.get("/api/v1/hello").send().await.unwrap();
        assert_eq!(response.status_code(), 200);
        assert_eq!(response.json()["data"]["message"], "Welcome to Autoxide!");
    })
    .await
    .unwrap();
}
