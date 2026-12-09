//! Sổ bên xử lý của một khách: bên module khai bây giờ, bản chụp hằng ngày, khai báo của khách và hạn hồ sơ (tách
//! khỏi `transfers.rs` cho file ngắn).

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::privacy::Processor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::json;
use uuid::Uuid;

use super::{CrossBorderRule, Declaration, NOTE_MAX, ProcessorView, RULE, processor_not_found};
use crate::entity::{declaration, filing, processor, source};
use crate::events;
use crate::permissions::{PRIVACY_MANAGE, PRIVACY_READ};
use crate::service::{ComplianceService, now};

impl ComplianceService {
    /// Quy tắc `privacy.cross_border` hiệu lực lúc `at` của khách; `None`: vùng pháp lý không có quy tắc này.
    pub(crate) async fn cross_border_rule(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<Option<(CrossBorderRule, String)>, Error> {
        let Some(row) = self.rule_for(tenant, RULE, at).await? else {
            return Ok(None);
        };
        let rule: CrossBorderRule = serde_json::from_str(&row.body)
            .map_err(|error| Error::internal(format!("rule `{RULE}` is malformed: {error}")))?;
        Ok(Some((rule, row.legal_basis)))
    }

    /// Sổ bên xử lý hiện tại của khách: bên module khai bây giờ, kèm bản chụp, khai báo và hồ sơ đã ghi.
    pub(crate) async fn current_processors(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<ProcessorView>, Error> {
        self.processors_view(tenant, false).await
    }

    /// Như [`Self::current_processors`]; `latest`: đọc bản vừa commit (`read_latest`) — cho kết quả trả sau một lần
    /// ghi, và dữ liệu dẫn tới một lần ghi (bản sao đọc có thể trễ).
    pub(super) async fn processors_view(
        &self,
        tenant: &TenantContext,
        latest: bool,
    ) -> Result<Vec<ProcessorView>, Error> {
        let at = now();
        let live = self.processors.for_tenant(tenant).await?;
        let rule = self.cross_border_rule(tenant, at).await?.map(|(rule, _)| rule);
        // Hai kiểu handle khác nhau (`Read`, `Latest`): cùng ba câu đọc cho mỗi kiểu.
        macro_rules! stored {
            ($read:expr) => {{
                let read = $read;
                (
                    read.find::<processor::Model>().all().await?,
                    read.find::<declaration::Model>().all().await?,
                    read.find::<filing::Model>().order_asc(filing::Model::ID).all().await?,
                )
            }};
        }
        let (seen, declared, filings): (
            Vec<processor::Model>,
            Vec<declaration::Model>,
            Vec<filing::Model>,
        ) = if latest { stored!(tenant.db().read_latest()) } else { stored!(tenant.db().read()) };
        let seen: BTreeMap<String, processor::Model> =
            seen.into_iter().map(|row| (row.key.clone(), row)).collect();
        let declared: BTreeMap<String, declaration::Model> =
            declared.into_iter().map(|row| (row.key.clone(), row)).collect();
        // Hồ sơ nêu khoá cũ của cùng bên nhận (trước khi đổi khoá, qua mọi lần đổi: A → B → C) cũng tính cho khoá
        // mới. Đi ngược chuỗi `replaced_by` tới hết; khoá đã gặp không đi lại (chặn vòng lặp).
        let aliases = |key: &str| -> Vec<String> {
            let mut found: Vec<String> = Vec::new();
            let mut next = vec![key.to_owned()];
            while let Some(current) = next.pop() {
                for row in seen.values() {
                    if row.replaced_by.as_deref() == Some(current.as_str())
                        && row.key != key
                        && !found.contains(&row.key)
                    {
                        found.push(row.key.clone());
                        next.push(row.key.clone());
                    }
                }
            }
            found
        };
        let live_keys: BTreeSet<String> = live.iter().map(|item| item.key.clone()).collect();
        let mut views: Vec<ProcessorView> = live
            .into_iter()
            .map(|item| {
                let key = item.key.clone();
                let mut found =
                    view(item, seen.get(&key), declared.get(&key), &filings, rule.as_ref());
                if !found.filed && !aliases(&key).is_empty() {
                    let names = aliases(&key);
                    found.filed = covered(&filings, &names, seen.get(&key));
                    if found.filed {
                        found.filing_due_at = None;
                        found.first_transfer_unknown = false;
                    }
                }
                found
            })
            .collect();
        // Bên đã thôi mà đã chuyển ra nước ngoài, chưa có hồ sơ nêu nó: nghĩa vụ nộp (Luật 91/2025 Điều 20 khoản 2)
        // không mất khi thôi gửi — vẫn nằm trong sổ và doctor ("đã chuyển, chưa nộp").
        for row in seen.values() {
            if live_keys.contains(&row.key) || row.removed_at.is_none() || row.replaced_by.is_some()
            {
                continue;
            }
            let Some(rule) = rule.as_ref() else { continue };
            if row.abroad_since.is_none() {
                continue;
            }
            // Hồ sơ nêu khoá cũ của nó cũng phủ nó.
            let names = aliases(&row.key);
            if !names.is_empty() && covered(&filings, &names, Some(row)) {
                continue;
            }
            if let Some(found) = stopped(row, declared.get(&row.key), &filings, rule) {
                views.push(found);
            }
        }
        views.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(views)
    }

    pub(crate) async fn list_processors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ProcessorView>, Error> {
        principal.require(&PRIVACY_READ)?;
        // Một trang (`page_of`): danh sách đến từ cấu hình của module lúc này, không phải một bảng; vài chục mục.
        page_of(self.current_processors(tenant).await?, |item| item.key.clone(), page)
    }

    /// Khách khai nước / ngoại lệ / lần chuyển đầu cho một bên xử lý đang có. Khai báo gắn với tên và nước module
    /// khai lúc này: module đổi bên nhận thì khai báo hết hiệu lực (xem [`view`]).
    pub(crate) async fn declare_processor(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        input: Declaration,
    ) -> Result<ProcessorView, Error> {
        principal.require(&PRIVACY_MANAGE)?;
        let at = now();
        let rule = self.cross_border_rule(tenant, at).await?.map(|(rule, _)| rule);
        let live =
            self.processors.for_tenant(tenant).await?.into_iter().find(|item| item.key == key);
        let mut problems = Vec::new();
        let country = match input.country.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
            None => None,
            Some(raw) => match autoxide_kernel::unstable::tenancy::parse_country(raw, "country") {
                Ok(code) => Some(code),
                Err(_) => {
                    problems.push(FieldError::new(
                        "country",
                        "invalid",
                        "must be a two-letter ISO 3166-1 country code, like `VN`",
                    ));
                    None
                }
            },
        };
        let exemption = input.exemption.clone().filter(|value| !value.trim().is_empty());
        if let Some(exemption) = &exemption {
            let allowed = rule.as_ref().map(|rule| rule.exemptions.clone()).unwrap_or_default();
            if !allowed.contains(exemption) {
                problems.push(
                    FieldError::new(
                        "exemption",
                        "invalid",
                        "must be one of the exceptions of the legal rule `privacy.cross_border`: {allowed}",
                    )
                    .with_param("allowed", allowed.join(", ")),
                );
            }
        }
        if input.first_transfer_at.is_some_and(|first| first > at) {
            problems.push(FieldError::new(
                "first_transfer_at",
                "in_future",
                "must not be in the future",
            ));
        }
        let note = input.note.clone().filter(|value| !value.trim().is_empty());
        if note.as_ref().is_some_and(|note| note.chars().count() > NOTE_MAX) {
            problems.push(FieldError::new("note", "too_long", "must be at most 2000 characters"));
        }
        // Lần chuyển đầu khai muộn hơn lúc sổ đã thấy bên này ở nước ngoài: phải nói vì sao (khai muộn hơn làm hạn
        // muộn đi chỉ khi có lý do; hạn vẫn tính từ mốc sớm hơn — xem `view`).
        let seen_abroad = tenant
            .db()
            .read_latest()
            .find::<processor::Model>()
            .filter(processor::Model::KEY.eq(key.to_owned()))
            .one()
            .await?
            .and_then(|row| row.abroad_since);
        if let (Some(first), Some(seen)) = (input.first_transfer_at, seen_abroad)
            && first > seen
            && note.is_none()
        {
            problems.push(
                FieldError::new(
                    "note",
                    "required",
                    "is required when the first transfer you declare is later than when the register saw this party abroad ({seen}): say why",
                )
                .with_param("seen", seen.to_rfc3339()),
            );
        }
        // Đè nước mà module đã biết (vd `api.openai.com` → `US`): phải nói vì sao (hợp đồng nêu nơi xử lý khác…).
        if let (Some(item), Some(country)) = (&live, &country)
            && let Some(known) = item.country.as_deref()
            && known != country
            && note.is_none()
        {
            problems.push(
                FieldError::new(
                    "note",
                    "required",
                    "is required when the declared country differs from the one the module knows ({known}): say why",
                )
                .with_param("known", known),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(item) = live else {
            return Err(processor_not_found(key));
        };
        let row = declaration::Model {
            tenant_id: TenantKey::new(tenant.id()),
            key: key.to_owned(),
            processor_name: item.name.clone(),
            module_country: item.country.clone(),
            country: country.clone(),
            exemption: exemption.clone(),
            first_transfer_at: input.first_transfer_at,
            note,
            updated_by: Some(principal.user_id()),
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<declaration::Model>()
            .filter(declaration::Model::KEY.eq(key.to_owned()))
            .exec()
            .await?;
        transaction.insert(row).exec().await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                None,
                &events::ProcessorDeclared {
                    key: key.to_owned(),
                    country: country.clone(),
                    exemption: exemption.clone(),
                    first_transfer_at: input.first_transfer_at,
                },
            )
            .await?;
        transaction.commit().await?;
        self.processors_view(tenant, true)
            .await?
            .into_iter()
            .find(|item| item.key == key)
            .ok_or_else(|| processor_not_found(key))
    }

    /// Chụp sổ bên xử lý của khách: thêm bên mới (`first_seen_at`; `baseline` khi module khai nó chưa có trong lần
    /// chụp nào trước của khách), ghi đổi (`changed_at`), lần đầu ra nước ngoài (`abroad_since`), đánh dấu bên đã
    /// thôi, và ghi module nào đã khai (kể cả khai rỗng). Gọi lại vô hại.
    pub(crate) async fn snapshot_processors(&self, tenant: &TenantContext) -> Result<(), Error> {
        // Hỏi module và quy tắc trước, ngoài transaction ghi (module có thể đọc database của nó).
        let live = self.processors.for_tenant(tenant).await?;
        let modules = self.processors.modules();
        let at = now();
        let rule = self.cross_border_rule(tenant, at).await?.map(|(rule, _)| rule);
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction.find::<processor::Model>().all().await?;
        let declared: BTreeMap<String, declaration::Model> = transaction
            .find::<declaration::Model>()
            .all()
            .await?
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        // Module đã có ở lần chụp trước: bên mới của nó là khách vừa cấu hình (lần chuyển đầu ≈ lần thấy đầu). Module
        // chưa có (lần chụp đầu của khách, module mới khai sau nâng cấp hay vừa bật): bên đó có thể đã nhận dữ liệu
        // từ lâu — `baseline`.
        let sources: BTreeSet<String> = transaction
            .find::<source::Model>()
            .all()
            .await?
            .into_iter()
            .map(|row| row.module)
            .collect();
        let known: BTreeMap<String, processor::Model> =
            rows.into_iter().map(|row| (row.key.clone(), row)).collect();
        let live_keys: BTreeSet<&str> = live.iter().map(|item| item.key.as_str()).collect();
        // Dòng cũ đã được một khoá mới trong lần chụp này nhận kế thừa: không cho khoá mới thứ hai nhận lại.
        let mut claimed: BTreeSet<&str> = BTreeSet::new();
        for item in &live {
            let data = json!(item.data).to_string();
            let subjects = json!(item.subjects).to_string();
            let abroad = applied(item, declared.get(&item.key), rule.as_ref()).abroad;
            let Some(row) = known.get(&item.key) else {
                let module = module_of(&item.key);
                // Cùng bên nhận dưới khoá mới (xoá rồi tạo lại địa chỉ webhook, đổi khoá trong module): kế thừa các mốc
                // của dòng đã thôi — đổi khoá không được làm mới hạn nộp hồ sơ.
                // Dòng cũ đã thôi từ trước, hay thôi đúng lần chụp này (không còn trong danh sách sống — dấu thôi
                // ghi sau vòng lặp này).
                let previous = known.values().find(|old| {
                    (old.removed_at.is_some() || !live_keys.contains(old.key.as_str()))
                        && old.replaced_by.is_none()
                        && !claimed.contains(old.key.as_str())
                        && module_of(&old.key) == module
                        && old.name == item.name
                        && old.country == item.country
                });
                if let Some(old) = previous {
                    claimed.insert(old.key.as_str());
                    transaction
                        .update::<processor::Model>()
                        .set(processor::Model::REPLACED_BY, Some(item.key.clone()))
                        .filter(processor::Model::ID.eq(old.id))
                        .exec()
                        .await?;
                }
                let seen_abroad = abroad.then_some(at);
                // Lần chụp khác vừa thêm cùng bên (hai tiến trình): bỏ qua, lần sau tự khớp. `ON CONFLICT DO
                // NOTHING` thay vì bắt lỗi trùng khoá: trên Postgres một câu lỗi làm hỏng cả transaction.
                transaction
                    .insert(processor::Model {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        key: item.key.clone(),
                        name: item.name.clone(),
                        service: item.service.as_str().to_owned(),
                        data,
                        subjects,
                        country: item.country.clone(),
                        first_seen_at: previous.map_or(at, |old| old.first_seen_at),
                        changed_at: at,
                        last_seen_at: at,
                        removed_at: None,
                        baseline: previous.map_or(!sources.contains(module), |old| old.baseline),
                        abroad_since: match previous.and_then(|old| old.abroad_since) {
                            Some(since) => Some(since),
                            None => seen_abroad,
                        },
                        replaced_by: None,
                    })
                    .on_conflict_do_nothing([
                        processor::Model::TENANT_ID.key(),
                        processor::Model::KEY.key(),
                    ])
                    .exec()
                    .await?;
                continue;
            };
            let changed = row.name != item.name
                || row.service != item.service.as_str()
                || row.data != data
                || row.subjects != subjects
                || row.country != item.country
                || row.removed_at.is_some();
            let mut update = transaction
                .update::<processor::Model>()
                .set(processor::Model::LAST_SEEN_AT, at)
                .filter(processor::Model::ID.eq(row.id));
            if changed {
                update = update
                    .set(processor::Model::NAME, item.name.clone())
                    .set(processor::Model::SERVICE, item.service.as_str().to_owned())
                    .set(processor::Model::DATA, data)
                    .set(processor::Model::SUBJECTS, subjects)
                    .set(processor::Model::COUNTRY, item.country.clone())
                    .set(processor::Model::REMOVED_AT, None::<Timestamp>)
                    .set(processor::Model::REPLACED_BY, None::<String>)
                    .set(processor::Model::CHANGED_AT, at);
            }
            // Ra nước ngoài lần đầu từ lần chụp này (trong nước → nước ngoài): hạn tính từ đây. Mốc chỉ đặt MỘT lần,
            // không bao giờ xoá hay lùi: khai báo tạm "trong nước" rồi bỏ khai báo không được làm mới hạn hay xoá cảnh
            // báo "lần chuyển đầu không biết".
            if abroad && row.abroad_since.is_none() {
                update = update.set(processor::Model::ABROAD_SINCE, Some(at));
            }
            update.exec().await?;
        }
        for row in known.values().filter(|row| row.removed_at.is_none()) {
            if !live_keys.contains(row.key.as_str()) {
                transaction
                    .update::<processor::Model>()
                    .set(processor::Model::REMOVED_AT, Some(at))
                    .set(processor::Model::CHANGED_AT, at)
                    .filter(processor::Model::ID.eq(row.id))
                    .exec()
                    .await?;
            }
        }
        for module in modules.into_iter().filter(|module| !sources.contains(*module)) {
            transaction
                .insert(source::Model {
                    tenant_id: TenantKey::new(tenant.id()),
                    module: module.to_owned(),
                    first_seen_at: at,
                })
                .on_conflict_do_nothing([
                    source::Model::TENANT_ID.key(),
                    source::Model::MODULE.key(),
                ])
                .exec()
                .await?;
        }
        transaction.commit().await
    }
}

/// Khai báo của khách áp cho một bên lúc này: nước dùng, ngoại lệ, có ra nước ngoài không, vì sao khai báo không áp.
pub(super) struct Applied<'a> {
    /// Khai báo còn áp (module còn nêu đúng bên nhận và nước như lúc khai).
    pub current: Option<&'a declaration::Model>,
    pub declared_country: Option<String>,
    pub country: Option<String>,
    pub exemption: Option<String>,
    pub abroad: bool,
    pub stale_reason: Option<String>,
}

/// Áp khai báo `declared` cho bên `item` theo quy tắc `rule`.
///
/// Khai báo chỉ áp khi module còn khai đúng bên nhận và nước như lúc khách khai (đổi nhà cung cấp, máy chủ mail, địa
/// chỉ webhook, nơi lưu file → khai báo cũ không được che bên mới); ngoại lệ chỉ áp khi quy tắc đang hiệu lực còn liệt
/// kê nó.
pub(super) fn applied<'a>(
    item: &Processor,
    declared: Option<&'a declaration::Model>,
    rule: Option<&CrossBorderRule>,
) -> Applied<'a> {
    let processor_changed = declared
        .is_some_and(|row| row.processor_name != item.name || row.module_country != item.country);
    let current = declared.filter(|_| !processor_changed);
    let declared_exemption = current.and_then(|row| row.exemption.clone());
    let exemption_dropped = match (rule, &declared_exemption) {
        (Some(rule), Some(exemption)) => !rule.exemptions.contains(exemption),
        _ => false,
    };
    let exemption = declared_exemption.filter(|_| !exemption_dropped);
    let stale_reason = if processor_changed {
        Some("processor_changed".to_owned())
    } else if exemption_dropped {
        Some("exemption_not_allowed".to_owned())
    } else {
        None
    };
    let declared_country = current.and_then(|row| row.country.clone());
    let country = declared_country.clone().or_else(|| item.country.clone());
    let abroad = rule.is_some_and(|rule| country.as_deref() != Some(rule.home_country.as_str()));
    Applied { current, declared_country, country, exemption, abroad, stale_reason }
}

