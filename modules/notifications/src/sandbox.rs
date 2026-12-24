//! Mẫu thông báo trong sandbox: mẫu khách tự soạn
//! đang dùng ở khách thật được sao sang sandbox và xuất bản ở đó, để thử thông báo đúng như thật.
//! Chỉ nội dung mẫu — không sao hộp thư, đăng ký thiết bị hay lịch sử gửi (dữ liệu cá nhân).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::tenancy::sandbox::{CopyContext, SandboxCopy, copied, link_copy};

use crate::custom::Content;
use crate::entity::{TemplateLive, TemplateVersion};
use crate::service::NotificationsService;

/// Loại bản ghi (bảng nối của kernel): một phiên bản mẫu đã xuất bản.
const TEMPLATE_KIND: &str = "notifications.template";

pub(crate) struct Templates {
    pub(crate) service: Arc<NotificationsService>,
}

#[autoxide_kernel::async_trait]
impl SandboxCopy for Templates {
    async fn copy(&self, context: &CopyContext<'_>) -> Result<u64, Error> {
        let source = context.source;
        // Dẫn tới ghi (chép sang sandbox): bản vừa commit.
        let db = source.db();
        let read = db.read_latest();
        let lives = read.find::<TemplateLive>().all().await?;
        let mut count = 0;
        for live in lives {
            let version = read
                .find::<TemplateVersion>()
                .filter(TemplateVersion::KIND.eq(live.kind.clone()))
                .filter(TemplateVersion::CHANNEL.eq(live.channel.clone()))
                .filter(TemplateVersion::LOCALE.eq(live.locale.clone()))
                .filter(TemplateVersion::VERSION.eq(live.version))
                .one()
                .await?;
            let Some(version) = version else { continue };
            if copied(context.sandbox, TEMPLATE_KIND, version.id).await?.is_some() {
                continue;
            }
            let target = (live.kind.as_str(), live.channel.as_str(), live.locale.as_str());
            let content = Content::from(&version);
            // Loại hay kênh không còn trong chương trình: bỏ qua mẫu đó, không dừng cả job.
            let saved = self.service.put_draft(context.sandbox, context.principal, target, content);
            if let Err(error) = saved.await {
                tracing::warn!(code = error.code(), "template not copied into the sandbox");
                continue;
            }
            let (published, _) =
                self.service.publish_template(context.sandbox, context.principal, target).await?;
            link_copy(context.sandbox, TEMPLATE_KIND, published.id, version.id).await?;
            count += 1;
        }
        Ok(count)
    }
}
