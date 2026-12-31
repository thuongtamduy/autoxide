//! Tool MCP của module `files`: cùng service và permission với `/api/v1/files`. Tải lên qua tool của lượt tải lên
//! (`uploads/tools.rs`: agent tự gửi byte tới đích được cấp); đọc nội dung qua MCP dạng base64, nên chỉ cho file nhỏ.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::FileResponse;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

/// Lớn nhất mà `read_file` trả (base64 to hơn khoảng một phần ba).
pub(crate) const MAX_TOOL_BYTES: u64 = 1024 * 1024;

/// Lớn nhất mà `upload_file` nhận. Nhỏ hơn trần trả về vì nội dung đi trong thân JSON (base64 to hơn một phần ba) mà
/// thân request mặc định giới hạn 1 MiB (`AUTOXIDE_HTTP_BODY_LIMIT_BYTES`): 512 KiB thành ~683 KB base64, còn dư chỗ
/// cho phần JSON-RPC bọc ngoài.
pub(crate) const MAX_UPLOAD_TOOL_BYTES: u64 = 512 * 1024;

/// A file to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileId {
    /// Id of the file.
    pub(crate) id: Uuid,
}

/// Paging and filter of `list_files`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListFilesInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
    /// Only the files uploaded by this user. Anyone may pass their own id; another user's id needs `files.manage`.
    owner_id: Option<Uuid>,
    /// Search words: only files whose name has every word as the start of one of its words, ignoring case and
    /// accents. Best matches first, then by `order`.
    q: Option<String>,
    /// Only files of this media type: a full type (`application/pdf`) or a prefix ending in `/` or `/*` (`image/`).
    content_type: Option<String>,
    /// Only files created at or after this time (RFC 3339).
    created_from: Option<autoxide_kernel::time::Timestamp>,
    /// Only files created at or before this time (RFC 3339).
    created_to: Option<autoxide_kernel::time::Timestamp>,
    /// Only files with this virus scan state: `unscanned`, `pending_scan`, `clean`, `infected` or `scan_failed`.
    scan_status: Option<String>,
    /// Only the files attached to this record of another module, `<module>.<kind>:<id>`, among the files you may see anyway.
    /// A record you may not see (the rule of `files.list_file_usages`) answers like one without files.
    attached_to: Option<String>,
    /// Only files that carry this label (`files.list_labels`), ignoring case.
    label: Option<String>,
}

/// A new name for a file.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameFileInput {
    /// Id of the file.
    id: Uuid,
    /// New file name, 1 to 255 characters, without `/`, `\\`, control or invisible formatting characters.
    name: String,
    /// The `version` of the file you read. When given, the rename is made only if nobody changed the file since;
    /// otherwise the error `precondition_failed` carries the file as it is now. `*` renames it whatever its version.
    /// Omit to overwrite without checking.
    version: Option<String>,
}

/// A small file to add with its content.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadFileInput {
    /// File name, 1 to 255 characters, without `/` or `\\`. Given back on download.
    name: String,
    /// Media type of the file. The server reads the real type from the content: it must be in the same group
    /// (`image/…`, `application/…`) and allowed here, or the upload fails.
    content_type: String,
    /// The content, base64-encoded: at most 512 KiB once decoded.
    content_base64: String,
    /// SHA-256 of the content as 64 hex digits; when given, it is checked.
    sha256: Option<String>,
}

/// Changes to a file; what is left out stays as it is.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateFileInput {
    /// Id of the file.
    id: Uuid,
    /// New file name, 1 to 255 characters, without `/`, `\\`, control or invisible formatting characters.
    name: Option<String>,
    /// Words that stand for the picture where it cannot be seen (`alt` of an `<img>`), at most 1000 characters on one line:
    /// say what it shows, not that it is a picture. `null` removes it.
    #[serde(default, deserialize_with = "crate::http::present")]
    #[validate(length(max = 4000))]
    alt_text: Option<Option<String>>,
    /// The `version` of the file you read. When given, the change is made only if nobody changed the file since; otherwise
    /// the error `precondition_failed` carries the file as it is now. `*` or leaving it out: without checking.
    version: Option<String>,
}

impl ListFilesInput {
    fn paging(&self) -> PageInput {
        PageInput::new(self.limit, self.cursor.clone(), self.order.clone())
            .with_count(self.count.unwrap_or(false))
    }
}

