//! Module mẫu `shop` của test tách / gộp: bảng, chính sách cho từng bảng, hook của bước chuyển (tách khỏi
//! `relocation.rs`, chỉ di chuyển code).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::outbox_migration;
use autoxide_kernel::job::jobs_migration;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::migration::adopt;
use autoxide_kernel::tenancy::{Relocation, RelocationKind, TablePolicy, TenantId};

/// Bảng của module mẫu `shop`.
struct CreateShop;

impl MigrationName for CreateShop {
    fn name(&self) -> &str {
        "m0001_shop"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateShop {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("shop_items")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid_null("org_id"))
                    .col(schema::string_len("name", 100))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("shop_items_name_unique")
                    .table("shop_items")
                    .unique()
                    .col("tenant_id")
                    .col("name")
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("shop_lines")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid("item_id"))
                    .col(schema::big_integer("quantity"))
                    .foreign_key(
                        ForeignKey::create()
                            .name("shop_lines_item_fk")
                            .from("shop_lines", "item_id")
                            .to("shop_items", "id"),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("shop_notes")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::uuid_null("org_id"))
                    .col(schema::uuid_null("item_id"))
                    .foreign_key(
                        ForeignKey::create()
                            .name("shop_notes_item_fk")
                            .from("shop_notes", "item_id")
                            .to("shop_items", "id"),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("shop_settings")
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("key", 50))
                    .col(schema::string_len("value", 100))
                    .primary_key(Index::create().col("tenant_id").col("key"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("shop_buyers")
                    .col(schema::pk_uuid("id"))
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("email", 100))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in ["shop_buyers", "shop_settings", "shop_notes", "shop_lines", "shop_items"] {
            manager.drop_table(Table::drop().table(table).to_owned()).await?;
        }
        Ok(())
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
impl autoxide_kernel::tenancy::SwitchHook for Gate {
    async fn switch(
        &self,
        control: &autoxide_kernel::db::AllTenantsTx,
        relocation: &autoxide_kernel::tenancy::RelocationSwitch,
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
                    jobs_migration("m0002_create_jobs", "shop"),
                    outbox_migration("m0003_create_events", "shop"),
                    autoxide_kernel::event::outbox_actor_migration("m0004_add_event_actor", "shop"),
                    adopt(
                        "m0005_tenancy",
                        vec![
                            autoxide_kernel::job::tenant_table("shop"),
                            autoxide_kernel::event::tenant_table("shop"),
                        ],
                    ),
                    autoxide_kernel::event::outbox_access_migration("k0001_event_access", "shop"),
                ]
            })
            .relocation(
                Relocation::new()
                    .by_org(&["shop_items", "shop_notes"])
                    .follow("shop_lines", "item_id", "shop_items")
                    .copy_on_split(&["shop_settings"])
                    .table(
                        "shop_buyers",
                        TablePolicy::TenantWide {
                            on_split: autoxide_kernel::tenancy::Split::Stay,
                            on_merge: autoxide_kernel::tenancy::Merge::Import,
                        },
                    ),
            )
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        match &self.hook {
            Some(hook) => {
                context.contribute::<dyn autoxide_kernel::tenancy::SwitchHook>(hook.clone())
            }
            None => Ok(()),
        }
    }
}
