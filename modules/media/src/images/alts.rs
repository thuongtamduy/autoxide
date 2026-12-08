//! `alt` theo ngôn ngữ: bảng `media_alt_translations`, một dòng cho mỗi (item, ngôn ngữ).
//! `media_item.alt` giữ nguyên nghĩa là bản của ngôn ngữ mặc định; đọc theo một ngôn ngữ thì lấy
//! bản dịch nếu có, không thì lùi về bản mặc định.
//!
//! Đặt / xoá bản dịch là một thay đổi của item: cùng `If-Match`, cùng event `media.item_updated`
//! (ảnh chụp trước / sau kèm `alts`), `updated_at` của item đổi nên `ETag` đổi theo.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::alt_translation::Model as AltRow;
use crate::events::{self, ItemSnapshot};
use crate::permissions::{MEDIA_READ, MEDIA_WRITE};
use crate::service::{
    ALT_MAX_LENGTH, Item, MediaService, in_trash, item_not_found, item_target, now, snapshot,
};

/// Bản dịch `alt` của các item `ids`: item → (ngôn ngữ → alt). Một câu query.
pub(crate) async fn alts_of<H: Queries>(
    db: &H,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, BTreeMap<String, String>>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut found: HashMap<Uuid, BTreeMap<String, String>> = HashMap::new();
    if ids.is_empty() {
        return Ok(found);
    }
    let rows = db.find::<AltRow>().filter(AltRow::MEDIA_ID.is_in(ids.to_vec())).all().await?;
    for row in rows {
        found.entry(row.media_id).or_default().insert(row.locale, row.alt);
    }
    Ok(found)
}

/// `alt` bằng ngôn ngữ `locale` của các item `ids` (chỉ item có bản dịch). Một câu query.
pub(crate) async fn alts_in<H: Queries>(
    db: &H,
    ids: &[Uuid],
    locale: &str,
) -> Result<HashMap<Uuid, String>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(db
        .find::<AltRow>()
        .filter(AltRow::MEDIA_ID.is_in(ids.to_vec()))
        .filter(AltRow::LOCALE.eq(locale.to_owned()))
        .all()
        .await?
        .into_iter()
        .map(|row| (row.media_id, row.alt))
        .collect())
}

/// Ngôn ngữ không nằm trong ngôn ngữ dịch `alt` của khách (`media.alt_locales`, thiếu thì
/// `AUTOXIDE_MEDIA_ALT_LOCALES`).
fn unsupported_locale(locales: &[String]) -> Error {
    Error::new(
        ErrorKind::Validation,
        "media.unsupported_locale",
        "Text alternatives can be translated only into these languages: {locales} (the tenant's \
         `media.alt_locales` setting, otherwise the server's AUTOXIDE_MEDIA_ALT_LOCALES).",
    )
    .with_param("locales", locales.join(", "))
}

impl MediaService {
    /// Ngôn ngữ `raw` đúng cách viết khách `tenant` đã khai (không phân biệt hoa thường), hay lỗi.
    pub(crate) async fn alt_locale(
        &self,
        tenant: &TenantContext,
        raw: &str,
    ) -> Result<String, Error> {
        let locales = self.alt_locales(tenant).await?;
        let found = locales.iter().find(|known| known.eq_ignore_ascii_case(raw.trim())).cloned();
        found.ok_or_else(|| unsupported_locale(&locales))
    }

    /// Đặt (`Some`) hay xoá (`None`) `alt` bằng ngôn ngữ `locale` của item `id`. Cần
    /// `media.write`; item trong thùng rác thì phải khôi phục trước. `expected`: phiên bản người
    /// gọi đã đọc (`If-Match`). Xoá bản dịch không có thì không đổi gì.
    pub(crate) async fn set_alt(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
        alt: Option<&str>,
        expected: Option<Timestamp>,
    ) -> Result<Item, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let locale = self.alt_locale(tenant, locale).await?;
        let alt = alt.map(str::trim);
        if alt.is_some_and(|alt| alt.chars().count() > ALT_MAX_LENGTH) {
            return Err(Error::validation(vec![
                FieldError::new(
                    "alt",
                    "length",
                    "must be at most {alt_max_length} characters long",
                )
                .with_param("alt_max_length", ALT_MAX_LENGTH),
            ]));
        }

        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        // Kiểm theo item, không chỉ "có `media.write` ở đâu đó": ngoài phạm vi đọc → 404 như không có; đọc được mà
        // không ghi được → 403 (`org_out_of_scope` / `org_frozen`).
        let target = item_target(tenant, &before);
        principal.require_at(&transaction, &MEDIA_READ, target).await.map_err(|error| {
            if error.code() == "org_out_of_scope" { item_not_found(id) } else { error }
        })?;
        principal.require_write_at(&transaction, &MEDIA_WRITE, target).await?;
        if before.trashed_at.is_some() {
            return Err(in_trash(id));
        }
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let alts_before = alts_of(&transaction, &[id]).await?.remove(&id).unwrap_or_default();
        let mut alts_after = alts_before.clone();
        match alt {
            Some(alt) => {
                alts_after.insert(locale.clone(), alt.to_owned());
            }
            None => {
                alts_after.remove(&locale);
            }
        }
        if alts_after == alts_before {
            transaction.rollback().await?;
            return Ok(before);
        }

        // Đổi `updated_at` có điều kiện phiên bản ngay trong câu `UPDATE`: hai lệnh cùng
        // lúc thì một bên nhận 412.
        let now = now();
        let changed = transaction
            .update::<Item>()
            .set(Item::UPDATED_AT, now)
            .filter(Item::ID.eq(id))
            .filter(Item::TRASHED_AT.is_null())
            .filter(Item::UPDATED_AT.eq(before.updated_at))
            .returning()
            .await?;
        // Không dòng nào đổi (như `RecordNotUpdated` cũ): báo vì sao.
        let Some(after) = changed.into_iter().next() else {
            return Err(self.why_not_changed(tenant, id, &transaction).await);
        };
        match alt {
            Some(alt) => {
                let row = AltRow {
                    tenant_id: TenantKey::new(tenant.id()),
                    media_id: id,
                    locale: locale.clone(),
                    alt: alt.to_owned(),
                    updated_at: now,
                };
                transaction
                    .insert(row)
                    .on_conflict_update(
                        [AltRow::TENANT_ID.key(), AltRow::MEDIA_ID.key(), AltRow::LOCALE.key()],
                        [AltRow::ALT.updated(), AltRow::UPDATED_AT.updated()],
                    )
                    .exec()
                    .await?;
            }
            None => {
                transaction
                    .delete::<AltRow>()
                    .filter(AltRow::MEDIA_ID.eq(id))
                    .filter(AltRow::LOCALE.eq(locale.clone()))
                    .exec()
                    .await?;
            }
        }
        let event = events::ItemUpdated(Change::updated(
            ItemSnapshot { alts: Some(alts_before), ..snapshot(&before) },
            ItemSnapshot { alts: Some(alts_after), ..snapshot(&after) },
        ));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::item_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(media_item_id = %id, locale = %locale, removed = alt.is_none(), "media alt translation changed");
        Ok(after)
    }
}

/// Xoá mọi bản dịch của item `id` (khi xoá hẳn item), trong transaction của lệnh xoá.
pub(crate) async fn delete_alts(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction.delete::<AltRow>().filter(AltRow::MEDIA_ID.eq(id)).exec().await?;
    Ok(())
}