/// Bản chụp chạy mỗi ngày: hồ sơ nộp trong ngày trước lần thấy đầu vẫn có thể nói về bên này (khách cấu hình rồi nộp
/// trước lần chụp kế).
const SNAPSHOT_SLACK_HOURS: i64 = 24;

/// Dòng sổ của một bên: nước dùng, có ra nước ngoài không, hạn hồ sơ.
pub(super) fn view(
    item: Processor,
    seen: Option<&processor::Model>,
    declared: Option<&declaration::Model>,
    filings: &[filing::Model],
    rule: Option<&CrossBorderRule>,
) -> ProcessorView {
    let Applied { current, declared_country, country, exemption, abroad, stale_reason } =
        applied(&item, declared, rule);
    // Lần đổi thật: lần chụp đầu (`changed_at` = `first_seen_at`) không phải "đổi".
    let changed_at =
        seen.filter(|row| row.changed_at > row.first_seen_at).map(|row| row.changed_at);
    // Hồ sơ phủ bên này: nêu khoá của nó và nộp sau lần đổi cuối. Bên chưa đổi: bên có từ trước (`baseline`) — mọi hồ
    // sơ từng nêu nó; bên mới thấy — hồ sơ nộp từ lúc thấy (trừ một ngày của lịch chụp), không phải hồ sơ cũ nêu
    // trùng khoá của một bên đã thôi.
    let covers_from = match (changed_at, seen) {
        (Some(changed), _) => Some(changed),
        (None, Some(row)) if !row.baseline => {
            Some(row.first_seen_at - Duration::from_hours(SNAPSHOT_SLACK_HOURS))
        }
        _ => None,
    };
    let filed = filings.iter().any(|row| {
        covers_from.is_none_or(|from| row.submitted_at >= from)
            && serde_json::from_str::<Vec<String>>(&row.processor_keys)
                .is_ok_and(|keys| keys.contains(&item.key))
    });
    let first_transfer_at = current.and_then(|row| row.first_transfer_at);
    let needs_filing = abroad && exemption.is_none() && !filed;
    // Lần chuyển ra nước ngoài đầu tiên không biết: bên có từ trước lần chụp đầu của module (`baseline`) và bản chụp
    // thấy nó ở nước ngoài ngay từ lần thấy đầu (không phải trong nước rồi mới ra — lúc đó bản chụp biết ngày). Chỉ
    // khai `first_transfer_at` mới bỏ được cờ này. Bản chụp chưa thấy nó ở nước ngoài (khách vừa khai, chưa tới lần
    // chụp kế) thì chưa báo.
    let abroad_from_start =
        seen.is_some_and(|row| row.abroad_since.is_some_and(|since| since <= row.first_seen_at));
    // Lần chuyển đầu khách khai muộn hơn lúc sổ thấy bên này ở nước ngoài: không giải thích được lần chuyển trước đó —
    // không bỏ cờ, không lùi hạn, doctor nêu.
    let seen_abroad = seen.and_then(|row| row.abroad_since);
    let first_transfer_late =
        first_transfer_at.zip(seen_abroad).is_some_and(|(declared, seen)| declared > seen);
    let first_transfer_unknown = needs_filing
        && (first_transfer_at.is_none() || first_transfer_late)
        && seen.is_some_and(|row| row.baseline)
        && abroad_from_start;
    // Mốc tính hạn: lần chuyển đầu khách khai; không thì lần đầu bản chụp thấy bên này ra nước ngoài; không thì lần
    // thấy đầu. Chưa chụp lần nào (và không khai) thì chưa có hạn — không tính trôi theo bây giờ.
    let start = match (first_transfer_at, seen_abroad.or_else(|| seen.map(|row| row.first_seen_at)))
    {
        (Some(declared), Some(seen)) => Some(declared.min(seen)),
        (declared, seen) => declared.or(seen),
    };
    let filing_due_at = match (rule, start) {
        (Some(rule), Some(start)) if needs_filing => due_at(rule, start, changed_at, filings),
        _ => None,
    };
    ProcessorView {
        key: item.key,
        name: item.name,
        service: item.service.as_str().to_owned(),
        purpose: item.purpose,
        data: item.data,
        subjects: item.subjects,
        module_country: item.country,
        declared_country,
        country,
        abroad,
        exemption,
        note: current.and_then(|row| row.note.clone()),
        declaration_stale: stale_reason.is_some(),
        stale_reason,
        first_seen_at: seen.map(|row| row.first_seen_at),
        first_transfer_at,
        first_transfer_late,
        first_transfer_unknown,
        removed_at: None,
        filed,
        filing_due_at,
    }
}

