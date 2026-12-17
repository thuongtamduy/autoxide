//! Giới hạn file tải lên theo khách: mỗi khách tự HẸP lại loại file được nhận (`files.allowed_types`) và cỡ tối đa
//! (`files.max_bytes`) trong khuôn của máy chủ (`AUTOXIDE_FILES_ALLOWED_TYPES`, `AUTOXIDE_FILES_MAX_BYTES`); không bao
//! giờ nới ra. Kiểm lúc bắt đầu lượt tải lên (loại khai, cỡ) và lúc hoàn tất (loại thật đọc từ nội dung).

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, parsed_setting};

use crate::config::{Limits, parse_types};
use crate::service::FileService;

/// Cài đặt khách: loại file được tải lên.
pub(crate) const ALLOWED_TYPES: TenantSetting = TenantSetting::new(
    "files.allowed_types",
    "Media types this tenant accepts in uploads, comma-separated (`image/*,application/pdf`). Only narrows what \
     the server allows (`AUTOXIDE_FILES_ALLOWED_TYPES`); a type the server refuses stays refused. Unset: what the \
     server allows.",
)
.checked(check_types);

/// Cài đặt khách: cỡ tối đa của một file tải lên.
pub(crate) const MAX_BYTES: TenantSetting = TenantSetting::new(
    "files.max_bytes",
    "Largest file this tenant accepts in uploads, in bytes (a whole number from 1). Only lowers the server's limit \
     (`AUTOXIDE_FILES_MAX_BYTES`). Unset: the server's limit.",
)
.checked(check_bytes);

fn check_types(raw: &str) -> Result<(), FieldError> {
    parse_tenant_types(raw).map(drop)
}

fn parse_tenant_types(raw: &str) -> Result<Vec<String>, FieldError> {
    let types = parse_types(raw).map_err(|_| {
        FieldError::new("value", "invalid", "must list media types like `image/*,application/pdf`")
    })?;
    if types.is_empty() {
        return Err(FieldError::new("value", "invalid", "must list at least one media type"));
    }
    Ok(types)
}

fn check_bytes(raw: &str) -> Result<(), FieldError> {
    parse_bytes(raw).map(drop)
}

fn parse_bytes(raw: &str) -> Result<u64, FieldError> {
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|bytes| *bytes >= 1)
        .ok_or_else(|| FieldError::new("value", "range", "must be a whole number of bytes from 1"))
}

impl Limits {
    /// Giới hạn này hẹp lại theo khách: `types` (`None`: không hẹp) giữ phần giao với loại máy chủ cho phép,
    /// `max_bytes` (`None`: không hẹp) chỉ hạ được.
    pub(crate) fn narrowed(&self, types: Option<Vec<String>>, max_bytes: Option<u64>) -> Limits {
        let allowed_types = match (types, &self.allowed_types) {
            (None, server) => server.clone(),
            (Some(tenant), None) => Some(tenant),
            (Some(tenant), Some(server)) => {
                let mut both = Vec::new();
                for pattern in tenant {
                    match pattern.strip_suffix("/*") {
                        // Cả nhóm: còn nguyên nhóm nếu máy chủ nhận cả nhóm, không thì chỉ các loại cụ thể máy chủ
                        // nhận trong nhóm đó.
                        Some(kind) if server.contains(&pattern) => both.push(format!("{kind}/*")),
                        Some(kind) => both.extend(
                            server
                                .iter()
                                .filter(|allowed| allowed.split('/').next() == Some(kind))
                                .cloned(),
                        ),
                        None if self.allows(&pattern) => both.push(pattern),
                        None => {}
                    }
                }
                both.sort();
                both.dedup();
                Some(both)
            }
        };
        let max_bytes = max_bytes.map_or(self.max_bytes, |max| max.min(self.max_bytes));
        Limits { max_bytes, allowed_types }
    }
}

