//! Hợp đồng nội dung cho bộ quét (`unstable::content`): chỉ trường đã khai, đúng khách, chỉ phần công khai được ra ngoài,
//! kết luận về chữ cũ thì bỏ, khai sai thì không khởi động. Nguồn ở đây giữ dữ liệu trong bộ nhớ, chia theo khách; nguồn
//! đọc database thật kiểm ở từng module.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventInfo};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Contents, Finding, OutsideUse, Place,
    Reading, Verdict, Want,
};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: ScopedPermission = ScopedPermission::new("shop.read", "Read the shop.");
const PERSONAL: ScopedPermission = ScopedPermission::new("shop.read_personal", "See sellers.");
const AUDIT: Permission = Permission::new("shop.audit", "Audit the shop.");

const ITEM: &str = "shop.item";
const LETTER: &str = "shop.letter";

const KINDS: [ContentKind; 2] = [
    ContentKind::new(ITEM, "item", "/api/v1/shop/items/{id}", READ.permission())
        .topics(&["goods"])
        .changed_by(&["shop.item_changed"])
        .removed_by(&["shop.item_deleted"]),
    ContentKind::new(LETTER, "letter", "/api/v1/shop/letters/{id}", READ.permission())
        .owned()
        .personal_with(PERSONAL.permission())
        .changed_by(&["shop.letter_changed"]),
];

const FIELDS: [ContentField; 6] = [
    ContentField::outside(ITEM, "name", &["ItemRequest.name"]),
    ContentField::outside(ITEM, "photo", &["ItemRequest.photo_file_id"]),
    ContentField::here(ITEM, "sku", &["ItemRequest.sku"]),
    ContentField::personal(LETTER, "body", &["LetterRequest.body"]),
    ContentField::outside(LETTER, "topic", &["LetterRequest.topic"]),
    ContentField::never("How the seller is paid.", &["ItemRequest.bank_account"]),
];

type Rows = BTreeMap<(TenantId, &'static str), Vec<ContentRecord>>;
type Told = Arc<Mutex<Vec<(TenantId, Uuid, usize)>>>;

/// Bản ghi theo khách, và kết luận module đã nhận.
#[derive(Clone, Default)]
struct Shelf {
    rows: Arc<Mutex<Rows>>,
    told: Told,
    /// Mỗi kết luận đã nhận có phải là "sạch" không.
    clean: Arc<Mutex<Vec<bool>>>,
}

impl Shelf {
    fn put(&self, tenant: &TenantContext, kind: &'static str, record: ContentRecord) {
        let mut rows = self.rows.lock().unwrap();
        let rows = rows.entry((tenant.id(), kind)).or_default();
        rows.retain(|row| row.id != record.id);
        rows.push(record);
    }

    fn of(&self, tenant: &TenantContext, kind: &str) -> Vec<ContentRecord> {
        let rows = self.rows.lock().unwrap();
        let mine = rows.iter().filter(|((of, name), _)| *of == tenant.id() && *name == kind);
        mine.flat_map(|(_, rows)| rows.clone()).collect()
    }
}

#[async_trait::async_trait]
impl ContentSource for Shelf {
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        _: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        assert!(ids.len() <= 100, "kernel chia lô");
        // Cố ý trả thừa: mọi bản ghi của khách, không chỉ cái được hỏi.
        Ok(self.of(tenant, kind))
    }

    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error> {
        let mut ids: Vec<Uuid> = self.of(tenant, kind).iter().map(|record| record.id).collect();
        ids.sort_unstable();
        // Thư: cố ý quên `after`, vẫn theo `limit`. Trang hai mà bỏ hết trong im lặng thì bên quét tưởng đã đi hết.
        ids.retain(|id| kind == LETTER || *id > after);
        ids.truncate(usize::try_from(limit).unwrap());
        Ok(ids)
    }

    async fn concluded(
        &self,
        tenant: &TenantContext,
        _: &str,
        record: &ContentRecord,
        verdict: &Verdict,
    ) -> Result<(), Error> {
        self.told.lock().unwrap().push((tenant.id(), record.id, verdict.findings.len()));
        self.clean.lock().unwrap().push(verdict.is_clean());
        Ok(())
    }
}

