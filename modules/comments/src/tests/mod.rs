//! Test của service `comments` (không qua HTTP), chạy trên SQLite và Postgres qua
//! `TestDatabase::run`.
//!
//! - `posting.rs`: pipeline kiểm duyệt, chống spam hai pha, gửi lại cùng token, chế độ duyệt
//!   (khách / người dùng, email tự khai không vượt duyệt), XSS, thời hạn sửa, lệnh cấm hết hạn,
//!   trả lời đồng thời giữ số đếm, cursor của luồng.
//! - `moderation.rs`: báo cáo đồng thời giữ lại đúng một lần, duyệt / xoá hẳn và số đếm, mail
//!   báo trả lời, xuất / xoá theo email, tài khoản bị xoá, dọn theo thời hạn, event của module
//!   sở hữu đích, event không mang email hay chữ.
//! - `questions.rs`: hỏi đáp — nhãn tác giả, tài khoản đã xác thực, tìm đúng dấu xếp
//!   trước, số câu hỏi, câu hỏi chưa trả lời, event vòng đời của module sở hữu.
//! - `tenancy.rs`: hai khách cùng database (bước 33) — cùng đích, cùng tên không đụng nhau, không
//!   thấy bình luận của nhau, token trong link mail mang khách.

mod dormant;
mod moderation;
mod posting;
mod questions;
mod tenancy;

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::net::IpAddr;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

use crate::config::{CommentsConfig, Mode};
use crate::entity::{comment, target};
use crate::posting::{NewComment, Posted};
use crate::service::CommentsService;
use crate::service::Status;

pub(super) const KIND: &str = "content.entry";
pub(super) const POST: &str = "public-1";

pub(super) fn visitor(ip: &str) -> ClientInfo {
    ClientInfo::from_ip(ip.parse::<IpAddr>().unwrap())
}

pub(super) async fn token(service: &CommentsService, kind: &str) -> String {
    service
        .guard
        .issue(&service.databases.default_tenant(), &format!("comments:{kind}"))
        .await
        .unwrap()
        .token
}

/// Bình luận của khách `name` trên bài `POST`.
pub(super) fn guest(name: &str, body: &str) -> NewComment {
    NewComment {
        target_type: KIND.to_owned(),
        target_id: POST.to_owned(),
        body: body.to_owned(),
        author_name: Some(name.to_owned()),
        ..NewComment::default()
    }
}

/// Bình luận của người dùng đăng nhập trên bài `POST`.
pub(super) fn signed(body: &str) -> NewComment {
    NewComment {
        target_type: KIND.to_owned(),
        target_id: POST.to_owned(),
        body: body.to_owned(),
        ..NewComment::default()
    }
}

/// Gửi như khách, với token form mới.
pub(super) async fn as_guest(
    service: &CommentsService,
    client: &ClientInfo,
    mut input: NewComment,
) -> Result<Posted, Error> {
    input.form_token = Some(token(service, &input.target_type).await);
    service.post(&service.databases.default_tenant(), None, client, input).await
}

/// Người dùng có `comments.post` (và các permission khác) với tên hiển thị `name`.
pub(super) async fn member(
    service: &CommentsService,
    name: &str,
    permissions: &[&str],
) -> Principal {
    let mut all = vec!["post"];
    all.extend_from_slice(permissions);
    let principal = crate::testing::user(&all);
    service.set_profile(&service.databases.default_tenant(), &principal, name).await.unwrap();
    principal
}

/// Mọi bình luận hiện ngay (khách và người dùng).
pub(super) fn open_config() -> CommentsConfig {
    CommentsConfig { guest_mode: Mode::Post, user_mode: Mode::Post, ..crate::testing::config() }
}

/// (đang hiện, chờ duyệt) của đích. Kiểm luôn số câu hỏi (bình luận gốc) đã lưu khớp số đếm
/// lại từ bảng — mọi đường đổi trạng thái trong các test đều đi qua đây.
pub(super) async fn counts(database: &Database, id: &str) -> (i32, i32) {
    let all = autoxide_testkit::all_tenants(database);
    let read = all.read();
    let row = read
        .find::<target::Model>()
        .filter(target::Model::TENANT_ID.eq(TenantKey::new(DEFAULT_TENANT)))
        .filter(crate::posting::targets::target_key(KIND, id))
        .one()
        .await
        .unwrap()
        .unwrap();
    let roots = |status: Status| {
        read.find::<comment::Model>()
            .filter(comment::Model::TENANT_ID.eq(TenantKey::new(DEFAULT_TENANT)))
            .filter(comment::Model::TARGET_TYPE.eq(KIND.to_owned()))
            .filter(comment::Model::TARGET_ID.eq(id.to_owned()))
            .filter(comment::Model::DEPTH.eq(0))
            .filter(comment::Model::STATUS.eq(status.as_str().to_owned()))
            .count()
    };
    let stored = (row.published_thread_count, row.pending_thread_count);
    let counted = (roots(Status::Published).await.unwrap(), roots(Status::Pending).await.unwrap());
    assert_eq!(
        (i64::from(stored.0), i64::from(stored.1)),
        counted,
        "stored question counts drift from the table"
    );
    (row.published_count, row.pending_count)
}

/// Event vòng đời mà `content` khai (`Manifest::resource_events`), như kernel đưa cho `comments`.
pub(super) fn content_events() -> Vec<ResourceEvent> {
    vec![
        ResourceEvent::new("content.entry_archived", KIND, ResourceChange::Closed),
        ResourceEvent::new("content.entry_deleted", KIND, ResourceChange::Removed),
    ]
}

/// (tên, payload) của mọi event đã ghi, theo thứ tự.
pub(super) async fn events(database: &Database) -> Vec<(String, String)> {
    autoxide_testkit::all_tenants(database)
        .read()
        .sql("SELECT name, payload FROM comments_events ORDER BY id")
        .all::<(String, String)>()
        .await
        .unwrap()
}

pub(super) fn page(order: Order) -> PageRequest {
    PageRequest::first(50, order)
}

/// Ghi thẳng bình luận `row` đã sửa (test đặt trạng thái khó tạo qua API), kể cả `created_at` (đường ghi của module
/// không bao giờ đổi cột này).
pub(super) async fn save(tenant: &autoxide_kernel::tenancy::TenantContext, row: &comment::Model) {
    let transaction = tenant.db().begin_write().await.unwrap();
    crate::posting::authoring::save_comment(&transaction, row).await.unwrap();
    transaction
        .update::<comment::Model>()
        .set(comment::Model::CREATED_AT, row.created_at)
        .filter(comment::Model::ID.eq(row.id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}
