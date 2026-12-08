//! Bộ giao diện của website (bước 67): token màu, chữ, khoảng cách
//! theo nút của cây tổ chức, kế thừa (chuỗi đặt, cửa hàng ghi đè), kiểm tương phản WCAG AA (cảnh
//! báo, không chặn). Đọc / ghi cần `content.themes.manage` ở nút đó.

pub(crate) mod presets;
pub(crate) mod schedule;
pub(crate) mod tokens;
pub(crate) mod variants;

use std::collections::BTreeMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::Site;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entity::theme::ThemeRow;
use crate::events::{self, ThemeSnapshot, ThemeTokens};
use crate::permissions::CONTENT_THEMES;
use crate::service::{ContentService, now};
use tokens::ContrastWarning;

/// Bộ giao diện của một nút: phần ghi đè của chính nó và token hiệu lực sau khi kế thừa.
#[derive(Debug, Clone)]
pub(crate) struct ThemeView {
    pub org_id: Uuid,
    /// Phần ghi đè của chính nút (rỗng khi chưa đặt gì).
    pub tokens: BTreeMap<String, Value>,
    /// Token hiệu lực của website của nút: mặc định ⊕ gốc ⊕ … ⊕ nút.
    pub effective: BTreeMap<String, Value>,
    /// Cặp màu hiệu lực dưới mức tương phản AA.
    pub warnings: Vec<ContrastWarning>,
    /// Phiên bản của phần ghi đè (`ETag`); nút chưa có dòng nào: mốc 0.
    pub version: Timestamp,
}

fn stored(row: &ThemeRow) -> BTreeMap<String, Value> {
    serde_json::from_str(&row.tokens).unwrap_or_default()
}

/// Giao diện của một website ở một thời điểm: theme gốc ghép bản chủ đề đang chạy.
#[derive(Debug, Clone)]
pub(crate) struct SiteTheme {
    pub tokens: BTreeMap<String, Value>,
    pub effect: Option<String>,
    pub effect_intensity: Option<String>,
    pub variant: Option<variants::Variant>,
    pub next_change_at: Option<Timestamp>,
    pub warnings: Vec<ContrastWarning>,
}

impl ContentService {
    /// Giao diện hiệu lực của website `site` lúc `now`. `preview`: một bản chủ đề (kể cả nháp) được
    /// coi như đang bật — xem trước trước khi bật. Ba câu truy vấn, không quét lịch ngoài 7 ngày tới.
    pub(crate) async fn site_theme(
        &self,
        tenant: &TenantContext,
        site: &Site,
        now: Timestamp,
        preview: Option<&variants::Variant>,
    ) -> Result<SiteTheme, Error> {
        let (base, _) = self.effective_theme(tenant, site).await?;
        let mut candidates = self.active_variants(tenant, site, now).await?;
        if let Some(preview) = preview {
            candidates.retain(|row| row.id != preview.id);
            candidates.push(preview.clone());
        }
        let zone = self.site_zone(tenant, site.org()).await;
        let applied = variants::select(&candidates, now, &zone);
        let mut tokens = base;
        if let Some(variant) = &applied.variant {
            tokens.extend(variants::overrides_of(variant));
        }
        Ok(SiteTheme {
            warnings: tokens::contrast_warnings(&tokens),
            tokens,
            effect: applied.variant.as_ref().and_then(|row| row.effect.clone()),
            effect_intensity: applied.variant.as_ref().and_then(|row| row.effect_intensity.clone()),
            variant: applied.variant,
            next_change_at: applied.next_change_at,
        })
    }

    /// Token hiệu lực của website `site` (theo chuỗi nút của nó) và các dòng đã dùng. Một câu truy
    /// vấn.
    pub(crate) async fn effective_theme(
        &self,
        tenant: &TenantContext,
        site: &Site,
    ) -> Result<(BTreeMap<String, Value>, Vec<ThemeRow>), Error> {
        let rows = tenant
            .db()
            .read()
            .find::<ThemeRow>()
            .filter(ThemeRow::ORG_ID.is_in(site.lineage_ids()))
            .all()
            .await?;
        // `lineage` gần nhất trước: ghi đè theo thứ tự ngược lại, gốc trước.
        let mut ordered: Vec<&ThemeRow> = Vec::new();
        for org in site.lineage().iter().rev() {
            ordered.extend(rows.iter().filter(|row| row.org_id == org.as_uuid()));
        }
        let layers: Vec<BTreeMap<String, Value>> = ordered.iter().map(|row| stored(row)).collect();
        Ok((tokens::merge(&layers), rows))
    }

