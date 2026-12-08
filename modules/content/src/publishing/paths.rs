//! Đường dẫn công khai và cây trang.
//!
//! - Đường dẫn do máy chủ tính: trang = đường dẫn công khai của trang cha + `/` + slug (trang
//!   gốc: `/` + slug); bài = `/<tiền tố>/` + slug. Không có tên miền hay tiền tố ngôn ngữ.
//! - Mọi thay đổi cây / đường dẫn của một ngôn ngữ (đăng, gỡ, chuyển, xoá) bắt đầu
//!   transaction bằng việc khoá dòng của ngôn ngữ đó trong `content_tree_locks`
//!   (`rows::lock_one`; cột `version` không còn dùng): các thay đổi chạy lần lượt —
//!   hai lệnh chuyển chéo nhau không cùng qua được bước kiểm vòng lặp; SQLite vốn chỉ có một
//!   người ghi. Mỗi khách một bộ dòng khoá (bước 33): khách này không chờ khách kia.
//! - Thứ tự khoá trong một transaction ghi của module (Postgres; tránh deadlock): khoá cây (`lock_tree`, mỗi
//!   transaction một ngôn ngữ) → khoá nút của luật ghi (`require_write_in`: gốc rồi nút, khoá chia sẻ) → dòng mục.
//!   Lệnh khoá dòng mục mà không khoá cây (gắn term / tác giả) kiểm nút trước khi khoá dòng.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::content_type::ContentTypeRow;
use crate::entity::redirect::RedirectRow;
use crate::entity::tree_lock::TreeLockRow;
use crate::entries::{Entry, Kind};
use crate::publishing::Published;

/// Khoá cây của ngôn ngữ `locale` tới hết `transaction`.
pub(crate) async fn lock_tree(
    transaction: &TenantTx,
    tenant: &TenantContext,
    locale: &str,
) -> Result<(), Error> {
    // Dòng khoá của (khách, ngôn ngữ) tạo khi cần lần đầu (khách mới không phải gieo trước).
    transaction
        .insert(TreeLockRow {
            tenant_id: tenant.id().into(),
            locale: locale.to_owned(),
            version: 0,
        })
        .on_conflict_do_nothing([TreeLockRow::TENANT_ID.key(), TreeLockRow::LOCALE.key()])
        .exec()
        .await?;
    transaction
        .find::<TreeLockRow>()
        .for_update()
        .filter(TreeLockRow::LOCALE.eq(locale.to_owned()))
        .one()
        .await?;
    Ok(())
}

/// Đường dẫn công khai của `entry` (bản nháp hiện tại) — trang cha phải đang công khai.
/// `Err(None)` khi trang cha chưa công khai.
pub(crate) async fn path_of(
    connection: &impl Handle<Access = InTenant>,
    entry: &Entry,
    post_prefix: &str,
) -> Result<Result<String, ()>, Error> {
    if entry.kind == Kind::Post.as_str() {
        return Ok(Ok(format!("/{post_prefix}/{}", entry.slug)));
    }
    if entry.kind == Kind::Custom.as_str() {
        // Mục của loại tự định nghĩa: loại có trang → `/<tiền tố>/<slug>`; loại không có
        // trang → đường dẫn nội bộ không bắt đầu bằng `/`, nên `GET /public/resolve` (luôn nhận
        // đường dẫn `/…`) không bao giờ trả nó, mà khoá duy nhất của đường dẫn vẫn đúng.
        let found = match entry.type_id {
            Some(id) => {
                connection.find::<ContentTypeRow>().filter(ContentTypeRow::ID.eq(id)).one().await?
            }
            None => None,
        };
        return Ok(match found {
            Some(row) if row.routable => {
                Ok(format!("/{}/{}", row.path_prefix.unwrap_or_default(), entry.slug))
            }
            Some(row) => Ok(format!("~{}/{}", row.key, entry.slug)),
            None => Err(()),
        });
    }
    let Some(parent) = entry.parent_id else {
        return Ok(Ok(format!("/{}", entry.slug)));
    };
    let found = connection
        .find::<Published>()
        .filter(Published::ENTRY_ID.eq(parent))
        .select((Published::PATH,))
        .all()
        .await?
        .into_iter()
        .next();
    Ok(match found {
        Some((path,)) => Ok(format!("{path}/{}", entry.slug)),
        None => Err(()),
    })
}

/// Bản công khai của mọi trang con, cháu… (đang công khai) của trang `id`.
pub(crate) async fn published_descendants(
    connection: &impl Handle<Access = InTenant>,
    id: Uuid,
) -> Result<Vec<Published>, Error> {
    let mut found = Vec::new();
    let mut current = vec![id];
    for _ in 0..=crate::entries::MAX_TREE_DEPTH {
        if current.is_empty() {
            break;
        }
        let children = connection
            .find::<Published>()
            .filter(Published::PARENT_ID.is_in(current.iter().copied().map(Some)))
            .all()
            .await?;
        current = children.iter().map(|child| child.entry_id).collect();
        found.extend(children);
    }
    Ok(found)
}