/// A file (or one of its thumbnails) to download.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DownloadUrlInput {
    /// Id of the file.
    id: Uuid,
    /// A thumbnail size (from `files.list_file_variants`) instead of the file itself.
    variant: Option<u32>,
}

/// A file (or one of its thumbnails) to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadFileInput {
    /// Id of the file.
    id: Uuid,
    /// A thumbnail size (from `files.list_file_variants`) instead of the file itself: a small picture of an image too
    /// large to read whole.
    variant: Option<u32>,
}

/// A file with its content.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct FileContent {
    #[serde(flatten)]
    file: FileResponse,
    /// What `content_base64` holds when a thumbnail was asked for; `null`: the file itself.
    variant: Option<ReadVariant>,
    /// The content of the file, or of the thumbnail asked for, base64-encoded.
    content_base64: String,
}

/// The thumbnail that was read.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReadVariant {
    /// The size asked for: the longest side, in pixels.
    size: u32,
    /// Media type of the thumbnail (it can differ from the type of the file).
    content_type: String,
    /// Size of the thumbnail in bytes.
    bytes: u64,
}

pub(crate) fn all(service: &Arc<FileService>) -> Vec<Tool> {
    let (list, get, read, delete, link, rename, upload, update) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    vec![
        Tool::new(
            "list_files",
            "List files, newest first (with `q`, best name matches first); follow `pagination.next_cursor` for \
             more. Your own files; with `files.manage`, every file of the tenant, and `owner_id` narrows them to \
             one uploader (another user's id needs `files.manage`). Narrow further by name (`q`), media type, \
             creation time, scan state, label and the record a file is attached to (`attached_to`).",
            move |tenant: TenantContext, principal: Principal, input: ListFilesInput| {
                let service = list.clone();
                async move {
                    let page = input.paging().page();
                    let filter = crate::filter::FileFilter {
                        owner_id: input.owner_id,
                        q: input.q,
                        content_type: input.content_type,
                        created_from: input.created_from,
                        created_to: input.created_to,
                        scan_status: input.scan_status,
                        attached_to: input.attached_to,
                        label: input.label,
                    };
                    let page = crate::filter::with_filter_errors(page, &filter)?;
                    let page = service.list(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<FileResponse>, Error>(page.map(FileResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "get_file",
            "Get the details of a file (name, type, size, width and height of an image, alternative text, labels, SHA-256). Your own files need \
             `files.upload`; anyone's need `files.manage`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = get.clone();
                async move {
                    Ok::<_, Error>(FileResponse::from(
                        service.get(&tenant, &principal, input.id).await?,
                    ))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "read_file",
            "Get a file with its content as base64, for files up to 1 MiB; download larger ones \
             with `GET /api/v1/files/{id}/content`. With `variant`, the content is that thumbnail of an image (sizes: \
             `files.list_file_variants`), whatever the size of the file. Same access as `get_file`. A file not cleared by the virus scan \
             answers `files.scan_pending`, `files.infected` or `files.scan_failed`.",
            move |tenant: TenantContext, principal: Principal, input: ReadFileInput| {
                let service = read.clone();
                async move {
                    // `head`: kiểm quyền, kết quả quét và biết cỡ của thứ sẽ gửi (file hay ảnh thu nhỏ) TRƯỚC khi mở nội
                    // dung ở nơi lưu.
                    let check = crate::range::RangeRequest { head: true, ..Default::default() };
                    let unknown = || Error::internal("a download without a known version");
                    let prepared = service
                        .download(&tenant, &principal, input.id, input.variant, &check, |_| false)
                        .await?
                        .ok_or_else(unknown)?;
                    if prepared.served.size > MAX_TOOL_BYTES {
                        return Err(too_large_for_tool(input.id));
                    }
                    let download = service.open(&tenant, prepared).await?;
                    let content = download.content.ok_or_else(unknown)?;
                    let chunks: Vec<Bytes> = content.try_collect().await?;
                    let variant = input.variant.map(|size| ReadVariant {
                        size,
                        content_type: download.served.content_type,
                        bytes: download.served.size,
                    });
                    let content_base64 = STANDARD.encode(chunks.concat());
                    Ok(FileContent { file: download.file.into(), variant, content_base64 })
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        // Không `.idempotent()`: mỗi lần gọi tạo thêm một file và tính vào hạn mức, nên gọi lại không an toàn.
        Tool::new(
            "upload_file",
            "Add a small file (up to 512 KiB) in one call: give its name, media type and content as base64. Checked, \
             scanned and counted against the quota exactly like an upload started with `files.start_upload`; \
             larger files need `files.start_upload`. Answers like `files.complete_upload`: `status` `completed` \
             with the `file` (a server set to cut uploads into small parts answers `completing`: poll \
             `files.get_upload`). Needs `files.upload`.",
            move |tenant: TenantContext, principal: Principal, input: UploadFileInput| {
                let service = upload.clone();
                async move {
                    let content = decode_content(&input.content_base64)?;
                    let start = crate::uploads::StartUpload {
                        name: input.name,
                        content_type: input.content_type,
                        size: content.len() as u64,
                        sha256: input.sha256,
                    };
                    let state = service.upload_inline(&tenant, &principal, start, content).await?;
                    Ok::<_, Error>(crate::uploads::http::UploadResponse::from(state))
                }
            },
        )
        .requires(FILES_UPLOAD),
        Tool::new(
            "get_download_url",
            "Get an address to download a file (or, with `variant`, one of its thumbnails) without signing in, \
             valid for a few minutes: for files of any size, and straight from S3-compatible storage when files \
             are kept there. An image comes without its metadata (location, camera), through this API. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: DownloadUrlInput| {
                let service = link.clone();
                async move {
                    let link =
                        service.download_url(&tenant, &principal, input.id, input.variant).await?;
                    Ok::<_, Error>(crate::http::DownloadUrlResponse {
                        url: link.url,
                        expires_at: link.expires_at,
                    })
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only()
        // Địa chỉ mang quyền tải: không cache.
        .returns_secret(),
        Tool::new(
            "rename_file",
            "Rename a file (the content and its type do not change). The name is cleaned like at upload and \
             becomes the name in `Content-Disposition` on download. Send the `version` you read so that you do not \
             overwrite a rename someone else made since (`precondition_failed`). Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: RenameFileInput| {
                let service = rename.clone();
                async move {
                    // Cùng kiểm phiên bản như `If-Match` của REST (`version` thiếu = không kiểm), cùng lỗi 412.
                    let expected = autoxide_kernel::version::expected(input.version.as_deref())?;
                    let file = service
                        .rename(&tenant, &principal, input.id, &input.name, expected)
                        .await?;
                    Ok::<_, Error>(FileResponse::from(file))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "update_file",
            "Change the name or the alternative text of a file; what you leave out stays. Send the `version` you read so \
             that you do not overwrite a change someone else made since (`precondition_failed`). Labels: \
             `files.change_file_labels`. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateFileInput| {
                let service = update.clone();
                async move {
                    let expected = autoxide_kernel::version::expected(input.version.as_deref())?;
                    let changes =
                        crate::edit::FileChanges { name: input.name, alt_text: input.alt_text };
                    let file =
                        service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(FileResponse::from(file))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "delete_file",
            "Move a file to the trash; restore it with `restore_file` until the daily purge deletes it for good \
             (30 days by default). Refused with `files.file_kept` while a record must keep the file. Same access as \
             `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = delete.clone();
                async move {
                    service.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
    ]
    .into_iter()
    .chain(crate::trash::tools(service))
    .chain(crate::scan::http::tools(service))
    .chain(crate::uploads::tools::all(service))
    .chain(crate::share::http::tools(service))
    .chain(crate::public::http::tools(service))
    .chain(crate::variants::http::tools(service))
    .chain(crate::labels::http::tools(service))
    .chain(crate::usages::http::tools(service))
    .chain(crate::bulk::http::tools(service))
    .collect()
}

/// Nội dung của `upload_file`: base64 hợp lệ, từ 1 byte tới trần của tool (kiểm độ dài chuỗi trước khi giải mã).
fn decode_content(encoded: &str) -> Result<Bytes, Error> {
    let invalid = |code: &'static str| {
        let field = match code {
            "empty" => autoxide_kernel::error::FieldError::new(
                "content_base64",
                "empty",
                "must not be empty",
            ),
            _ => autoxide_kernel::error::FieldError::new(
                "content_base64",
                "base64",
                "must be valid base64",
            ),
        };
        Error::validation(vec![field])
    };
    let too_large = || {
        Error::new(
            ErrorKind::PayloadTooLarge,
            "files.upload_too_large_for_tool",
            "The content is larger than {max} bytes, the most a tool takes. Upload it with \
             `files.start_upload`.",
        )
        .with_param("max", MAX_UPLOAD_TOOL_BYTES)
    };
    let max_encoded = usize::try_from(MAX_UPLOAD_TOOL_BYTES.div_ceil(3) * 4).unwrap_or(usize::MAX);
    if encoded.len() > max_encoded {
        return Err(too_large());
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid("base64"))?;
    if bytes.is_empty() {
        return Err(invalid("empty"));
    }
    if bytes.len() as u64 > MAX_UPLOAD_TOOL_BYTES {
        return Err(too_large());
    }
    Ok(Bytes::from(bytes))
}

fn too_large_for_tool(id: Uuid) -> Error {
    Error::new(
        ErrorKind::PayloadTooLarge,
        "files.too_large_for_tool",
        "This file is larger than {max} bytes, the most a tool returns. Download it with \
         `GET /api/v1/files/{id}/content`.",
    )
    .with_param("max", MAX_TOOL_BYTES)
    .with_param("id", id)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::Principal;
    use autoxide_testkit::TestDatabase;
    use serde_json::json;

    use super::*;
    use crate::testing::{no_limits, service};

    #[tokio::test]
    async fn tai_len_doc_va_xoa_file_qua_tool() {
        TestDatabase::run(async |test| {
            let (files, database) = service(test, no_limits()).await;
            let tools = all(&files);
            let tool = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
            let tenant = TenantContext::default_on(database);
            let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
            let bob = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);

            let file =
                crate::testing::upload(&files, &tenant, &ada, "a.txt", "text/plain", b"hello")
                    .await;
            let id = json!(file.id);

            let read = tool("read_file")
                .call(tenant.clone(), ada.clone(), json!({"id": id}))
                .await
                .unwrap();
            assert_eq!(read["content_base64"], "aGVsbG8=");
            assert_eq!(read["sha256"], file.sha256.as_str());
            let page =
                tool("list_files").call(tenant.clone(), ada.clone(), json!({})).await.unwrap();
            assert_eq!(page["data"][0]["id"], id);
            // File của người khác: như không có, giống REST.
            let theirs =
                tool("get_file").call(tenant.clone(), bob, json!({"id": id})).await.unwrap_err();
            assert_eq!(theirs.code(), "files.file_not_found");

            tool("delete_file").call(tenant.clone(), ada.clone(), json!({"id": id})).await.unwrap();
            let gone =
                tool("read_file").call(tenant.clone(), ada, json!({"id": id})).await.unwrap_err();
            assert_eq!(gone.code(), "files.file_not_found");
        })
        .await
        .unwrap();
    }

    /// `rename_file` kiểm phiên bản như `If-Match` của REST: bản cũ thì `precondition_failed` kèm bản hiện tại.
    #[tokio::test]
    async fn rename_file_kiem_phien_ban() {
        TestDatabase::run(async |test| {
            let (files, database) = service(test, no_limits()).await;
            let tools = all(&files);
            let tool = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
            let tenant = TenantContext::default_on(database);
            let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
            let file =
                crate::testing::upload(&files, &tenant, &ada, "a.txt", "text/plain", b"hello")
                    .await;
            let read = tool("get_file").call(tenant.clone(), ada.clone(), json!({"id": file.id}));
            let old = read.await.unwrap()["version"].clone();
            let rename = |name: &str, version: serde_json::Value| {
                let mut input = json!({"id": file.id, "name": name});
                if !version.is_null() {
                    input["version"] = version;
                }
                tool("rename_file").call(tenant.clone(), ada.clone(), input)
            };
            let first = rename("b.txt", old.clone()).await.unwrap();
            assert_eq!(first["name"], "b.txt");
            assert_ne!(first["version"], old);
            let stale = rename("c.txt", old).await.unwrap_err();
            assert_eq!(stale.code(), "precondition_failed");
            assert_eq!(stale.current().unwrap().0["name"], "b.txt");
            assert_eq!(rename("d.txt", first["version"].clone()).await.unwrap()["name"], "d.txt");
            assert_eq!(rename("e.txt", json!("*")).await.unwrap()["name"], "e.txt");
            assert_eq!(rename("f.txt", json!(null)).await.unwrap()["name"], "f.txt");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn file_lon_thi_tool_bao_dung_rest() {
        TestDatabase::run(async |test| {
            let limits =
                crate::config::Limits { max_bytes: 4 * MAX_TOOL_BYTES, allowed_types: None };
            let (files, database) = service(test, limits).await;
            let tenant = TenantContext::default_on(database);
            let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
            let big = vec![b'x'; usize::try_from(MAX_TOOL_BYTES).unwrap() + 1];
            let file = crate::testing::upload(
                &files,
                &tenant,
                &ada,
                "big.bin",
                "application/octet-stream",
                &big,
            )
            .await;
            let tools = all(&files);
            let read = tools.iter().find(|tool| tool.name() == "read_file").unwrap();
            let error = read.call(tenant, ada, json!({"id": file.id})).await.unwrap_err();
            assert_eq!(error.code(), "files.too_large_for_tool");
            assert!(error.to_string().contains(&format!("/api/v1/files/{}/content", file.id)));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn upload_file_tao_file_nhu_luong_rest() {
        TestDatabase::run(async |test| {
            let (files, database) = service(test, no_limits()).await;
            let tools = all(&files);
            let tool = |name: &str| tools.iter().find(|tool| tool.name() == name).unwrap();
            let tenant = TenantContext::default_on(database);
            let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
            let args = json!({"name": "a.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
            let done = tool("upload_file").call(tenant.clone(), ada.clone(), args).await.unwrap();
            assert_eq!(done["status"], "completed", "{done}");
            assert_eq!(done["file"]["name"], "a.txt");
            assert_eq!(done["file"]["size"], 5);
            let read = tool("read_file")
                .call(tenant.clone(), ada.clone(), json!({"id": done["file"]["id"]}))
                .await
                .unwrap();
            assert_eq!(read["content_base64"], "aGVsbG8=");

            // Cùng kiểm tra như REST: loại sai nhóm, base64 hỏng, rỗng, sha256 sai.
            let bad = |extra: serde_json::Value| {
                let mut args = json!({"name": "b.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
                args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                tool("upload_file").call(tenant.clone(), ada.clone(), args)
            };
            assert_eq!(bad(json!({"content_base64": "!!"})).await.unwrap_err().code(), "validation_failed");
            assert_eq!(bad(json!({"content_base64": ""})).await.unwrap_err().code(), "validation_failed");
            assert_eq!(bad(json!({"name": "a/b"})).await.unwrap_err().code(), "validation_failed");
            assert_eq!(bad(json!({"sha256": "zz"})).await.unwrap_err().code(), "validation_failed");
            let wrong = "0".repeat(64);
            assert!(bad(json!({"sha256": wrong})).await.is_err());
            // Không có `files.upload`: bị từ chối.
            let nobody = Principal::new(Uuid::now_v7(), Vec::<String>::new());
            let args = json!({"name": "c.txt", "content_type": "text/plain", "content_base64": "aGVsbG8="});
            let denied = tool("upload_file").call(tenant, nobody, args).await.unwrap_err();
            assert_eq!(denied.code(), "permission_denied");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn upload_file_qua_tran_cua_tool_thi_tu_choi() {
        TestDatabase::run(async |test| {
            let limits =
                crate::config::Limits { max_bytes: 4 * MAX_UPLOAD_TOOL_BYTES, allowed_types: None };
            let (files, database) = service(test, limits).await;
            let tools = all(&files);
            let tool = tools.iter().find(|tool| tool.name() == "upload_file").unwrap();
            let tenant = TenantContext::default_on(database);
            let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
            let big = STANDARD.encode(vec![b'x'; usize::try_from(MAX_UPLOAD_TOOL_BYTES).unwrap() + 1]);
            let args = json!({"name": "big.bin", "content_type": "application/octet-stream", "content_base64": big});
            let error = tool.call(tenant.clone(), ada.clone(), args).await.unwrap_err();
            assert_eq!(error.code(), "files.upload_too_large_for_tool");
            // Đúng trần thì nhận.
            let edge = STANDARD.encode(vec![b'x'; usize::try_from(MAX_UPLOAD_TOOL_BYTES).unwrap()]);
            let args = json!({"name": "edge.bin", "content_type": "application/octet-stream", "content_base64": edge});
            let done = tool.call(tenant, ada, args).await.unwrap();
            assert_eq!(done["status"], "completed", "{done}");
        })
        .await
        .unwrap();
    }
}