impl FileService {
    /// Giới hạn tải lên của khách `tenant`: của máy chủ, hẹp lại theo cài đặt của khách. Cài đặt hỏng (lưu trước khi
    /// có bộ kiểm) thì dùng của máy chủ, kèm log (`parsed_setting`).
    pub(crate) async fn limits_for(&self, tenant: &TenantContext) -> Result<Limits, Error> {
        let Some(settings) = &self.settings else {
            return Ok(self.limits().clone());
        };
        let types =
            parsed_setting(settings.as_ref(), tenant, &ALLOWED_TYPES, parse_tenant_types).await?;
        let max_bytes = parsed_setting(settings.as_ref(), tenant, &MAX_BYTES, parse_bytes).await?;
        Ok(self.limits().narrowed(types, max_bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(types: Option<&[&str]>) -> Limits {
        Limits {
            max_bytes: 100,
            allowed_types: types.map(|types| types.iter().map(|t| (*t).to_owned()).collect()),
        }
    }

    #[test]
    fn khach_chi_hep_lai_khong_noi_ra() {
        let types = |list: &[&str]| Some(list.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        // Máy chủ nhận mọi loại: khách chọn gì được nấy.
        let narrowed = limits(None).narrowed(types(&["image/*"]), Some(10));
        assert_eq!(narrowed, limits(Some(&["image/*"])).narrowed(None, Some(10)));
        assert!(narrowed.allows("image/png") && !narrowed.allows("application/zip"));
        // Máy chủ chỉ nhận ảnh PNG và PDF: khách xin cả nhóm ảnh và zip — còn PNG; cỡ không nới.
        let server = limits(Some(&["application/pdf", "image/png"]));
        let narrowed = server.narrowed(types(&["image/*", "application/zip"]), Some(1000));
        assert_eq!(narrowed.allowed_types, Some(vec!["image/png".to_owned()]));
        assert_eq!(narrowed.max_bytes, 100);
        // Máy chủ nhận cả nhóm: khách giữ cả nhóm.
        let narrowed = limits(Some(&["image/*"])).narrowed(types(&["image/*"]), None);
        assert_eq!(narrowed.allowed_types, Some(vec!["image/*".to_owned()]));
        assert!(parse_tenant_types(" , ").is_err());
        assert!(parse_tenant_types("not a type").is_err());
        assert!(parse_bytes("0").is_err());
    }
}

#[cfg(test)]
mod per_tenant_tests {
    use std::sync::Arc;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_testkit::{FakeTenantSettings, TestDatabase};
    use uuid::Uuid;

    use crate::testing::{no_limits, service};
    use crate::uploads::StartUpload;

    fn zip(size: u64) -> StartUpload {
        StartUpload {
            name: "a.zip".to_owned(),
            content_type: "application/zip".to_owned(),
            size,
            sha256: None,
        }
    }

    /// Khách A chỉ nhận ảnh và file tới 10 byte: zip bị từ chối ở A (cả loại lẫn cỡ, một lần); khách B vẫn nhận.
    #[tokio::test]
    async fn khach_a_hep_loai_va_co_khach_b_khong_doi() {
        TestDatabase::run(async |test| {
            let (mut files, database) = service(test, no_limits()).await;
            let settings = Arc::new(FakeTenantSettings::default());
            Arc::get_mut(&mut files).unwrap().settings = Some(settings.clone());
            let a = TenantContext::default_on(database.clone());
            let b = TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                "b",
                "B",
                autoxide_kernel::unstable::tenancy::TenantStatus::Active,
                autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
                database.clone(),
            );
            settings.set(a.id(), "files.allowed_types", "image/*");
            settings.set(a.id(), "files.max_bytes", "10");
            let ada = Principal::with_all_permissions(Uuid::now_v7());

            let refused = files.start_upload(&a, &ada, zip(11)).await.unwrap_err();
            let fields: Vec<(&str, &str)> =
                refused.fields().iter().map(|e| (e.field.as_str(), e.code.as_str())).collect();
            assert_eq!(fields, [("content_type", "not_allowed"), ("size", "out_of_range")]);
            files.start_upload(&b, &ada, zip(11)).await.unwrap();
        })
        .await
        .unwrap();
    }
}
