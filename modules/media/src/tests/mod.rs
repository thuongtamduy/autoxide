//! Test mức service của module `media` (gate chạy trên cả SQLite và Postgres); đồ dùng chung ở
//! đây, test theo tính năng:
//!
//! - `items.rs`: tải lên, thay nội dung, sửa, danh sách, thùng rác, quyền tải, dữ liệu cá nhân.
//! - `folders.rs`, `tags.rs`: thư mục lồng nhau, nhãn.
//! - `images.rs`: ảnh thu nhỏ; `alt.rs`: gợi ý alt bằng AI; `alts.rs`: alt theo ngôn ngữ.

mod alt;
mod alts;
// Bản AVIF chỉ có khi build với feature `avif`; gate chạy riêng các test này với feature đó.
#[cfg(feature = "avif")]
mod avif;
#[cfg(feature = "avif")]
mod avif_http;
mod cross_tenant;
mod direct;
mod dormant;
mod folders;
mod images;
mod items;
mod own_depth;
mod ra_soat_vong2;
mod tags;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::TestDatabase;
use futures_util::TryStreamExt as _;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Media, MediaVisibility};
use crate::library::folders::{FolderChanges, FolderSort};
use crate::library::sniff::samples;
use crate::library::upload::NewUpload;
use crate::service::{FolderFilter, Item, ItemChanges, ItemFilter, ItemSort, Visibility};
use crate::testing::{body, editor, limits, service, user};

fn upload(name: &str, content_type: &str) -> NewUpload {
    NewUpload {
        org_id: None,
        name: name.to_owned(),
        folder_id: None,
        content_type: Some(content_type.to_owned()),
        tags: Vec::new(),
    }
}

async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM media_events ORDER BY id";
    let all = autoxide_testkit::all_tenants(database);
    let rows: Vec<(String,)> = all.read().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

/// Số job `media.make_variants` chưa xong trong hàng đợi của module.
pub(crate) async fn queued_variant_jobs(database: &Database) -> i64 {
    let sql = "SELECT COUNT(*) AS n FROM media_jobs WHERE kind = 'media.make_variants' \
               AND completed_at IS NULL";
    let all = autoxide_testkit::all_tenants(database);
    let rows: Vec<(i64,)> = all.read().sql(sql).all().await.unwrap();
    rows[0].0
}

/// Đánh dấu mọi job làm ảnh thu nhỏ là đã xong (như worker vừa chạy xong).
pub(crate) async fn finish_variant_jobs(database: &Database) {
    let all = autoxide_testkit::all_tenants(database);
    let tx = all.begin_write().await.unwrap();
    tx.sql("UPDATE media_jobs SET completed_at = run_at WHERE kind = 'media.make_variants'")
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Xoá mọi bản WebP (như ảnh làm trước khi có WebP); trả số dòng đã xoá.
pub(crate) async fn delete_webp_copies(database: &Database) -> u64 {
    let all = autoxide_testkit::all_tenants(database);
    let transaction = all.begin_write().await.unwrap();
    let sql = "DELETE FROM media_variant WHERE content_type = 'image/webp'";
    let deleted = transaction.sql(sql).execute().await.unwrap();
    transaction.commit().await.unwrap();
    deleted
}

async fn content(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    service: &crate::service::MediaService,
    item: &Item,
) -> Vec<u8> {
    let stored = service.read(tenant, item, None).await.unwrap();
    let chunks: Vec<bytes::Bytes> = stored.content.try_collect().await.unwrap();
    chunks.concat()
}

fn page(limit: u32) -> PageRequest {
    PageRequest::first(limit, Order::Asc)
}
