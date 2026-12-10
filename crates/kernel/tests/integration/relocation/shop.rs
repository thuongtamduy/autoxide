//! Module mẫu `shop` của test tách / gộp: bảng, chính sách cho từng bảng, hook của bước chuyển (tách khỏi
//! `relocation.rs`, chỉ di chuyển code).
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, Index, Plan, Table};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{Relocation, RelocationKind, TablePolicy};

/// Bảng của module mẫu `shop`.
struct CreateShop;

impl autoxide_kernel::migration::Migration for CreateShop {
    fn name(&self) -> &'static str {
        "m0001_shop"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("shop_items")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::string_len("name", 100))
                // Secret niêm phong theo khách (thường trống): dời khách mở rồi niêm phong lại cho khách đích.
                .column(schema::text_null("secret")),
        );
        plan.create_index(
            Index::unique("shop_items_name_unique").on("shop_items", ["tenant_id", "name"]),
        );
        plan.create_table(
            Table::new("shop_lines")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("item_id"))
                .column(schema::big_integer("quantity"))
                .foreign_key(
                    ForeignKey::new("shop_lines_item_fk")
                        .from("shop_lines", ["item_id"])
                        .to("shop_items", ["id"]),
                ),
        );
        plan.create_table(
            Table::new("shop_notes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("org_id"))
                .column(schema::uuid_null("item_id"))
                // Tên duy nhất trong khách, chỉ giữa ghi chú còn sống (bảng có thùng rác).
                .column(schema::string_len_null("title", 100))
                .soft_delete()
                .foreign_key(
                    ForeignKey::new("shop_notes_item_fk")
                        .from("shop_notes", ["item_id"])
                        .to("shop_items", ["id"]),
                ),
        );
        plan.create_index(
            Index::unique("shop_notes_title_unique")
                .on("shop_notes", ["tenant_id", "title"])
                .live_only(),
        );
        plan.create_table(
            Table::new("shop_settings")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 50))
                .column(schema::string_len("value", 100))
                .primary_key(["tenant_id", "key"]),
        );
        plan.create_table(
            Table::new("shop_contacts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("email", 100)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["shop_contacts", "shop_settings", "shop_notes", "shop_lines", "shop_items"] {
            plan.drop_table(table);
        }
    }
}

#[derive(Default)]
pub(super) struct Shop {
    /// Hook của bước chuyển (đóng góp trong `start`), nếu test cần.
    pub(super) hook: Option<std::sync::Arc<Gate>>,
}

/// Hook mẫu: lỗi khi `fail` bật, ghi lại các lượt đã chạy qua.
#[derive(Default)]
pub(super) struct Gate {
    pub(super) fail: std::sync::atomic::AtomicBool,
    pub(super) seen: std::sync::Mutex<Vec<(RelocationKind, TenantId, TenantId)>>,
}

#[async_trait::async_trait]
impl autoxide_kernel::unstable::tenancy::SwitchHook for Gate {
    async fn switch(
        &self,
        control: &autoxide_kernel::db::AllTenantsTx,
        relocation: &autoxide_kernel::unstable::tenancy::RelocationSwitch,
    ) -> Result<(), autoxide_kernel::error::Error> {
        // Ghi qua handle được trao: đi cùng transaction của bước chuyển (lỗi thì gỡ cùng, xong thì commit cùng).
        control
            .sql(
                "INSERT INTO shop_settings (tenant_id, key, value) VALUES (:tenant_id, 'switched', 'yes') \
                 ON CONFLICT (tenant_id, key) DO NOTHING",
            )
            .bind("tenant_id", relocation.target.as_uuid())
            .execute()
            .await?;
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(autoxide_kernel::error::Error::internal("the shop is not ready"));
        }
        self.seen.lock().unwrap().push((relocation.kind, relocation.source, relocation.target));
        Ok(())
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
            .migrations(|| {
                vec![
                    Box::new(CreateShop),
                    autoxide_testkit::migration(
                        "m0002_create_jobs",
                        |plan| {
                            autoxide_kernel::migration::helper_tables(
                                plan,
                                "shop",
                                &[
                                    autoxide_kernel::migration::HelperTable::Events,
                                    autoxide_kernel::migration::HelperTable::Jobs,
                                ],
                            );
                        },
                        |plan| {
                            autoxide_kernel::migration::drop_helper_tables(
                                plan,
                                "shop",
                                &[
                                    autoxide_kernel::migration::HelperTable::Events,
                                    autoxide_kernel::migration::HelperTable::Jobs,
                                ],
                            );
                        },
                    ),
                ]
            })
            .relocation(
                Relocation::new()
                    .by_org(&["shop_items", "shop_notes"])
                    .follow("shop_lines", "item_id", "shop_items")
                    .copy_on_split(&["shop_settings"])
                    .sealed("shop_items", "secret", "shop.item_secret", "id")
                    .table(
                        "shop_contacts",
                        TablePolicy::TenantWide {
                            on_split: autoxide_kernel::unstable::tenancy::Split::Stay,
                            on_merge: autoxide_kernel::unstable::tenancy::Merge::Import,
                        },
                    ),
            )
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        match &self.hook {
            Some(hook) => context
                .contribute::<dyn autoxide_kernel::unstable::tenancy::SwitchHook>(hook.clone()),
            None => Ok(()),
        }
    }
}

/// A job of the tenant scheduled later (not due when a merge drains the queues).
#[derive(serde::Serialize)]
pub(super) struct Later;

impl autoxide_kernel::job::Job for Later {
    const KIND: &'static str = "kernel.later_test";
}
