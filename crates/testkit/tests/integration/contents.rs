//! `TestApp::contents`: test của module nạp thử bản ghi vừa lưu, hỏi phần nào được ra ngoài và ai được xem, mà không cần dựng
//! module quét. Chỉ dùng API ổn định (module ngoài không cần `unstable`).

use std::sync::Arc;

use autoxide_kernel::access::{Grant, Principal, Scope, ScopedPermission};
use autoxide_kernel::content::{ContentField, ContentKind, ContentRecord, ContentSource, Want};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const READ: ScopedPermission = ScopedPermission::new("testkit.read", "Read items.");
const ITEM: &str = "testkit.item";
const KNOWN: Uuid = Uuid::from_u128(1);

/// Một món hàng ở nút gốc của khách đang hỏi: tên công khai, mã hàng chỉ đọc trên máy chủ.
struct Shelf;

#[autoxide_kernel::async_trait]
impl ContentSource for Shelf {
    async fn load(
        &self,
        tenant: &TenantContext,
        _: &str,
        ids: &[Uuid],
        _: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let mut item = ContentRecord::new(KNOWN, root_of(tenant.id()).as_uuid(), "Lamp", true);
        item.text("name", Some("en"), "Lamp");
        item.text("sku", None, "SKU-1");
        Ok(if ids.contains(&KNOWN) { vec![item] } else { Vec::new() })
    }

    async fn ids_after(
        &self,
        _: &TenantContext,
        _: &str,
        after: Uuid,
        _: u64,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(if after < KNOWN { vec![KNOWN] } else { Vec::new() })
    }
}

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        let item = ContentKind::new(ITEM, "item", "/api/v1/testkit/items/{id}", READ.permission())
            .changed_by(&["testkit.item_changed"]);
        Manifest::new("testkit", "")
            .permissions([READ.permission()])
            .events([EventInfo::new("testkit.item_changed", "An item changed.")])
            .content(
                [item],
                [
                    ContentField::outside(ITEM, "name", &["ItemRequest.name"]),
                    ContentField::here(ITEM, "sku", &["ItemRequest.sku"]),
                ],
            )
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn ContentSource>(Arc::new(Shelf))
    }
}

#[tokio::test]
async fn nap_ban_ghi_hoi_phan_ra_ngoai_va_ai_duoc_xem() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Shop).build().await.unwrap();
        let (contents, tenant) = (app.contents(), app.default_tenant());
        assert_eq!(contents.kinds().map(|kind| kind.key()).collect::<Vec<_>>(), [ITEM]);

        let ids = [KNOWN, Uuid::from_u128(2)];
        let records = contents.load(&tenant, ITEM, &ids, Want::Texts).await.unwrap();
        let [record] = records.as_slice() else { panic!("{records:?}") };
        assert_eq!(record.texts.len(), 2);
        let sent = contents.outside_part(ITEM, record).unwrap();
        assert_eq!(sent.texts.iter().map(|text| text.field).collect::<Vec<_>>(), ["name"]);

        let holding = |org: OrgId| {
            let grant = Grant::new(org, Scope::Unit);
            Principal::with_grants(Uuid::from_u128(9), [("testkit.read".to_owned(), grant)])
        };
        let elsewhere = OrgId::from_uuid(Uuid::from_u128(77));
        for (who, sees) in [
            (holding(root_of(tenant.id())), true),
            (holding(elsewhere), false),
            (Principal::new(Uuid::from_u128(9), []), false),
        ] {
            let answer = contents.may_read(&tenant, &who, ITEM, record).await.unwrap();
            assert_eq!(answer, sees, "{who:?}");
        }
    })
    .await
    .unwrap();
}
