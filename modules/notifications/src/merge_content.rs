//! Gộp khách: mẫu thông báo và nhận diện thương hiệu của khách bị gộp không sang (`relocation` ở `lib.rs`), vì chúng
//! quyết nội dung thư gửi mọi người của một khách: khách nhận tự soạn mẫu của mình. Ở đây nêu tên chúng trong kế hoạch
//! cho người vận hành, bỏ lại tin chưa gửi, và giữ lời từ chối nhận tin mới nhất của người có tài khoản ở cả hai khách.

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, RelocationCheck, RelocationContext, RelocationKind,
};

use crate::entity::{Branding, Message, Preference, TemplateDraft, TemplateLive, TemplateVersion};

/// Tối đa từng này mẫu trong câu của kế hoạch.
const NAMED: usize = 20;

pub(crate) struct MergeContent;

#[autoxide_kernel::async_trait]
impl RelocationCheck for MergeContent {
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        if !self.applies(context.kind()) {
            return Ok(Narrowed::new());
        }
        let merged = context.source_latest();
        let live = merged
            .find::<TemplateLive>()
            .select((TemplateLive::KIND, TemplateLive::CHANNEL, TemplateLive::LOCALE))
            .all()
            .await?;
        let drafts = merged
            .find::<TemplateDraft>()
            .select((TemplateDraft::KIND, TemplateDraft::CHANNEL, TemplateDraft::LOCALE))
            .all()
            .await?;
        let versions = merged
            .find::<TemplateVersion>()
            .select((TemplateVersion::KIND, TemplateVersion::CHANNEL, TemplateVersion::LOCALE))
            .all()
            .await?;
        let templates: BTreeSet<(String, String, String)> =
            live.into_iter().chain(drafts).chain(versions).collect();
        let mut narrowed = Narrowed::new();
        if !templates.is_empty() {
            let mut names: Vec<String> = templates
                .iter()
                .take(NAMED)
                .map(|(kind, channel, locale)| format!("`{kind}` ({channel}, {locale})"))
                .collect();
            if templates.len() > NAMED {
                names.push(format!("{} more", templates.len() - NAMED));
            }
            narrowed = narrowed.warn(
                "notifications_template_live",
                "notifications.merge_templates_left_out",
                format!(
                    "Custom notification templates of the merged tenant do not come, because a template applies to \
                     everyone of a tenant: {}. The receiving tenant's templates, or the default texts, apply; copy \
                     what is still needed before the merge and publish it again at the receiving tenant.",
                    names.join(", ")
                ),
            );
        }
        if merged.find::<Branding>().exists().await? {
            narrowed = narrowed.warn(
                "notifications_branding",
                "notifications.merge_branding_left_out",
                "The branding of the merged tenant's notifications (name, logo, colors, footer) does not come; the \
                 receiving tenant's applies.",
            );
        }
        // Tin chưa gửi (chờ gom vào mail tổng hợp, chờ hết giờ yên lặng): job gửi chúng không sang; để dòng sang thì mail
        // tổng hợp của khách nhận gom chúng vào thư của nó.
        let waiting: Vec<_> = merged
            .find::<Message>()
            .filter(Message::STATUS.is_in(["queued", "batched"].map(str::to_owned)))
            .select((Message::ID,))
            .all()
            .await?;
        if !waiting.is_empty() {
            narrowed = narrowed
                .warn(
                    "notifications_messages",
                    "notifications.merge_unsent_left_out",
                    format!(
                        "{} notification(s) of the merged tenant wait to be sent (for a digest, or for quiet hours \
                         to end); they are dropped, not sent.",
                        waiting.len()
                    ),
                )
                .leave_out("notifications_messages", "id", waiting.into_iter().map(|(id,)| id));
        }
        Ok(narrowed)
    }

    /// Tuỳ chọn hai khách cùng có giữ dòng của khách nhận; người đó tắt ở khách bị gộp SAU lần chọn ở khách nhận thì lời
    /// từ chối ấy vẫn có hiệu lực. Không bao giờ bật lại thứ đã tắt.
    async fn complete_merge(
        &self,
        context: &RelocationContext,
        receiving: &TenantTx,
    ) -> Result<(), Error> {
        let refused = context
            .source_latest()
            .find::<Preference>()
            .filter(Preference::ENABLED.eq(false))
            .all()
            .await?;
        for refusal in refused {
            receiving
                .update::<Preference>()
                .set(Preference::ENABLED, false)
                .set(Preference::UPDATED_AT, refusal.updated_at)
                .filter(Preference::USER_ID.eq(refusal.user_id))
                .filter(Preference::TARGET.eq(refusal.target))
                .filter(Preference::CHANNEL.eq(refusal.channel))
                .filter(Preference::ENABLED.eq(true))
                .filter(Preference::UPDATED_AT.lt(refusal.updated_at))
                .exec()
                .await?;
        }
        Ok(())
    }
}