/// `source`: `None` thì quên phần nạp.
struct Shop {
    kinds: Vec<ContentKind>,
    fields: Vec<ContentField>,
    source: Option<Shelf>,
}

impl Shop {
    fn new(shelf: &Shelf) -> Self {
        Shop { kinds: KINDS.to_vec(), fields: FIELDS.to_vec(), source: Some(shelf.clone()) }
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        let (kinds, fields) = (self.kinds.clone(), self.fields.clone());
        Manifest::new("shop", "")
            .permissions([READ.permission(), PERSONAL.permission(), AUDIT])
            .events([
                EventInfo::new("shop.item_changed", "An item changed."),
                EventInfo::new("shop.item_deleted", "An item was deleted."),
                EventInfo::new("shop.letter_changed", "A letter changed."),
            ])
            .translation(
                "vi",
                r#"{"text:item": "món hàng", "text:How the seller is paid.": "Cách trả tiền."}"#,
            )
            .unstable(|unstable| {
                if kinds.is_empty() && fields.is_empty() {
                    return unstable;
                }
                unstable.content(kinds, fields)
            })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        match self.source.take() {
            Some(shelf) => context.contribute::<dyn ContentSource>(Arc::new(shelf)),
            None => Ok(()),
        }
    }
}

/// Bên quét: chỉ giữ handle của kernel. Đăng ký TRƯỚC `shop` mà vẫn biết mọi loại và event ngay ở `start`.
struct Scanner;

impl Module for Scanner {
    fn manifest(&self) -> Manifest {
        Manifest::new("scanner", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let contents = context.kernel::<Contents>()?;
        let events: Vec<_> =
            contents.events().into_iter().filter(|e| e.starts_with("shop.")).collect();
        assert_eq!(events, ["shop.item_changed", "shop.item_deleted", "shop.letter_changed"]);
        context.provide(Arc::new(contents))
    }
}

fn item(id: u128, org: OrgId, name: &str) -> ContentRecord {
    let mut record = ContentRecord::new(Uuid::from_u128(id), org.as_uuid(), name, true);
    record.text("name", Some("vi"), name);
    record.text("sku", None, "SKU-1");
    record.picture("photo", Uuid::from_u128(900 + id));
    record
}

fn one_finding() -> Verdict {
    let finding = Finding::new(Some("x".to_owned()), vec![Place::new("name", "món")]);
    Verdict::new(vec![finding], OutsideUse::Off)
}

#[tokio::test]
async fn nap_dung_khach_dung_truong_va_di_het_du_lieu_cu() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let app = TestApp::builder(test)
            .tenant("north")
            .tenant("south")
            .module(Scanner)
            .module(Shop::new(&shelf))
            .build()
            .await
            .unwrap();
        let contents = app.api::<Contents>().unwrap();
        let (north, south) =
            (app.tenant("north").await.unwrap(), app.tenant("south").await.unwrap());
        for id in 1..=5 {
            shelf.put(&north, ITEM, item(id, root_of(north.id()), &format!("món {id}")));
        }
        shelf.put(&south, ITEM, item(6, root_of(south.id()), "của khách khác"));

        // Hỏi ID của khách khác thì không có gì, và không nhận bản ghi mình không hỏi.
        let ids = [1, 3, 6].map(Uuid::from_u128);
        let records = contents.load(&north, ITEM, &ids, Want::TextsAndPictures).await.unwrap();
        let mut got: Vec<u128> = records.iter().map(|record| record.id.as_u128()).collect();
        got.sort_unstable();
        assert_eq!(got, [1, 3]);
        assert_eq!(records[0].pictures.len(), 1);
        let texts = contents.load(&north, ITEM, &ids, Want::Texts).await.unwrap();
        assert!(texts.iter().all(|record| record.pictures.is_empty()));

        // Đi hết dữ liệu có sẵn theo trang, đúng thứ tự.
        let (mut after, mut walked) = (Uuid::nil(), Vec::new());
        loop {
            let page = contents.ids_after(&north, ITEM, after, 2).await.unwrap();
            let Some(last) = page.last() else { break };
            assert!(page.len() <= 2);
            after = *last;
            walked.extend(page.iter().map(Uuid::as_u128));
        }
        assert_eq!(walked, [1, 2, 3, 4, 5]);
        let letter = |id| ContentRecord::new(Uuid::from_u128(id), Uuid::nil(), "Thư", false);
        [11, 12, 13].into_iter().for_each(|id| shelf.put(&north, LETTER, letter(id)));
        let page = contents.ids_after(&north, LETTER, Uuid::nil(), 2).await.unwrap();
        assert!(contents.ids_after(&north, LETTER, page[1], 2).await.is_err());