/// Module của khoá `<module>.<tên>`.
fn module_of(key: &str) -> &str {
    key.split('.').next().unwrap_or_default()
}

/// Có hồ sơ nêu một trong các khoá `keys` (khoá cũ của cùng bên nhận), nộp từ lúc bên này cần hồ sơ.
fn covered(filings: &[filing::Model], keys: &[String], seen: Option<&processor::Model>) -> bool {
    let from = seen.map(|row| row.first_seen_at - Duration::from_hours(SNAPSHOT_SLACK_HOURS));
    filings.iter().any(|row| {
        from.is_none_or(|from| row.submitted_at >= from)
            && serde_json::from_str::<Vec<String>>(&row.processor_keys)
                .is_ok_and(|named| named.iter().any(|key| keys.contains(key)))
    })
}

/// Dòng sổ của bên đã thôi mà đã chuyển ra nước ngoài: `None` khi đã có hồ sơ nêu nó, hay khách khai ngoại lệ.
fn stopped(
    row: &processor::Model,
    declared: Option<&declaration::Model>,
    filings: &[filing::Model],
    rule: &CrossBorderRule,
) -> Option<ProcessorView> {
    let mut item = Processor::new(
        row.key.clone(),
        row.name.clone(),
        autoxide_kernel::privacy::ProcessorService::parse(&row.service)
            .unwrap_or(autoxide_kernel::privacy::ProcessorService::Other),
    );
    item.data = serde_json::from_str(&row.data).unwrap_or_default();
    item.subjects = serde_json::from_str(&row.subjects).unwrap_or_default();
    item.country = row.country.clone();
    let mut found = view(item, Some(row), declared, filings, Some(rule));
    if found.filed || found.exemption.is_some() {
        return None;
    }
    // Đã ra nước ngoài lúc còn gửi: nghĩa vụ còn, dù khai báo bây giờ nói gì về nước.
    found.abroad = true;
    if found.filing_due_at.is_none() {
        let seen = row.abroad_since.unwrap_or(row.first_seen_at);
        let start = found.first_transfer_at.map_or(seen, |declared| declared.min(seen));
        found.filing_due_at = due_at(rule, start, None, filings);
    }
    found.removed_at = row.removed_at;
    Some(found)
}

