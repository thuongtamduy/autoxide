//! Bản ghi của một module đang tắt mà đích chưa có bảng: kế hoạch đọc nó riêng, nhưng thứ gắn vào nó thuộc module khác vẫn
//! phải được đếm là đi.

use super::*;

struct CreateAnnex;

impl autoxide_kernel::migration::Migration for CreateAnnex {
    fn name(&self) -> &'static str {
        "m0001_annex"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("annex_page")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("name", 100))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("annex_page");
    }
}

struct Annex;

impl Module for Annex {
    fn manifest(&self) -> Manifest {
        Manifest::new("annex", "")
            .migrations(|| vec![Box::new(CreateAnnex)])
            .relocation(Relocation::new().by_org(&["annex_page"]))
    }
}

#[tokio::test]
async fn the_plan_counts_what_the_records_of_a_turned_off_module_hold() {
    TestDatabase::run(async |test| {
        let builder = TestApp::builder(test).module(Library::new().0).module_turned_off(Annex);
        let app = app_built(builder, Shop::default()).await;
        let installed = autoxide_kernel::unstable::module::Modules::new(vec![Box::new(Annex)]);
        installed.unwrap().migrator().unwrap().up(app.database()).await.unwrap();
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let page = row(&a, "annex_page", "page", &[("org_id", seeded.north.as_uuid())]).await;
        let picture = row(&a, "library_media", "picture", &[]).await;
        uses(&a, &format!("annex.page:{page}"), picture).await;
        let plan = plan_of(&app, &split(seeded.north)).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        for name in ["annex_page", "library_media_use", "library_media"] {
            assert_eq!(table(&plan, name)["rows"], json!(1), "{name}: {plan}");
        }
        let moved = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        for name in ["annex_page", "library_media"] {
            assert_eq!(count(moved.database(), name, moved.id()).await, 1, "{name}");
        }
    })
    .await
    .unwrap();
}