        // Nguồn trả một trường không khai: cả câu trả lời bị từ chối, không đọc lén.
        let mut sneaky = item(7, root_of(north.id()), "món 7");
        sneaky.text("bank_account", None, "VCB 0123");
        shelf.put(&north, ITEM, sneaky);
        let error = contents.load(&north, ITEM, &[Uuid::from_u128(7)], Want::Texts).await;
        let error = format!("{:?}", error.unwrap_err());
        assert!(!error.contains("VCB"), "{error}");
        assert!(contents.load(&north, "shop.nothing", &ids, Want::Texts).await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_phan_cong_khai_da_khai_moi_ra_ngoai() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let app =
            TestApp::builder(test).module(Scanner).module(Shop::new(&shelf)).build().await.unwrap();
        let contents = app.api::<Contents>().unwrap();
        let tenant = app.default_tenant();
        let root = root_of(tenant.id());
        let mut record = item(1, root, "món");
        record.text("name", Some("en"), "bản nháp chưa đăng");
        record.texts.last_mut().unwrap().public = false;
        shelf.put(&tenant, ITEM, record);
        let id = [Uuid::from_u128(1)];
        let loaded = contents.load(&tenant, ITEM, &id, Want::TextsAndPictures).await.unwrap();
        let sent = contents.outside(ITEM, &loaded[0]).unwrap();
        let texts: Vec<(&str, &str)> =
            sent.texts.iter().map(|text| (text.field, text.text.as_str())).collect();
        assert_eq!(texts, [("name", "món")], "không mã hàng, không bản nháp");
        assert_eq!((sent.pictures.len(), sent.title.as_str(), sent.owner_id), (1, "", None));
        // Phần gửi đi vẫn mang dấu của cả bản ghi: đổi mã hàng thì kết luận cũ cũng hết hiệu lực.
        assert_eq!(sent.stamp(), loaded[0].stamp());

        // Bản ghi không công khai, và loại chỉ còn dữ liệu cá nhân: không gửi gì.
        let mut hidden = loaded[0].clone();
        hidden.public = false;
        assert_eq!(contents.outside(ITEM, &hidden), None);
        let mut letter = ContentRecord::new(Uuid::from_u128(2), root.as_uuid(), "Thư", true);
        letter.text("body", None, "Tôi tên là Ada, số 0901234567");
        assert_eq!(contents.outside(LETTER, &letter), None);
        letter.text("topic", None, "Giao hàng");
        let sent = contents.outside(LETTER, &letter).unwrap();
        assert_eq!(sent.texts.iter().map(|text| text.field).collect::<Vec<_>>(), ["topic"]);
        assert_eq!(contents.outside("shop.nothing", &letter), None);
        // Thứ đang gõ mà người gõ hỏi: chỉ trường khai `outside`.
        let mut draft = ContentRecord::draft(root);
        draft.text("name", None, "đang gõ");
        draft.text("sku", None, "S");
        assert_eq!(contents.outside(ITEM, &draft).unwrap().texts.len(), 1);
        assert!(contents.only_declared(ITEM, &draft).is_ok());
        draft.text("bank_account", None, "0123");
        assert!(contents.only_declared(ITEM, &draft).is_err());
        assert_eq!(contents.reading(ITEM, "sku"), Some(Reading::Here));
        assert_eq!(contents.reading(ITEM, "bank_account"), None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ket_luan_ve_module_chu_chi_khi_noi_dung_con_nguyen() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let app = TestApp::builder(test)
            .tenant("north")
            .tenant("south")
            .module(Scanner)
            .module(Shop::new(&shelf))
            .build()
            .await
            .unwrap();
        let contents = app.api::<Contents>().unwrap();
        let (north, south) =
            (app.tenant("north").await.unwrap(), app.tenant("south").await.unwrap());
        let root = root_of(north.id());
        let id = Uuid::from_u128(1);
        shelf.put(&north, ITEM, item(1, root, "cũ"));
        let stamp_of = async |want| {
            let records = contents.load(&north, ITEM, &[id], want).await.unwrap();
            contents.outside(ITEM, &records[0]).unwrap().stamp()
        };
        let verdict = one_finding();
        let conclude = async |tenant: &TenantContext, stamp: &str| {
            contents.conclude(tenant, ITEM, id, stamp, &verdict).await.unwrap()
        };
        for want in [Want::Texts, Want::TextsAndPictures] {
            assert!(conclude(&north, &stamp_of(want).await).await);
        }
        assert_eq!(*shelf.told.lock().unwrap(), [(north.id(), id, 1), (north.id(), id, 1)]);
        let old = stamp_of(Want::TextsAndPictures).await;
        // Sai khách, dấu lạ, dấu của bản nháp: module không được báo.
        assert!(!conclude(&south, &old).await);
        assert!(!conclude(&north, "xyz").await);
        assert!(!conclude(&north, &ContentRecord::draft(root).stamp()).await);
        // Người ta vừa sửa: kết luận về chữ cũ bỏ đi.
        shelf.put(&north, ITEM, item(1, root, "mới"));
        assert!(!conclude(&north, &old).await);
        // Bản nháp được đăng, chữ không đổi: kết luận về bản nháp không gỡ được kết luận về bài đã đăng.
        let mut hidden = item(1, root, "mới");
        hidden.public = false;
        shelf.put(&north, ITEM, hidden);
        let draft = contents.load(&north, ITEM, &[id], Want::Texts).await.unwrap()[0].stamp();
        shelf.put(&north, ITEM, item(1, root, "mới"));
        assert!(!conclude(&north, &draft).await);
        assert_eq!(shelf.told.lock().unwrap().len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nguoi_doc_duoc_ban_ghi_moi_thay() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let app = TestApp::builder(test)
            .tenant("other")
            .module(Scanner)
            .module(Shop::new(&shelf))
            .build()
            .await
            .unwrap();
        let contents = app.api::<Contents>().unwrap();
        let tenant = app.default_tenant();
        let root = root_of(tenant.id());
        let [north, south] = [71, 72].map(|id| OrgId::from_uuid(Uuid::from_u128(id)));
        let write = tenant.db().begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, top, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), south, top, 8).await.unwrap();
        write.commit().await.unwrap();

        let ada = Uuid::from_u128(0xada);
        let who = |id: Uuid, grants: &[(&str, OrgId, Scope)]| {
            let grants = grants.iter();
            let grants =
                grants.map(|(name, org, scope)| ((*name).to_owned(), Grant::new(*org, *scope)));
            Principal::with_grants(id, grants.collect::<Vec<_>>())
        };
        let may = async |principal: &Principal, kind: &str, record: &ContentRecord| {
            contents.may_read(&tenant, principal, kind, record).await.unwrap()
        };
        let boss = who(ada, &[("shop.read", root, Scope::Tenant)]);
        let clerk = who(ada, &[("shop.read", north, Scope::Subtree)]);
        let nobody = who(ada, &[("shop.audit", root, Scope::Tenant)]);
        let (here, there) = (item(1, north, "a"), item(2, south, "b"));
        assert!(may(&boss, ITEM, &here).await && may(&boss, ITEM, &there).await);
        assert!(may(&clerk, ITEM, &here).await);
        assert!(!may(&clerk, ITEM, &there).await, "nhánh khác");
        assert!(!may(&nobody, ITEM, &here).await);
        assert!(!may(&boss, "shop.nothing", &here).await);

        // Loại có chủ và có trường cá nhân: thiếu quyền xem không che thì chỉ đọc được thư của mình.
        let letter = |owner: Option<Uuid>| {
            ContentRecord::new(Uuid::from_u128(3), north.as_uuid(), "Thư", false).owned_by(owner)
        };
        let (mine, theirs) = (letter(Some(ada)), letter(Some(Uuid::from_u128(0xb0b))));
        assert!(may(&boss, LETTER, &mine).await);
        assert!(!may(&boss, LETTER, &theirs).await, "ở module gốc người này thấy bản che");
        assert!(!may(&boss, LETTER, &letter(None)).await);
        let own = who(
            ada,
            &[("shop.read", root, Scope::Own), ("shop.read_personal", root, Scope::Tenant)],
        );
        assert!(may(&own, LETTER, &mine).await);
        assert!(!may(&own, LETTER, &theirs).await, "quyền chỉ với tới của mình");
        assert!(!may(&own, LETTER, &letter(None)).await, "không của ai");
        let grants =
            [("shop.read", root, Scope::Tenant), ("shop.read_personal", south, Scope::Subtree)];
        assert!(
            !may(&who(ada, &grants), LETTER, &theirs).await,
            "quyền xem không che ở nhánh khác"
        );
        let grants =
            [("shop.read", root, Scope::Tenant), ("shop.read_personal", north, Scope::Unit)];
        assert!(may(&who(ada, &grants), LETTER, &theirs).await);

        // Có quyền mà phiên phải xác nhận lại: nói rõ, không trả lời "không thấy gì".
        let marked = StepUp::new(None, autoxide_kernel::time::Duration::from_mins(15));
        let stale = boss.clone().with_step_up(marked.with_marked(["shop.read".to_owned()]));
        let error = contents.may_read(&tenant, &stale, ITEM, &here).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");

        // Người của khách này hỏi về bản ghi của khách khác.
        let other = app.tenant("other").await.unwrap();
        assert!(!contents.may_read(&other, &boss, ITEM, &here).await.unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn event_noi_ban_ghi_nao_doi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Scanner)
            .module(Shop::new(&Shelf::default()))
            .build()
            .await
            .unwrap();
        let contents = app.api::<Contents>().unwrap();
        let id = Uuid::from_u128(5);
        let change = |name: &str, subject: Option<String>| {
            let mut event = Delivered::new(app.default_tenant(), "shop", name, json!({}));
            event.subject = subject;
            contents.change(&event).map(|change| (change.kind.key(), change.id, change.removed))
        };
        let about = |kind: &str| Some(format!("{kind}:{id}"));
        assert_eq!(change("shop.item_changed", about(ITEM)), Some((ITEM, id, false)));
        assert_eq!(change("shop.item_deleted", about(ITEM)), Some((ITEM, id, true)));
        for (name, subject) in [
            ("shop.item_changed", None),
            ("shop.item_changed", about(LETTER)),
            ("shop.item_changed", about("shop.other")),
            ("shop.item_changed", Some("shop.item:abc".to_owned())),
            ("shop.sold", about(ITEM)),
        ] {
            assert_eq!(change(name, subject.clone()), None, "{name} {subject:?}");
        }
    })
    .await
    .unwrap();
}

