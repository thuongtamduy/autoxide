//! Readable names of a module's records for one person: an approval request shows `org_id` as the unit's name to
//! the person who decides it, when they may see that unit.
//!
//! - Register: `context.record_labels(&["org_id", "org_ids"], labels)?` in `Module::start`: every top-level field of
//!   a command with one of these names holds IDs of the module's records (a UUID, or a list of them). A field name
//!   is registered by one module only.
//! - The module answers only for records the person may see, in the tenant asked (its own permission check); the
//!   names are read when shown, never stored with the request.

// Vì sao theo tên trường (không theo schema từng lệnh): quy ước của repo đã cố định nghĩa của `org_id` / `user_id` ở
// mọi module, nên một module khai một lần là đủ cho lệnh của mọi module khác — không phải gắn chú thích vào từng
// struct. Vì sao principal đi vào hàm: chỉ module chủ biết ai được thấy bản ghi nào (phạm vi theo nút, share…);
// kernel không đọc bảng của module.

use std::collections::HashMap;
use std::sync::Arc;

use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::module::Registrations;
use crate::tenancy::TenantContext;

/// Readable names of one module's records.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait RecordLabels: Send + Sync {
    /// The names of the records `ids` of `tenant` that `principal` may see, by ID. A record that does not exist, or
    /// that `principal` may not see, is absent (never an error).
    async fn labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error>;
}

type LabelEntry = (&'static str, &'static str, Arc<dyn RecordLabels>);

/// Field name → the module that names its IDs. Cheap to clone: every clone sees the same registry.
#[derive(Clone, Default)]
pub(crate) struct LabelSources(Arc<Registrations<Vec<LabelEntry>>>);

/// A field name: lowercase letters, digits and `_`, starting with a letter.
fn is_field(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl LabelSources {
    pub(crate) fn release(&self) {
        self.0.release();
    }

    pub(crate) fn register(
        &self,
        module: &'static str,
        fields: &[&'static str],
        labels: Arc<dyn RecordLabels>,
    ) -> Result<(), Error> {
        self.0.change(|entries| {
        // Kiểm mọi tên trước rồi mới ghi: lỗi ở tên thứ hai không để lại tên thứ nhất đã đăng ký dở.
        for (index, &field) in fields.iter().enumerate() {
            if !is_field(field) {
                return Err(Error::internal(format!(
                    "module `{module}` registers record labels for field `{field}`; it must be snake_case"
                )));
            }
            if let Some((owner, _, _)) = entries.iter().find(|(_, known, _)| *known == field) {
                return Err(Error::internal(format!(
                    "field `{field}` gets record labels from both `{owner}` and `{module}`"
                )));
            }
            if fields.iter().take(index).any(|known| *known == field) {
                return Err(Error::internal(format!(
                    "module `{module}` registers record labels for field `{field}` twice"
                )));
            }
        }
        entries.extend(fields.iter().map(|&field| (module, field, labels.clone())));
        Ok(())
        })?
    }

    /// Who names the IDs held by field `field`.
    pub(crate) fn of(&self, field: &str) -> Option<Arc<dyn RecordLabels>> {
        // Chương trình đang dừng: nơi hỏi hiện ID trần, như khi không ai đặt tên trường này.
        let find = |entries: &Vec<LabelEntry>| {
            entries
                .iter()
                .find(|(_, known, _)| *known == field)
                .map(|(_, _, labels)| labels.clone())
        };
        self.0.read(find).ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;

    #[async_trait::async_trait]
    impl RecordLabels for Nothing {
        async fn labels(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: &[Uuid],
        ) -> Result<HashMap<Uuid, String>, Error> {
            Ok(HashMap::new())
        }
    }

    #[test]
    fn mot_ten_truong_chi_mot_module_va_phai_snake_case() {
        let sources = LabelSources::default();
        sources.register("a", &["org_id", "org_ids"], Arc::new(Nothing)).unwrap();
        assert!(sources.of("org_id").is_some() && sources.of("user_id").is_none());
        assert!(sources.register("b", &["org_id"], Arc::new(Nothing)).is_err());
        assert!(sources.register("b", &["OrgId"], Arc::new(Nothing)).is_err());
        // Tên sau lỗi: không tên nào của lần gọi đó được đăng ký.
        assert!(sources.register("b", &["user_id", "org_id"], Arc::new(Nothing)).is_err());
        assert!(sources.register("b", &["role_id", "Bad"], Arc::new(Nothing)).is_err());
        assert!(sources.of("user_id").is_none() && sources.of("role_id").is_none());
        sources.release();
        assert!(sources.of("org_id").is_none());
    }
}
