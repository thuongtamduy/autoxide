// Phần `files` tự dùng sau `RecordFiles`: không thuộc hợp đồng, ngoài crate không gọi tên được (`super::super` là gốc crate).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::{Evidence, FileInfo, Held, NewFile, OpenedFile, RecordKey, Which};

// Phần đang chạy của `files`, `files` công bố cho `RecordFiles` dựng ở module khác. Kiểu riêng tư: ngoài crate không gọi tên
// được, nên không ai ghi event hay lấy chứng cứ của `files` bằng đường này.
pub(in super::super) struct RunningFiles {
    pub(in super::super) outbox: Outbox,
    pub(in super::super) evidence: Arc<dyn EvidenceStore>,
    pub(in super::super) module_files: Arc<dyn ModuleFiles>,
}

impl std::fmt::Debug for RunningFiles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RunningFiles")
    }
}

// Lưu file module tự làm ra (`stored.rs`), sau khi `RecordFiles` đã kiểm bản ghi thuộc module gọi.
#[autoxide_kernel::async_trait]
pub(in super::super) trait ModuleFiles: Send + Sync {
    async fn store(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        file: NewFile,
    ) -> Result<FileInfo, Error>;
}

// Việc của `files` với chứng cứ (`evidence.rs`), sau khi `RecordFiles` đã kiểm bản ghi thuộc module gọi. Trait chứ không phải
// kiểu service: `api` không trỏ vào phần bên trong của crate.
#[autoxide_kernel::async_trait]
pub(in super::super) trait EvidenceStore: Send + Sync {
    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        (record, files): (&RecordKey, Which<'_>),
        case: &RecordKey,
        until: Option<Timestamp>,
    ) -> Result<Held, Error>;

    async fn list(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<Evidence>, Error>;

    async fn open(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error>;

    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        case: &RecordKey,
        files: Which<'_>,
    ) -> Result<(), Error>;
}
