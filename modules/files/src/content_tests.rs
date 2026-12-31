//! Tên file cho bộ quét nội dung: khai đủ, nạp đúng khách, bỏ thùng rác. Chạy trên SQLite và Postgres.

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::content::{Contents, Want};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::testing::upload_http;

/// Bộ quét giả: nhớ (file, đã xoá hẳn chưa) mà event báo.
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Vec<(Uuid, bool)>>>);

struct Listener(Heard, Contents);

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if let Some(change) = self.1.change(event) {
            self.0.0.lock().unwrap().push((change.id, change.removed));
        }
        Ok(())
    }
}

impl Module for Heard {
    fn manifest(&self) -> Manifest {
        Manifest::new("scanner", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let contents: Contents = context.kernel()?;
        let listener = Arc::new(Listener(self.clone(), contents.clone()));
        for event in contents.events() {
            context.subscribe(Subscription::new(event, listener.clone()))?;
        }
        Ok(())
    }
}

async fn uploaded(app: &TestApp, who: &str, name: &str) -> Uuid {
    let (status, body) = upload_http(app, who, name, "text/plain", b"x").await;
    assert_eq!(status.as_u16(), 200, "{body}");
    Uuid::parse_str(body["data"]["file"]["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn khai_du_va_nap_dung_file() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let heard = Heard::default();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("a")
            .tenant("c")
            .user_in("a", "ada", 1, &["files.upload"])
            .user_in("c", "cat", 2, &["files.upload"])
            .module(crate::module())
            .module(heard.clone())
            .build()
            .await
            .unwrap();
        assert_eq!(app.undeclared_content("files"), Vec::<String>::new());
        let mine = uploaded(&app, "ada", "Hợp đồng của Ada.txt").await;
        for (path, body) in [
            (format!("/api/v1/files/{mine}"), json!({"alt_text": "Chữ ký của Ada"})),
            (format!("/api/v1/files/{mine}/labels"), json!({"add": ["hợp đồng", "Ada"]})),
        ] {
            let answer = app.patch(&path).token("ada").json(body).send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        }
        let gone = uploaded(&app, "ada", "Bỏ.txt").await;
        app.delete(&format!("/api/v1/files/{gone}")).token("ada").send().await.unwrap();
        let theirs = uploaded(&app, "cat", "Khách khác.txt").await;

        let tenant = app.tenant("a").await.unwrap();
        assert_eq!(app.unloaded_content(&tenant, "files").await.unwrap(), Vec::<String>::new());
        let contents = app.modules().contents();
        let walked = contents.ids_after(&tenant, "files.file", Uuid::nil(), 50).await.unwrap();
        assert_eq!(walked, [mine]);
        let ids = [mine, gone, theirs];
        let files = contents.load(&tenant, "files.file", &ids, Want::Texts).await.unwrap();
        assert_eq!(files.len(), 1);
        let texts: Vec<&str> = files[0].texts.iter().map(|one| one.text.as_str()).collect();
        assert_eq!(texts, ["Hợp đồng của Ada.txt", "Chữ ký của Ada", "ada, hợp đồng"]);
        assert_eq!((files[0].owner_id, files[0].public), (Some(Uuid::from_u128(1)), false));
        assert_eq!(contents.outside_part("files.file", &files[0]), None);
        // Chỉ người quản lý file của mọi người mới xem được tên file của người khác qua bộ quét.
        let may = async |permission: &str| {
            let who = Principal::new(Uuid::from_u128(9), [permission.to_owned()]);
            let who = who.in_tenant(tenant.id());
            contents.may_read(&tenant, &who, "files.file", &files[0]).await.unwrap()
        };
        assert!(may("files.manage").await);
        assert!(!may("files.upload").await);

        // Event của module nêu đúng file.
        app.deliver_events().await.unwrap();
        let mut told = std::mem::take(&mut *heard.0.lock().unwrap());
        told.retain(|(id, _)| [mine, gone].contains(id));
        told.sort();
        let mut expected =
            [(mine, false), (mine, false), (mine, false), (gone, false), (gone, false)];
        expected.sort();
        assert_eq!(told, expected);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