/// Một đường dẫn công khai đổi: (mục, đường dẫn cũ, đường dẫn mới).
pub(crate) type Moved = (Uuid, String, String);

/// Đổi đường dẫn công khai của các trang con khi đường dẫn của cha đổi từ `old` sang `new`;
/// trả danh sách thay đổi (để ghi chuyển hướng và event).
pub(crate) async fn repath_descendants(
    transaction: &TenantTx,
    id: Uuid,
    old: &str,
    new: &str,
    at: Timestamp,
) -> Result<Vec<Moved>, Error> {
    let mut moved = Vec::new();
    for child in published_descendants(transaction, id).await? {
        let Some(rest) = child.path.strip_prefix(old) else { continue };
        let path = format!("{new}{rest}");
        // Đường dẫn mới của trang con có thể trùng một bản công khai khác (vd bài viết ở
        // `/blog/x`): báo `content.path_taken` như với chính trang được đổi, không để câu
        // `UPDATE` vấp unique rồi thành lỗi 500.
        if path_used(transaction, child.org_id, &child.locale, &path, child.entry_id).await? {
            return Err(crate::publishing::path_taken(&path));
        }
        transaction
            .update::<Published>()
            .set(Published::PATH, path.clone())
            .set(Published::UPDATED_AT, at)
            .filter(Published::ENTRY_ID.eq(child.entry_id))
            .exec()
            .await?;
        moved.push((child.entry_id, child.path, path));
    }
    Ok(moved)
}

/// Đường dẫn `path` (ngôn ngữ `locale`) đã có bản công khai nào khác `except` dùng chưa.
pub(crate) async fn path_used(
    connection: &impl Handle<Access = InTenant>,
    org: Option<Uuid>,
    locale: &str,
    path: &str,
    except: Uuid,
) -> Result<bool, Error> {
    // Mỗi website một bộ đường dẫn: chỉ bài cùng nút chiếm chỗ. `None`: mọi nút (một
    // chuyển hướng áp cho mọi website).
    let mut select = connection.find::<Published>();
    if let Some(org) = org {
        select = select.filter(Published::ORG_ID.eq(Some(org)));
    }
    select
        .filter(Published::LOCALE.eq(locale.to_owned()))
        .filter(Published::PATH.eq(path.to_owned()))
        .filter(Published::ENTRY_ID.ne(except))
        .exists()
        .await
}

/// Nút sở hữu chuyển hướng của mục ở nút `org` (`None`: nút gốc của khách).
pub(crate) fn redirect_org(tenant: &TenantContext, org: Option<Uuid>) -> Uuid {
    org.unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid())
}

/// Ở `path` (ngôn ngữ `locale`) có chuyển hướng làm tay (`manual`) không — của website nào cũng tính: bản
/// công khai ở một nút che chuyển hướng ở website của nút đó, của nút cấp trên lẫn nút cấp dưới.
pub(crate) async fn manual_redirect_at(
    connection: &impl Handle<Access = InTenant>,
    locale: &str,
    path: &str,
) -> Result<bool, Error> {
    connection
        .find::<RedirectRow>()
        .filter(RedirectRow::LOCALE.eq(locale.to_owned()))
        .filter(RedirectRow::FROM_PATH.eq(path.to_owned()))
        .filter(RedirectRow::SOURCE.eq("manual".to_owned()))
        .exists()
        .await
}

/// Ghi chuyển hướng 301 tự động từ đường dẫn cũ tới mục (theo ID) cho mỗi thay đổi trong
/// `moved`, ở website của chính mục đó; bỏ chuyển hướng tự động / "đã gỡ" đang chiếm đường dẫn mới.
pub(crate) async fn redirect_moved(
    transaction: &TenantTx,
    tenant: &TenantContext,
    locale: &str,
    moved: &[Moved],
    by: Option<Uuid>,
    at: Timestamp,
) -> Result<(), Error> {
    if moved.is_empty() {
        return Ok(());
    }
    // Trang con có thể ở nút cấp dưới của trang được chuyển: nút của từng mục, một câu truy vấn.
    let orgs: HashMap<Uuid, Option<Uuid>> = transaction
        .find::<Published>()
        .filter(Published::ENTRY_ID.is_in(moved.iter().map(|(id, _, _)| *id)))
        .select((Published::ENTRY_ID, Published::ORG_ID))
        .all()
        .await?
        .into_iter()
        .collect();
    for (entry_id, old, new) in moved {
        let org = redirect_org(tenant, orgs.get(entry_id).copied().flatten());
        clear_automatic(transaction, org, locale, new).await?;
        let row = Generated {
            org,
            locale,
            from: old,
            to_entry: Some(*entry_id),
            status: 301,
            source: "auto",
            by,
            at,
        };
        put_redirect(transaction, tenant, row).await?;
    }
    Ok(())
}

