//! Importing a file a user already uploaded: the module that keeps uploads (`files`) publishes [`UploadedFiles`]
//! (`context.provide::<dyn UploadedFiles>`); the kernel reads the file through it, under that module's own viewing
//! rule, without depending on it. With no such module, imports take the file in the request body only.

use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::storage::ByteStream;
use crate::tenancy::TenantContext;

/// An uploaded file opened for an import.
#[non_exhaustive]
pub struct UploadedFile {
    /// The name the user gave it.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    pub content: ByteStream,
}

impl UploadedFile {
    pub fn new(name: impl Into<String>, size: u64, content: ByteStream) -> Self {
        UploadedFile { name: name.into(), size, content }
    }
}

/// Files users uploaded, readable by an import. One module publishes it (`context.provide::<dyn UploadedFiles>`).
#[async_trait::async_trait]
pub trait UploadedFiles: Send + Sync {
    /// File `id` of `tenant` with its content, if `principal` may read it; otherwise the publishing module's own
    /// "not found" error (it must not tell whether another person's file exists).
    async fn open_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadedFile, Error>;
}
