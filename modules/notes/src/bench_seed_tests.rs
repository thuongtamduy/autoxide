//! Test của lệnh `notes.bench_seed` (`bench_seed.rs`), trên SQLite và Postgres. Tách file riêng vì bộ đo
//! `benches/core.rs` nạp `bench_seed.rs` bằng `#[path]`: test nằm trong đó sẽ được biên dịch lại ở bộ đo.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::bench_seed::CONFIRM;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use autoxide_testkit::bench_seed;
use uuid::Uuid;

use crate::bench_seed::{ADMIN_NOTES_KEY, task};

#[tokio::test]
async fn sinh_ghi_chu_doc_duoc_qua_rest_roi_tu_choi_lan_hai() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
        let users: Vec<Uuid> = (1..=20).map(|n| Uuid::from_u128(0xbe00 + n)).collect();
        bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
        bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[Uuid::from_u128(0xada)]).unwrap();
        let task = task(
            app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
        );
        let raw = [
            format!("confirm={CONFIRM}"),
            "count=1500".to_owned(),
            format!("ids={}", ids.display()),
        ];
        let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
        assert!(
            report.starts_with("Made 1500 notes (30 of the admins, 16 in the trash)"),
            "{report}"
        );
        let samples = bench_seed::read_ids(&ids, ADMIN_NOTES_KEY).unwrap();
        assert_eq!(samples.len(), 29);

        // Ada thấy đúng 29 ghi chú sống của mình, mới tạo trước, qua REST như bài đo gọi.
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut uri = "/api/v1/notes?limit=10".to_owned();
            if let Some(cursor) = &cursor {
                uri.push_str(&format!("&cursor={cursor}"));
            }
            let answer = app.get(&uri).token("ada").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
            let page: Value = answer.json();
            for note in page["data"].as_array().unwrap() {
                seen.push(Uuid::parse_str(note["id"].as_str().unwrap()).unwrap());
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        let mut newest_first = samples.clone();
        newest_first.reverse();
        assert_eq!(seen, newest_first);
        // Đọc một ghi chú; thùng rác của ada có đúng một ghi chú (dòng 50).
        let one = app.get(&format!("/api/v1/notes/{}", samples[0])).token("ada");
        assert_eq!(one.send().await.unwrap().status_code(), StatusCode::OK);
        let trash = app.get("/api/v1/notes/trash").token("ada").send().await.unwrap();
        assert_eq!(trash.json()["data"].as_array().unwrap().len(), 1);

        // Lần hai: khách đã có ghi chú → từ chối.
        let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
        assert_eq!(error.code(), "task_refused");
        std::fs::remove_file(ids).unwrap();
    })
    .await
    .unwrap();
}
