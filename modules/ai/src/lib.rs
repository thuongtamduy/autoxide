//! Module `ai`: tầng kết nối AI cho mọi module.
//!
//! Công bố `dyn TextModel` (sinh kết quả có cấu trúc) và `dyn Embedder` (embedding) của
//! `autoxide_kernel::unstable::ai`. Hai adapter sinh chữ: `anthropic` (Messages API) và `openai` (Chat
//! Completions — OpenAI, Gemini, Ollama, vLLM…); embedding theo dạng `/embeddings`. Mặc định tắt:
//! module vẫn công bố bản "đã tắt" để module khác không phải rẽ nhánh. Hạn mức token mỗi ngày đếm
//! trong bảng `ai_usage`.

pub mod api;
mod config;
mod embedding;
mod errors;
mod http;
mod migration;
mod processors;
mod providers;
mod service;
mod usage;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::ai::{Capabilities, Embedder, TextModel};
use autoxide_kernel::unstable::tenancy::Relocation;

use crate::config::{AiConfig, Provider};
use crate::service::{Embeddings, Text};
use crate::usage::UsageBook;

/// Module `ai`, để binary đăng ký trong `crates/app/src/modules.rs` — TRƯỚC các module dùng AI.
pub fn module() -> impl Module {
    AiModule::default()
}

#[derive(Default)]
struct AiModule {
    /// Có sau `configure`.
    config: Option<AiConfig>,
}

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for AiModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "ai",
            "Connection to AI models (text generation and embeddings) for every module; off by default.",
        )
        .migrations(migration::all)
        .records([RecordInfo::of::<usage::entity::AiUsage>()])
        .tenant_settings([service::TENANT_API_KEY, service::TENANT_MODEL])
        .permissions([http::AI_VIEW])
        .limits([usage::DAILY_TOKENS])
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([Schedule::new(usage::PRUNE, usage::PRUNE, Duration::from_secs(24 * 3600))])
        // Tách / gộp khách (bước 38): số đếm là dữ liệu tạm, không chép.
        .relocation(Relocation::new().ephemeral(&["ai_usage"]))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(AiConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `ai` started before it was configured"))?;
        let book =
            Arc::new(UsageBook::new(config.daily_token_limit).with_entitlements(context.kernel()?));
        let (provider, capabilities): (Option<Arc<dyn providers::Provider>>, Capabilities) =
            match &config.text {
                None => (None, Capabilities::default()),
                Some(text) => {
                    let provider: Arc<dyn providers::Provider> = match text.provider {
                        Provider::Anthropic => Arc::new(providers::Anthropic::new(text)?),
                        Provider::OpenAi => Arc::new(providers::OpenAi::new(text)?),
                    };
                    tracing::info!(provider = text.provider.name(), model = %text.model, "AI text generation is on");
                    let capabilities =
                        Capabilities::enabled(text.provider.name().to_owned(), text.model.clone())
                            .images(text.images);
                    (Some(provider), capabilities)
                }
            };
        let client = match &config.embedding {
            None => None,
            Some(embedding) => {
                tracing::info!(model = %embedding.model, dimensions = embedding.dimensions, "AI embeddings are on");
                Some(embedding::OpenAiEmbeddings::new(embedding)?)
            }
        };
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(
            processors::AiProcessors::new(&config),
        ))?;
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?;
        let tenant_override =
            config.text.clone().map(|text| service::TenantOverride::new(text, settings));
        let text = Arc::new(Text { provider, capabilities, book: book.clone(), tenant_override });
        let embeddings = Arc::new(Embeddings { client, book: book.clone() });
        context.provide::<dyn TextModel>(text.clone())?;
        context.provide::<dyn Embedder>(embeddings.clone())?;
        let status = Arc::new(http::Status { text, embeddings, book: book.clone() });
        context.job(JobRegistration::new(
            usage::PRUNE,
            Arc::new(usage::Prune { book, days: config.usage_retention_days }),
        ))?;
        context.tools(http::tools(&status))?;
        context.routes(http::routes(status))?;
        Ok(())
    }
}
