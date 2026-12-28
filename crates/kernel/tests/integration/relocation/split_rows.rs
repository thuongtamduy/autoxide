//! Tách: module ghi thêm dòng cho khách mới (`RelocationCheck::complete_split`) trong transaction chép, khi mọi dòng của
//! nhánh đã ở đó, và giữ lại dòng ở khách nguồn (`keep_on_split`) trong transaction dọn; chạy lại thì vẫn đúng một lần; lỗi thì không gì được ghi và lượt chạy tiếp được.

use super::docs::{CreateDocs, declared, names, rewind, seed_docs};
use super::*;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, RelocationWarning};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Carry {
    fail: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for Carry {
    // Hai hàm của lượt tách được hỏi dù check chỉ nhận lượt gộp.
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn split_warnings(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<RelocationWarning>, Error> {
        assert_eq!(context.kind(), RelocationKind::Split);
        assert!(context.moved(context.org().as_uuid()), "the plan knows the units of the branch");
        let message = "A draft goes along.";
        Ok(vec![RelocationWarning::new("docs_draft", "docs.draft_carried", message)])
    }

    async fn complete_split(
        &self,
        context: &RelocationContext,
        created: &TenantTx,
    ) -> Result<(), Error> {
        // Mọi dòng của nhánh đã ở khách mới, và handle chỉ thấy khách mới: tên trang nào có thì có bản nháp.
        let pages = "INSERT INTO docs_draft (id, tenant_id, name) SELECT id, :tenant, name FROM docs_page \
                     WHERE tenant_id = :tenant";
        let written = created.sql(pages).execute().await?;
        assert_eq!(written, 2, "run {}", context.id());
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::conflict("docs.closed", "Not now."));
        }
        Ok(())
    }

    // Trang `north` ở lại khách nguồn: chuyển nó khỏi nhánh trước khi dòng của nhánh bị xoá. Chạy lại sau khi đã xoá thì
    // không trang nào còn trong nhánh.
    async fn keep_on_split(
        &self,
        context: &RelocationContext,
        source: &TenantTx,
    ) -> Result<(), Error> {
        let keep =
            "UPDATE docs_page SET org_id = :tenant WHERE tenant_id = :tenant AND org_id = :branch";
        source.sql(keep).bind("branch", context.org().as_uuid()).execute().await?;
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::conflict("docs.closed", "Not now."));
        }
        Ok(())
    }
}

struct Carrying(Arc<Carry>);

impl Module for Carrying {
    fn manifest(&self) -> Manifest {
        Manifest::new("docs", "")
            .migrations(|| vec![Box::new(CreateDocs)])
            .relocation(declared(Arc::default()))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn RelocationCheck>(self.0.clone())
    }
}

#[tokio::test]
async fn a_module_completes_the_rows_of_a_split_exactly_once() {
    TestDatabase::run(async |test| {
        let carry = Arc::<Carry>::default();
        let builder = TestApp::builder(test).module(Carrying(carry.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        seed_docs(&app, &seeded).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north);
        let plan = service.plan(&input, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let carried: Vec<&str> = plan
            .warnings
            .iter()
            .filter(|warning| warning.code == "docs.draft_carried")
            .map(|warning| warning.message.as_str())
            .collect();
        assert_eq!(carried, ["A draft goes along."]);

        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "frozen" {}
        carry.fail.store(true, Ordering::SeqCst);
        let north = tenant(&app, "a-north").await;
        let (spare, new) = (north.database().clone(), north.id());
        // Module từ chối: lượt kết thúc, không dòng nào sang, khách nguồn phục vụ lại. Làm lại từ đầu.
        let refused = service.step(run, "test").await.unwrap();
        assert_eq!(refused.state, "failed", "{refused:?}");
        assert!(refused.error.clone().unwrap_or_default().contains("docs.closed"), "{refused:?}");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(names(&spare, "docs_page", new).await, Vec::<String>::new());
        carry.fail.store(false, Ordering::SeqCst);
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "frozen" {}

        // Tiến trình chết sau khi chép commit: chép lại từ đầu, dòng của module vẫn đúng một bản.
        for _ in 0..2 {
            assert_eq!(service.step(run, "test").await.unwrap().state, "copied");
            assert_eq!(names(&spare, "docs_draft", new).await, ["north", "shop"]);
            rewind(&app, run, "frozen").await;
        }
        while service.step(run, "test").await.unwrap().state != "switched" {}
        let a = tenant(&app, "a").await;
        carry.fail.store(true, Ordering::SeqCst);
        assert_eq!(service.step(run, "test").await.unwrap_err().code(), "docs.closed");
        assert_eq!(names(a.database(), "docs_page", a.id()).await, ["north", "shop", "south"]);
        carry.fail.store(false, Ordering::SeqCst);
        // Dòng giữ lại còn cả dòng con; chạy lại bước dọn không đổi gì thêm.
        for _ in 0..2 {
            assert_eq!(service.step(run, "test").await.unwrap().state, "cleaned");
            assert_eq!(names(a.database(), "docs_page", a.id()).await, ["north", "south"]);
            let revisions = names(a.database(), "docs_revision", a.id()).await;
            assert_eq!(revisions, ["north-v1", "north-v2", "south-v1", "south-v2"]);
            rewind(&app, run, "switched").await;
        }
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        assert_eq!(names(&spare, "docs_draft", new).await, ["north", "shop"]);
        assert_eq!(names(a.database(), "docs_draft", a.id()).await, ["a-draft"]);
    })
    .await
    .unwrap();
}
