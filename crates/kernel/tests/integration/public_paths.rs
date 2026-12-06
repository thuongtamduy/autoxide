//! Đường dẫn công khai của kernel (đặc tả 32 A2): module ở repo riêng viết
//! `autoxide_kernel::<module>::<kiểu>`. File bên trong kernel được xếp theo nhóm riêng tư
//! (`contracts/`, `data/`, `security/`, `ops/`, `values/`), nhưng đường dẫn công khai thì không đổi.
//! Test này `use` mọi module công khai cùng một kiểu tiêu biểu của nó: mất đường dẫn nào là lỗi
//! biên dịch. Hạng thử nghiệm nằm ở `autoxide_kernel::unstable::…` (feature `unstable`;
//! test của kernel có nó qua `autoxide-testkit`). Hạng nội bộ ở `autoxide_kernel::host::…` (feature `host`, cũng qua
//! testkit): `backup`, `transfer` không còn ở đường ổn định.

#![allow(unused_imports)]

use autoxide_kernel::access::Permission;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::host::backup::BackupManifest;
use autoxide_kernel::host::config::{LogConfig, render_env_example};
use autoxide_kernel::host::job::ClaimRequest;
use autoxide_kernel::host::migration::{MigrationLock, RollbackPlan, pending_error};
use autoxide_kernel::host::module::Selection;
use autoxide_kernel::host::tenancy::{NewPlacement, Placements, UpgradeRun};
use autoxide_kernel::host::testing::all_tenants;
use autoxide_kernel::host::transfer::TransferError;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::Job;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::module::Module;
use autoxide_kernel::money::Currency;
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::response::Data;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::setup::SetupStep;
use autoxide_kernel::telemetry::propagate;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, ParseError as TimeParseError, Timestamp};
use autoxide_kernel::tls::install_crypto_provider;
use autoxide_kernel::unstable::ai::TextModel;
use autoxide_kernel::unstable::analytics::AnalyticsCatalog;
use autoxide_kernel::unstable::antispam::AntispamConfig;
use autoxide_kernel::unstable::automation::AutomationDirectory;
use autoxide_kernel::unstable::blocks::BlockData;
use autoxide_kernel::unstable::bulk::BulkAction;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::connections::ConnectionProbe;
use autoxide_kernel::unstable::csv::{CsvError, line, read, write};
use autoxide_kernel::unstable::custom_fields::CustomFields;
use autoxide_kernel::unstable::db::{Sql, SqlQueries};
use autoxide_kernel::unstable::doctor::CHECK_TIMEOUT;
use autoxide_kernel::unstable::einvoice::EInvoiceProvider;
use autoxide_kernel::unstable::email::MAX_LENGTH as EMAIL_MAX_LENGTH;
use autoxide_kernel::unstable::event::Dispatcher;
use autoxide_kernel::unstable::event::EventCatalog;
use autoxide_kernel::unstable::find::FinderSource;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::identity::IdentityVerifier;
use autoxide_kernel::unstable::ip_hash::prefix;
use autoxide_kernel::unstable::job::{Worker, runs};
use autoxide_kernel::unstable::list_exports::ExportSource;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::moderation::TARGET_RESTRICTED;
use autoxide_kernel::unstable::module::{Modules, navigation::Navigation};
use autoxide_kernel::unstable::payment::PaymentGateway;
use autoxide_kernel::unstable::public_url::PublicUrl;
use autoxide_kernel::unstable::push::{MobilePushSender, WebPushSender};
use autoxide_kernel::unstable::reasons::ReasonList;
use autoxide_kernel::unstable::reference::MAX_LENGTH as REFERENCE_MAX_LENGTH;
use autoxide_kernel::unstable::report::FactSource;
use autoxide_kernel::unstable::resolve::CodeResolver;
use autoxide_kernel::unstable::resource::ResourceResolver;
use autoxide_kernel::unstable::search::normalize;
use autoxide_kernel::unstable::slug::{MAX_LENGTH, from_title, is_valid, with_suffix};
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::store::StorePurchases;
use autoxide_kernel::unstable::suggest::SuggestSource;
use autoxide_kernel::unstable::summary::SummaryMetric;
use autoxide_kernel::unstable::sync::SyncLog;
use autoxide_kernel::unstable::tags::TagIndex;
use autoxide_kernel::unstable::task::TaskArgument;
use autoxide_kernel::unstable::template::TemplateEngine;
use autoxide_kernel::unstable::tenancy::distribution::Distributor;
use autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy;
use autoxide_kernel::unstable::tenancy::{
    DEFAULT_TENANT, DatabaseRegistry, Relocation, Site, TenantDomains,
};
use autoxide_kernel::unstable::texts::OverridableText;
use autoxide_kernel::unstable::throttle::Outcome;
use autoxide_kernel::unstable::tokens::Issued;
use autoxide_kernel::unstable::usages::ReferenceSource;
use autoxide_kernel::unstable::voice::VoiceProvider;
use autoxide_kernel::unstable::work::WorkSource;
use autoxide_kernel::unstable::zns::ZnsSender;
use autoxide_kernel::version::etag;

#[test]
fn moi_duong_dan_cong_khai_cua_kernel_con_nguyen() {
    // Dùng vài thứ để chắc chúng là đúng thứ được kỳ vọng, không chỉ trùng tên.
    install_crypto_provider();
    let permission = Permission::new("notes.read", "Read notes.");
    assert_eq!(permission.name(), "notes.read");
}