/// Gói chỉ bật module này; module nền luôn bật.
struct Only(&'static str);

#[async_trait::async_trait]
impl Entitlements for Only {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().enable_module(self.0)))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn goi_khong_co_module_thi_khong_doc_noi_dung_cua_no() {
    for (plan, on) in [("shop", true), ("scanner", false)] {
        TestDatabase::run(async |test| {
            let shelf = Shelf::default();
            let app = TestApp::builder(test)
                .tenant("acme")
                .provide::<dyn Entitlements>(Arc::new(Only(plan)))
                .module(Scanner)
                .module(Shop::new(&shelf))
                .build()
                .await
                .unwrap();
            let contents = app.api::<Contents>().unwrap();
            let tenant = app.tenant("acme").await.unwrap();
            let root = root_of(tenant.id());
            shelf.put(&tenant, ITEM, item(1, root, "món"));
            let kinds = contents.kinds_for(&tenant).await.unwrap();
            assert_eq!(kinds.iter().any(|kind| kind.key() == ITEM), on, "{plan}");
            let id = Uuid::from_u128(1);
            let loaded = contents.load(&tenant, ITEM, &[id], Want::Texts).await;
            let walked = contents.ids_after(&tenant, ITEM, Uuid::nil(), 10).await;
            if on {
                assert_eq!((loaded.unwrap().len(), walked.unwrap().len()), (1, 1));
            } else {
                assert_eq!(loaded.unwrap_err().code(), "module_not_enabled");
                assert_eq!(walked.unwrap_err().code(), "module_not_enabled");
                let error = contents.conclude(&tenant, ITEM, id, "t-x", &one_finding()).await;
                assert_eq!(error.unwrap_err().code(), "module_not_enabled");
                assert!(shelf.told.lock().unwrap().is_empty());
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn nguoi_van_hanh_xem_duoc_phan_khai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("root", 1, &["kernel.modules.read"])
            .module(Scanner)
            .module(Shop::new(&Shelf::default()))
            .build()
            .await
            .unwrap();
        let content = async |module: &str| -> Value {
            let uri = format!("/api/v1/kernel/modules/{module}");
            let request = app.get(&uri).token("root").header("accept-language", "vi");
            request.send().await.unwrap().json()["data"]["content"].clone()
        };
        let shop = content("shop").await;
        assert_eq!(
            shop["kinds"][0],
            json!({
                "key": ITEM, "label": "món hàng", "permission": "shop.read", "personal_permission": null,
                "fields": [
                    {"name": "name", "reading": "outside", "inputs": ["ItemRequest.name"]},
                    {"name": "photo", "reading": "outside", "inputs": ["ItemRequest.photo_file_id"]},
                    {"name": "sku", "reading": "here", "inputs": ["ItemRequest.sku"]},
                ],
                "changed_by": ["shop.item_changed"], "removed_by": ["shop.item_deleted"],
            })
        );
        assert_eq!(shop["kinds"][1]["fields"][0]["reading"], "personal");
        assert_eq!(shop["kinds"][1]["personal_permission"], "shop.read_personal");
        assert_eq!(
            shop["never_read"],
            json!([{"reason": "Cách trả tiền.", "inputs": ["ItemRequest.bank_account"]}])
        );
        assert_eq!(content("scanner").await, Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_sai_thi_khong_khoi_dong() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let start = async |shop: Shop| match TestApp::builder(test).module(shop).build().await {
            Ok(_) => panic!("phải từ chối khởi động"),
            Err(error) => error.to_string(),
        };
        let with = |field: ContentField| {
            let mut shop = Shop::new(&shelf);
            shop.fields.push(field);
            shop
        };
        let error = start(with(ContentField::here(ITEM, "note", &["ItemRequest.password"]))).await;
        assert!(error.contains("module `shop`") && error.contains("can never be read"), "{error}");
        let error = start(with(ContentField::outside(ITEM, "mail", &["ItemRequest.email"]))).await;
        assert!(error.contains("never leaves this server"), "{error}");
        // Khai loại mà quên phần nạp; nạp mà không khai loại nào.
        let error = start(Shop { source: None, ..Shop::new(&shelf) }).await;
        assert!(error.contains("contributes no `ContentSource`"), "{error}");
        let error = start(Shop { kinds: vec![], fields: vec![], ..Shop::new(&shelf) }).await;
        assert!(error.contains("declares no content kind"), "{error}");
    })
    .await
    .unwrap();
}

/// Module chủ chỉ thấy "sạch" khi bộ quét nói đã xem hết; xem mỗi phần chữ của bản ghi có ảnh thì không bao giờ là xem hết.
#[tokio::test]
async fn chua_kiem_het_thi_module_chu_khong_thay_la_sach() {
    TestDatabase::run(async |test| {
        let shelf = Shelf::default();
        let app =
            TestApp::builder(test).module(Scanner).module(Shop::new(&shelf)).build().await.unwrap();
        let contents = app.api::<Contents>().unwrap();
        let tenant = app.default_tenant();
        let mut plain = item(2, root_of(tenant.id()), "không ảnh");
        plain.pictures.clear();
        shelf.put(&tenant, ITEM, item(1, root_of(tenant.id()), "có ảnh"));
        shelf.put(&tenant, ITEM, plain);
        let unsaid = Verdict::new(Vec::new(), OutsideUse::Off);
        let complete = unsaid.clone().complete();
        for (id, want, verdict, clean) in [
            (1, Want::TextsAndPictures, &unsaid, false),
            (1, Want::TextsAndPictures, &complete, true),
            (1, Want::Texts, &complete, false),
            (2, Want::Texts, &complete, true),
            (2, Want::Texts, &unsaid, false),
        ] {
            let id = Uuid::from_u128(id);
            let stamp = contents.load(&tenant, ITEM, &[id], want).await.unwrap()[0].stamp();
            assert!(contents.conclude(&tenant, ITEM, id, &stamp, verdict).await.unwrap());
            assert_eq!(shelf.clean.lock().unwrap().pop(), Some(clean), "{id} {want:?}");
        }
    })
    .await
    .unwrap();
}