    /// Bộ giao diện của nút `org`. Cần `content.themes.manage` ở nút đó.
    pub(crate) async fn theme(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<ThemeView, Error> {
        principal.may_attempt(&CONTENT_THEMES)?;
        let site = Site::of(tenant, OrgId::from_uuid(org)).await?;
        let target = OrgTarget::unowned(site.org());
        principal.require_at(&tenant.db().read(), &CONTENT_THEMES, target).await?;
        self.theme_view(tenant, &site).await
    }

    /// Logo và ảnh nền phải là ảnh công khai có thật của `media` (hiện trên website).
    async fn check_theme_media(
        &self,
        tenant: &TenantContext,
        checked: &BTreeMap<String, Value>,
    ) -> Result<(), Error> {
        let wanted: Vec<(&str, Uuid)> = ["logo_media_id", "background_media_id"]
            .into_iter()
            .filter_map(|key| {
                let id = checked.get(key).and_then(Value::as_str)?;
                Some((key, Uuid::parse_str(id).ok()?))
            })
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = wanted.iter().map(|(_, id)| *id).collect();
        let found = self.media.find_many(tenant, &ids).await?;
        let mut problems = Vec::new();
        for (key, id) in wanted {
            let public = found.iter().any(|item| {
                item.id == id && item.visibility == autoxide_media::api::MediaVisibility::Public
            });
            if !public {
                problems.push(
                    FieldError::new(
                        format!("tokens.{key}"),
                        "media_not_found",
                        "media item {id} does not exist or is not public",
                    )
                    .with_param("id", id),
                );
            }
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    async fn theme_view(&self, tenant: &TenantContext, site: &Site) -> Result<ThemeView, Error> {
        let (effective, rows) = self.effective_theme(tenant, site).await?;
        let own = rows.iter().find(|row| row.org_id == site.org().as_uuid());
        Ok(ThemeView {
            org_id: site.org().as_uuid(),
            tokens: own.map(stored).unwrap_or_default(),
            warnings: tokens::contrast_warnings(&effective),
            effective,
            version: own.map_or(Timestamp::UNIX_EPOCH, |row| row.updated_at),
        })
    }

    /// Thay phần ghi đè của nút `org` bằng `input` (`null` bỏ một token). `expected`: phiên bản đã
    /// đọc (`None` = `If-Match: *`). Cần `content.themes.manage` ở nút đó.
    pub(crate) async fn put_theme(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: &Map<String, Value>,
        expected: Option<Timestamp>,
    ) -> Result<ThemeView, Error> {
        principal.may_attempt(&CONTENT_THEMES)?;
        let site = Site::of(tenant, OrgId::from_uuid(org)).await?;
        let target = OrgTarget::unowned(site.org());
        principal.require_at(&tenant.db().read(), &CONTENT_THEMES, target).await?;
        let checked = tokens::check(input).map_err(Error::validation)?;
        self.check_theme_media(tenant, &checked).await?;
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &CONTENT_THEMES, target).await?;
        let before = transaction.find::<ThemeRow>().filter(ThemeRow::ORG_ID.eq(org)).one().await?;
        let version = before.as_ref().map_or(Timestamp::UNIX_EPOCH, |row| row.updated_at);
        if expected.is_some_and(|expected| expected != version) {
            return Err(autoxide_kernel::version::changed());
        }
        let text = serde_json::to_string(&checked).unwrap_or_else(|_| "{}".to_owned());
        let written = match &before {
            Some(row) => {
                let changed = transaction
                    .update::<ThemeRow>()
                    .set(ThemeRow::TOKENS, text.clone())
                    .set(ThemeRow::UPDATED_BY, Some(principal.user_id()))
                    .set(ThemeRow::UPDATED_AT, at)
                    .filter(ThemeRow::ID.eq(row.id))
                    .exec()
                    .await?;
                if changed == 0 {
                    return Err(autoxide_kernel::version::changed());
                }
                ThemeRow {
                    tokens: text,
                    updated_by: Some(principal.user_id()),
                    updated_at: at,
                    ..row.clone()
                }
            }
            None => {
                let row = ThemeRow {
                    id: Uuid::now_v7(),
                    tenant_id: tenant.id().into(),
                    org_id: org,
                    tokens: text,
                    updated_by: Some(principal.user_id()),
                    created_at: at,
                    updated_at: at,
                };
                // Hai người cùng tạo bộ giao diện đầu tiên của nút: bên sau nhận 412 như sửa trùng.
                transaction.insert(row.clone()).exec().await.map_err(|error| {
                    if autoxide_kernel::db::is_unique_violation(&error) {
                        autoxide_kernel::version::changed()
                    } else {
                        error
                    }
                })?;
                row
            }
        };
        let event = events::ThemeChanged(Change::new(
            before.as_ref().map(|row| {
                ThemeSnapshot::Tokens(ThemeTokens { org_id: row.org_id, tokens: stored(row) })
            }),
            Some(ThemeSnapshot::Tokens(ThemeTokens { org_id: org, tokens: checked.clone() })),
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("theme", written.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        self.site_cache.invalidate();
        tracing::info!(org_id = %org, "theme changed");
        self.theme_view(tenant, &site).await
    }
}