/// Bỏ chuyển hướng tự động hay "đã gỡ" ở `path` của website nút `org` (chuyển hướng làm tay thì
/// giữ).
pub(crate) async fn clear_automatic(
    transaction: &TenantTx,
    org: Uuid,
    locale: &str,
    path: &str,
) -> Result<(), Error> {
    transaction
        .delete::<RedirectRow>()
        .filter(RedirectRow::ORG_ID.eq(Some(org)))
        .filter(RedirectRow::LOCALE.eq(locale.to_owned()))
        .filter(RedirectRow::FROM_PATH.eq(path.to_owned()))
        .filter(RedirectRow::SOURCE.is_in(["auto".to_owned(), "gone".to_owned()]))
        .exec()
        .await?;
    Ok(())
}

/// Một chuyển hướng máy chủ tự ghi (`auto`: 301 tới mục; `gone`: 410) ở website nút `org`.
pub(crate) struct Generated<'a> {
    pub org: Uuid,
    pub locale: &'a str,
    pub from: &'a str,
    pub to_entry: Option<Uuid>,
    pub status: i32,
    pub source: &'a str,
    pub by: Option<Uuid>,
    pub at: Timestamp,
}

/// Ghi (thay) chuyển hướng tự động ở `row.from` — chuyển hướng làm tay đang có thì giữ nguyên.
pub(crate) async fn put_redirect(
    transaction: &TenantTx,
    tenant: &TenantContext,
    row: Generated<'_>,
) -> Result<(), Error> {
    clear_automatic(transaction, row.org, row.locale, row.from).await?;
    transaction
        .insert(RedirectRow {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            org_id: Some(row.org),
            locale: row.locale.to_owned(),
            from_path: row.from.to_owned(),
            to_entry_id: row.to_entry,
            to_url: None,
            status_code: row.status,
            source: row.source.to_owned(),
            search_key: crate::publishing::redirects::search_key(row.from, None),
            created_by: row.by,
            created_at: row.at,
            updated_at: row.at,
        })
        .on_conflict_do_nothing([
            RedirectRow::TENANT_ID.key(),
            RedirectRow::ORG_ID.key(),
            RedirectRow::LOCALE.key(),
            RedirectRow::FROM_PATH.key(),
        ])
        .exec()
        .await?;
    Ok(())
}

/// Chuẩn hoá đường dẫn khách gửi: bắt đầu bằng `/`, không `/` ở cuối (trừ `/`), không phần
/// rỗng, `.` hay `..`. `None` nếu sai dạng.
pub(crate) fn normalize(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if !raw.starts_with('/')
        || raw.len() > 2048
        // `\` thành `/` trong trình duyệt: `/\evil.com` là địa chỉ ngoài site.
        || raw.chars().any(|c| c.is_control() || c == '?' || c == '#' || c == '\\')
    {
        return None;
    }
    let parts: Vec<&str> = raw.split('/').filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| *part == "." || *part == "..") {
        return None;
    }
    Some(format!("/{}", parts.join("/")))
}

/// `raw` là một đường dẫn trong site dùng được làm đích link (chuyển hướng, menu): hợp lệ theo
/// [`normalize`] và không bắt đầu bằng `//` — trình duyệt hiểu `//evil.com` là địa chỉ của site
/// khác (URL không có scheme), dù `normalize` gộp nó thành `/evil.com`. Cùng luật với link trong
/// thân bài (`body::safe_link`). (`/\` đã bị `normalize` từ chối.)
pub(crate) fn is_site_link(raw: &str) -> bool {
    !raw.trim().starts_with("//") && normalize(raw).is_some()
}

/// Đường dẫn công khai của các mục trong `ids` (mục không công khai thì không có mặt).
pub(crate) async fn paths(
    connection: &impl Handle<Access = InTenant>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(connection
        .find::<Published>()
        .filter(Published::ENTRY_ID.is_in(ids.iter().copied()))
        .select((Published::ENTRY_ID, Published::PATH))
        .all()
        .await?
        .into_iter()
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuan_hoa_duong_dan() {
        assert_eq!(normalize("/a/b/").as_deref(), Some("/a/b"));
        assert_eq!(normalize("/").as_deref(), Some("/"));
        assert_eq!(normalize("//a//b").as_deref(), Some("/a/b"));
        for bad in ["a/b", "/a/../b", "/a?x=1", "", "/\\evil.com", "/a\\b"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
    }

    #[test]
    fn link_trong_site_khong_nhan_dia_chi_khong_scheme() {
        assert!(is_site_link("/about/team"));
        assert!(is_site_link("/"));
        for bad in ["//evil.com", " //evil.com/x", "/\\evil.com", "\\\\evil.com", "evil.com"] {
            assert!(!is_site_link(bad), "{bad}");
        }
    }
}
