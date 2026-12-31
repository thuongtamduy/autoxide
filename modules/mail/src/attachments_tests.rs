//! Kiểm đính kèm lúc xếp hàng với kho file giả: nơi lưu lỗi hay không trả lời thì vẫn nhận, theo cỡ file gốc; lỗi không đổi khi
//! thử lại thì từ chối ngay. Cả hai database; không chờ giờ thật.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use autoxide_files::api::{FileInfo, Files, OpenedFile, PublicFile};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::attachments::Attachments;
use crate::config::Limits;

const FINE: Uuid = Uuid::from_u128(1);
const BROKEN: Uuid = Uuid::from_u128(2);
const SILENT: Uuid = Uuid::from_u128(3);
/// Nơi lưu không trả lời, và người gọi không xem được file.
const HIDDEN: Uuid = Uuid::from_u128(4);
/// Mã của module `files` (hằng, để `xtask check` không coi là mã của `mail`).
const FILES_NOT_FOUND: &str = "files.file_not_found";

/// Mỗi file 60 byte lúc tải lên, 10 byte khi đã bỏ metadata.
struct Storage;

#[autoxide_kernel::async_trait]
impl Files for Storage {
    async fn find(&self, _: &TenantContext, _: &Principal, id: Uuid) -> Result<FileInfo, Error> {
        if id == HIDDEN {
            return Err(Error::not_found(FILES_NOT_FOUND, "x"));
        }
        Ok(FileInfo::new(id, "photo.jpg", "image/jpeg", 60, "", Timestamp::now()))
    }

    async fn open(&self, _: &TenantContext, _: &Principal, _: Uuid) -> Result<OpenedFile, Error> {
        Err(Error::internal("not opened when a mail is queued"))
    }

    async fn open_cleaned(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.open(tenant, caller, id).await
    }

    async fn cleaned_size(&self, _: &TenantContext, _: &Principal, id: Uuid) -> Result<u64, Error> {
        match id {
            FINE => Ok(10),
            BROKEN => Err(Error::internal("the storage is down")),
            _ => std::future::pending().await,
        }
    }

    async fn public_files(
        &self,
        _: &TenantContext,
        _: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, PublicFile>, Error> {
        Ok(std::collections::HashMap::new())
    }

    async fn public_now(
        &self,
        _: &TenantContext,
        _: &[Uuid],
    ) -> Result<std::collections::HashSet<Uuid>, Error> {
        Ok(std::collections::HashSet::new())
    }
}

/// Module thử cung cấp kho file giả và giữ một [`Attachments`] không chờ.
struct Direct(Arc<OnceLock<Attachments>>);

impl Module for Direct {
    fn manifest(&self) -> Manifest {
        Manifest::new("direct", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Files>(Arc::new(Storage))?;
        let limits = Limits { recipients: 3, attachments: 5, attachment_bytes: 100 };
        let attachments = Attachments::new(context.later(), context.recheck(), limits);
        assert!(self.0.set(attachments.waiting(Duration::ZERO)).is_ok());
        Ok(())
    }
}

#[tokio::test]
async fn noi_luu_loi_hay_im_lang_thi_tinh_theo_file_goc() {
    TestDatabase::run(async |test| {
        let direct = Arc::new(OnceLock::new());
        let app = TestApp::builder(test)
            .user("ada", 0xada, &["files.upload"])
            .publish_users()
            .module(Direct(direct.clone()))
            .build()
            .await
            .unwrap();
        let attachments = direct.get().unwrap();
        let tenant = app.default_tenant();
        let ada = Principal::new(Uuid::from_u128(0xada), ["files.upload".to_owned()]);
        let ada = ada.snapshot();
        let check = async |ids: &[Uuid]| attachments.check(&tenant, &ada, ids, ids).await;
        let code = |checked: Result<(), Error>| checked.unwrap_err().code().to_owned();
        for ids in [&[FINE][..], &[BROKEN], &[SILENT], &[SILENT, FINE], &[FINE, BROKEN]] {
            check(ids).await.unwrap();
        }
        // Hai file 60 byte vượt 100; kèm file đã biết cỡ sạch thì tính đúng cỡ đó.
        assert_eq!(code(check(&[BROKEN, SILENT]).await), "validation_failed");
        for ids in [&[HIDDEN][..], &[SILENT, HIDDEN]] {
            assert_eq!(code(check(ids).await), "mail.attachment_not_found");
        }
    })
    .await
    .unwrap();
}
