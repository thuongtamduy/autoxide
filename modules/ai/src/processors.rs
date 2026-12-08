//! Bên xử lý dữ liệu (G22 mục 5): nhà cung cấp sinh chữ và dịch vụ embedding nhận nội dung module khác gửi qua —
//! tin nhắn, đánh giá, bài viết — có thể chứa dữ liệu cá nhân. Cùng nhà cung cấp cho mọi khách (khách chỉ đổi API key
//! / model), nên chỉ đọc cấu hình của máy chủ.

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;

use crate::config::{AiConfig, host_of};

/// Bên xử lý của module `ai`, theo cấu hình lúc khởi động.
pub(crate) struct AiProcessors(pub(crate) Vec<Processor>);

impl AiProcessors {
    pub(crate) fn new(config: &AiConfig) -> Self {
        let mut all = Vec::new();
        if let Some(text) = &config.text {
            all.push(
                Processor::new(
                    "ai.text",
                    host_of(&text.base_url).unwrap_or_else(|| text.provider.name().to_owned()),
                    ProcessorService::Ai,
                )
                .data([data_kind::FREE_TEXT, data_kind::NAME, data_kind::EMAIL])
                .subjects(["customers", "staff"])
                .country(text.country.as_deref())
                .purpose(
                    "Generating text the tenant's AI features ask for (drafts, summaries, answers)",
                ),
            );
        }
        if let Some(embedding) = &config.embedding {
            all.push(
                Processor::new(
                    "ai.embedding",
                    host_of(&embedding.base_url).unwrap_or_else(|| "embeddings".to_owned()),
                    ProcessorService::Ai,
                )
                .data([data_kind::FREE_TEXT])
                .subjects(["customers"])
                .country(embedding.country.as_deref())
                .purpose("Turning text into vectors for search and recommendations"),
            );
        }
        AiProcessors(all)
    }
}

#[autoxide_kernel::async_trait]
impl DataProcessors for AiProcessors {
    async fn processors(&self, _tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        Ok(self.0.clone())
    }
}
