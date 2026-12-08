//! Test mức service của module `content`. Gate chạy trên cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entries::{EntryFields, EntryFilter, Kind, NewEntry, ParentFilter};
use crate::testing::{config, editor, service, user};

pub(crate) fn fields(title: &str) -> EntryFields {
    EntryFields { title: Some(title.to_owned()), ..Default::default() }
}

pub(crate) fn post(title: &str) -> NewEntry {
    NewEntry {
        kind: Kind::Post,
        type_id: None,
        locale: None,
        parent_id: None,
        org_id: None,
        fields: fields(title),
    }
}

pub(crate) fn page(title: &str, parent: Option<Uuid>) -> NewEntry {
    NewEntry {
        kind: Kind::Page,
        type_id: None,
        locale: None,
        parent_id: parent,
        org_id: None,
        fields: fields(title),
    }
}

pub(crate) fn paragraph(text: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
}

pub(crate) async fn count(database: &Database, sql: &str) -> i64 {
    let rows: Vec<(i64,)> =
        autoxide_testkit::all_tenants(database).read().sql(sql).all().await.unwrap();
    rows[0].0
}

/// Bản công khai của mục `id` (đọc thẳng bảng của khách `tenant`).
pub(crate) async fn published_of(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    id: Uuid,
) -> Option<crate::publishing::Published> {
    use crate::publishing::Published;
    let db = tenant.db();
    let read = db.read();
    read.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await.unwrap()
}

pub(crate) async fn events(database: &Database) -> Vec<String> {
    let sql = "SELECT name FROM content_events ORDER BY id";
    let rows: Vec<(String,)> =
        autoxide_testkit::all_tenants(database).read().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

mod agent;
mod ai_requester;
mod banners;
mod bao_mat;
mod cross_tenant;
mod dormant;
mod entries;
mod forget_order;
mod history;
mod library;
mod lock_order;
mod privacy;
mod public;
mod publishing;
mod ra_soat;
mod ra_soat_logic;
mod ra_soat_vong2;
mod schedule_requester;
mod search;
mod seo;
mod templates;
mod tenancy;
mod translation;
mod translation_recovery;
mod translation_requester;
mod word_index;