/// Hạn: chưa từng nộp → `start` (lần chuyển đầu, hay lần đầu thấy) + `filing_days` (Luật 91/2025 Điều 20 khoản 2);
/// đã nộp → mốc `update_months` kế tiếp kể từ lần nộp đầu, không sớm hơn lần đổi (NĐ 356/2025 Điều 20 khoản 1).
pub(super) fn due_at(
    rule: &CrossBorderRule,
    start: Timestamp,
    changed_at: Option<Timestamp>,
    filings: &[filing::Model],
) -> Option<Timestamp> {
    let Some(first_filing) = filings.iter().map(|row| row.submitted_at).min() else {
        return Some(start + Duration::from_hours(24 * rule.filing_days.max(0)));
    };
    let changed = changed_at.unwrap_or(start);
    let mut due = first_filing;
    // Tối đa 100 năm: dừng chắc chắn kể cả với dữ liệu lạ.
    for _ in 0..200 {
        if due >= changed {
            return Some(due);
        }
        due = due.checked_add_months(rule.update_months.max(1))?;
    }
    None
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::privacy::ProcessorService;

    use super::*;

    fn rule() -> CrossBorderRule {
        CrossBorderRule {
            home_country: "VN".to_owned(),
            filing_days: 60,
            update_months: 6,
            exemptions: vec!["contract_logistics_payment".to_owned()],
            forms: super::super::Forms::default(),
        }
    }

    fn tenant() -> TenantKey {
        TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::nil()))
    }

    fn filed(at: Timestamp, keys: &[&str]) -> filing::Model {
        filing::Model {
            id: Uuid::now_v7(),
            tenant_id: tenant(),
            kind: "initial".to_owned(),
            submitted_at: at,
            reference: None,
            processor_keys: json!(keys).to_string(),
            note: None,
            recorded_by: None,
            created_at: at,
        }
    }

    fn seen(first: Timestamp, changed: Timestamp, baseline: bool) -> processor::Model {
        processor::Model {
            id: Uuid::now_v7(),
            tenant_id: tenant(),
            key: "ai.text".to_owned(),
            name: "api.example.com".to_owned(),
            service: "ai".to_owned(),
            data: "[]".to_owned(),
            subjects: "[]".to_owned(),
            country: None,
            first_seen_at: first,
            changed_at: changed,
            last_seen_at: changed,
            removed_at: None,
            baseline,
            // Bản chụp thấy nó ở nước ngoài ngay từ lần thấy đầu.
            abroad_since: Some(first),
            replaced_by: None,
        }
    }

    fn declared(item: &Processor) -> declaration::Model {
        declaration::Model {
            tenant_id: tenant(),
            key: item.key.clone(),
            processor_name: item.name.clone(),
            module_country: item.country.clone(),
            country: Some("VN".to_owned()),
            exemption: None,
            first_transfer_at: None,
            note: None,
            updated_by: None,
            updated_at: now(),
        }
    }

    fn at(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    #[test]
    fn han_lan_dau_60_ngay_cap_nhat_theo_moc_6_thang() {
        let first = at("2026-03-01T00:00:00Z");
        assert_eq!(due_at(&rule(), first, None, &[]).unwrap(), at("2026-04-30T00:00:00Z"));
        // Đã nộp 01/4; bên đổi 15/7 → mốc kế tiếp 01/10.
        let filings = [filed(at("2026-04-01T00:00:00Z"), &["ai.text"])];
        let due = due_at(&rule(), first, Some(at("2026-07-15T00:00:00Z")), &filings).unwrap();
        assert_eq!(due, at("2026-10-01T00:00:00Z"));
    }

    #[test]
    fn nuoc_chua_biet_la_ra_nuoc_ngoai_va_ngoai_le_khong_den_han() {
        let item = Processor::new("ai.text", "api.example.com", ProcessorService::Ai);
        let snapshot = seen(now(), now(), false);
        let found = view(item.clone(), Some(&snapshot), None, &[], Some(&rule()));
        assert!(found.abroad && !found.filed && found.filing_due_at.is_some());
        // Chưa có bản chụp, không khai lần chuyển đầu: chưa có hạn (không trôi theo bây giờ).
        assert!(view(item.clone(), None, None, &[], Some(&rule())).filing_due_at.is_none());
        let local = view(item.clone(), None, Some(&declared(&item)), &[], Some(&rule()));
        assert!(!local.abroad && local.filing_due_at.is_none() && !local.declaration_stale);
        let exempt = declaration::Model {
            country: None,
            exemption: Some("contract_logistics_payment".to_owned()),
            ..declared(&item)
        };
        let exempt = view(item.clone(), Some(&snapshot), Some(&exempt), &[], Some(&rule()));
        assert!(exempt.abroad && exempt.filing_due_at.is_none());
        // Không có quy tắc cho vùng pháp lý: không bao giờ "ra nước ngoài".
        assert!(!view(item, None, None, &[], None).abroad);
    }

    #[test]
    fn khai_bao_het_hieu_luc_khi_ben_nhan_doi() {
        let old = Processor::new("ai.text", "localhost", ProcessorService::Ai).country(Some("VN"));
        let declaration = declaration::Model {
            exemption: Some("contract_logistics_payment".to_owned()),
            ..declared(&old)
        };
        // Đổi máy chủ (Ollama tại chỗ → OpenAI): khai báo cũ không che bên mới.
        let new =
            Processor::new("ai.text", "api.openai.com", ProcessorService::Ai).country(Some("US"));
        let snapshot = seen(now(), now(), false);
        let found = view(new, Some(&snapshot), Some(&declaration), &[], Some(&rule()));
        assert_eq!(
            (found.abroad, found.exemption.as_deref(), found.stale_reason.as_deref()),
            (true, None, Some("processor_changed"))
        );
        assert!(found.declaration_stale && found.filing_due_at.is_some());
        // Cùng bên, nước module biết đổi: cũng hết hiệu lực.
        let moved = old.clone().country(Some("SG"));
        assert!(
            view(moved, Some(&snapshot), Some(&declaration), &[], Some(&rule())).declaration_stale
        );
        // Quy tắc đang hiệu lực bỏ ngoại lệ: ngoại lệ không áp, nước khai vẫn áp.
        let mut narrower = rule();
        narrower.exemptions.clear();
        let unknown = Processor::new("ai.text", "api.example.com", ProcessorService::Ai);
        let exempt = declaration::Model { country: None, ..declared(&unknown) };
        let exempt = declaration::Model {
            exemption: Some("contract_logistics_payment".to_owned()),
            ..exempt
        };
        assert!(
            view(unknown.clone(), Some(&snapshot), Some(&exempt), &[], Some(&rule()))
                .exemption
                .is_some()
        );
        let found = view(unknown, Some(&snapshot), Some(&exempt), &[], Some(&narrower));
        assert_eq!(found.stale_reason.as_deref(), Some("exemption_not_allowed"));
        assert!(found.exemption.is_none() && found.filing_due_at.is_some());
    }

    #[test]
    fn ho_so_nop_truoc_lan_chup_dau_van_phu_va_lan_chuyen_dau() {
        let item = Processor::new("ai.text", "api.example.com", ProcessorService::Ai);
        // Nộp 01/3, bản cài chụp lần đầu 10/3: lần chụp đầu không phải "đổi" → đã phủ.
        let snapshot = seen(at("2026-03-10T00:00:00Z"), at("2026-03-10T00:00:00Z"), true);
        let filings = [filed(at("2026-03-01T00:00:00Z"), &["ai.text"])];
        let found = view(item.clone(), Some(&snapshot), None, &filings, Some(&rule()));
        assert!(found.filed && found.filing_due_at.is_none() && !found.first_transfer_unknown);
        // Bên mới thấy (không `baseline`): hồ sơ cũ nêu trùng khoá (của bên trước đã thôi) không phủ.
        let fresh = seen(at("2026-03-10T00:00:00Z"), at("2026-03-10T00:00:00Z"), false);
        assert!(!view(item.clone(), Some(&fresh), None, &filings, Some(&rule())).filed);
        // Bên có từ trước nhưng bản chụp chưa thấy nó ở nước ngoài (khách vừa khai ra nước ngoài, chưa tới lần chụp
        // kế): chưa báo "không biết".
        let mut domestic = snapshot.clone();
        domestic.abroad_since = None;
        assert!(
            !view(item.clone(), Some(&domestic), None, &[], Some(&rule())).first_transfer_unknown
        );
        // Trong nước → ra nước ngoài 01/6 (bản chụp biết ngày): hạn từ đó, không phải "không biết".
        let mut moved = snapshot.clone();
        moved.abroad_since = Some(at("2026-06-01T00:00:00Z"));
        let found = view(item.clone(), Some(&moved), None, &[], Some(&rule()));
        assert!(!found.first_transfer_unknown);
        assert_eq!(found.filing_due_at, Some(at("2026-07-31T00:00:00Z")));
        // Đổi thật sau đó (20/4) → hồ sơ cũ không phủ nữa.
        let changed = seen(at("2026-03-10T00:00:00Z"), at("2026-04-20T00:00:00Z"), true);
        assert!(!view(item.clone(), Some(&changed), None, &filings, Some(&rule())).filed);
        // Thấy ở lần chụp đầu, chưa nộp: lần chuyển đầu không biết; khách khai thì hạn tính từ đó.
        let found = view(item.clone(), Some(&snapshot), None, &[], Some(&rule()));
        assert!(found.first_transfer_unknown);
        let mut declaration = declaration::Model { country: None, ..declared(&item) };
        declaration.first_transfer_at = Some(at("2026-01-15T00:00:00Z"));
        let found = view(item, Some(&snapshot), Some(&declaration), &[], Some(&rule()));
        assert!(!found.first_transfer_unknown);
        assert_eq!(found.filing_due_at, Some(at("2026-03-16T00:00:00Z")));
    }
}
