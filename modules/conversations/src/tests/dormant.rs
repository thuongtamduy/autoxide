//! Chế độ nghỉ (bước 70 P9): `conversations` có trong chương trình nhưng đang tắt vẫn góp phần vào bản xuất dữ
//! liệu cá nhân và vẫn ẩn danh hoá phía người mua khi tài khoản bị xoá — bảng của nó còn từ hồi module chạy.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::storage::{Storage, TenantStorage};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// App có `conversations` nhưng tắt, cùng bảng của `conversations` ở database chính như hồi nó còn chạy.
async fn dormant_app(test: &TestDatabase) -> (TestApp, TenantContext) {
    let app = TestApp::builder(test).module_turned_off(crate::module()).build().await.unwrap();
    assert!(app.modules().inactive().iter().any(|module| module.name == "conversations"));
    assert!(
        app.modules().user_deleted_receivers().contains(&"conversations"),
        "{:?}",
        app.modules().user_deleted_receivers()
    );
    let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
    migrator.up(app.database()).await.unwrap();
    let tenant = app.default_tenant();
    (app, tenant)
}

/// Ghi dòng `row` của khách `tenant` (như hồi module còn chạy).
async fn insert<R: autoxide_kernel::db::Record>(tenant: &TenantContext, row: R)
where
    R::Scope: autoxide_kernel::db::AcceptedBy<autoxide_kernel::db::InTenant>,
{
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction.insert(row).exec().await.unwrap();
    transaction.commit().await.unwrap();
}

fn user_deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    Delivered::new(tenant.clone(), "auth", USER_DELETED.to_owned(), json!({"before": {"id": user}}))
}

#[tokio::test]
async fn module_tat_van_xuat_va_xoa_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (app, tenant) = dormant_app(test).await;
        let user = Uuid::now_v7();
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let thread = crate::entity::thread::Model {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            customer_user_id: Some(user),
            subject: Some("Size question".into()),
            status: "open".into(),
            assignee_user_id: None,
            open_key: Some(format!("{user}")),
            unread_customer: 0,
            unread_staff: 0,
            auto_reply_paused: false,
            auto_replies_in_row: 0,
            needs_agent: false,
            ticket_id: None,
            draft_reply: None,
            draft_for: None,
            locale: None,
            last_message_at: now,
            closed_at: None,
            notify_customer_from: None,
            notify_staff_from: None,
            created_at: now,
            updated_at: now,
        };
        insert(&tenant, thread).await;

        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["conversations"][0]["subject"], "Size question", "{exported:?}");

        // Một cuộc gọi có bản ghi âm trong kho.
        let call_id = Uuid::now_v7();
        let key = format!("conversations/recordings/{call_id}");
        let call = crate::entity::call::Model {
            id: call_id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            thread_id: id,
            callback_id: None,
            direction: "inbound".into(),
            status: "completed".into(),
            provider: "fake".into(),
            provider_call_id: None,
            agent_user_id: None,
            caller_user_id: Some(user),
            started_at: Some(now),
            answered_at: Some(now),
            ended_at: Some(now),
            duration_seconds: Some(30),
            recording_enabled: true,
            recording_ack_at: Some(now),
            // Còn bản ghi ở nhà cung cấp mà không bộ nối thoại nào bật.
            provider_recording_id: Some("rec-dormant".into()),
            recording_ref: Some(key.clone()),
            recording_expires_at: None,
            created_at: now,
            updated_at: now,
        };
        insert(&tenant, call).await;
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let store = TenantStorage::new(storage.clone(), &tenant);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"audio"))]);
        store.put(&key, Box::pin(body)).await.unwrap();

        // Không có kho: không báo xong — lỗi để event được thử lại, bản ghi còn nguyên.
        let deleted = user_deleted(&tenant, user);
        let tenants = app.tenant_directory(&super::manifest());
        let blind = crate::privacy::DormantPrivacy { tenants: tenants.clone(), voice: Vec::new() };
        let reason = &crate::cross_tenant::DELETED_ACCOUNT_RECORDINGS;
        assert!(tenants.shared_file_store(reason).unwrap().is_none());
        assert!(blind.handle(&deleted).await.is_err());
        assert!(store.get(&key).await.unwrap().is_some());

        // Có kho (của `files` đang bật hay `files` "nghỉ"): xoá cả bản ghi; cuộc trò chuyện bỏ liên kết với
        // người mua và đóng lại; nhận lại event cũng vậy.
        let eraser = crate::voice::recordings::RecordingEraser::Dormant {
            storage: Some(storage.clone()),
            voice: &[],
        };
        crate::privacy::forget_for_test(&eraser, &tenant, user).await.unwrap();
        crate::privacy::forget_for_test(&eraser, &tenant, user).await.unwrap();
        assert!(store.get(&key).await.unwrap().is_none(), "the recording is deleted");
        use crate::entity::call::Model as Call;
        let call = tenant
            .db()
            .read()
            .find::<Call>()
            .filter(Call::ID.eq(call_id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(call.recording_ref, None);
        // Không bộ nối nào bật: event không lỗi, dấu vết ở nhà cung cấp còn, hạn lưu về bây giờ cho job dọn theo hạn
        // (chạy khi module bật lại).
        assert_eq!(call.provider_recording_id.as_deref(), Some("rec-dormant"));
        assert!(call.recording_expires_at.is_some_and(|at| at <= Timestamp::now()));
        assert_eq!(call.caller_user_id, None);
        use crate::entity::thread::Model as Thread;
        let thread = tenant
            .db()
            .read()
            .find::<Thread>()
            .filter(Thread::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(thread.customer_user_id, None);
        assert_eq!(thread.status, crate::service::CLOSED);
        let exported = app.modules().personal_data().export(&tenant, user).await.unwrap();
        assert_eq!(exported["conversations"], json!([]));
    })
    .await
    .unwrap();
}

/// Khách sắp bị xoá vĩnh viễn: bản ghi còn ở nhà cung cấp thoại phải xoá ở đó trước (kernel không với tới). Thiếu
/// bộ nối thì báo lỗi và không đụng gì (xoá khách dừng, thử lại sau); có bộ nối thì xoá, bỏ `provider_recording_id`;
/// chạy lại không còn gì.
#[tokio::test]
async fn xoa_khach_xoa_ban_ghi_o_nha_cung_cap_truoc() {
    TestDatabase::run(async |test| {
        let (_app, tenant) = dormant_app(test).await;
        let now = Timestamp::now();
        let call_id = Uuid::now_v7();
        let call = crate::entity::call::Model {
            id: call_id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            thread_id: Uuid::now_v7(),
            callback_id: None,
            direction: "inbound".into(),
            status: "completed".into(),
            provider: autoxide_testkit::FAKE_VOICE_PROVIDER.into(),
            provider_call_id: None,
            agent_user_id: None,
            caller_user_id: None,
            started_at: Some(now),
            answered_at: Some(now),
            ended_at: Some(now),
            duration_seconds: Some(30),
            recording_enabled: true,
            recording_ack_at: Some(now),
            provider_recording_id: Some("rec-erase".into()),
            recording_ref: None,
            recording_expires_at: None,
            created_at: now,
            updated_at: now,
        };
        insert(&tenant, call).await;
        use crate::entity::call::Model as Call;
        let held = |tenant: TenantContext| async move {
            tenant
                .db()
                .read()
                .find::<Call>()
                .filter(Call::ID.eq(call_id))
                .one()
                .await
                .unwrap()
                .unwrap()
                .provider_recording_id
        };

        use autoxide_kernel::unstable::tenancy::BeforeTenantErased as _;
        let blind = crate::privacy::ProviderCopies { voice: Vec::new() };
        let error = blind.before_erase(&tenant).await.unwrap_err();
        assert_eq!(error.code(), "conversations.voice_provider_unavailable");
        assert_eq!(held(tenant.clone()).await.as_deref(), Some("rec-erase"));

        let fake = Arc::new(autoxide_testkit::FakeVoiceProvider::default());
        let voice: Vec<Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>> =
            vec![fake.clone()];
        let erased =
            crate::voice::recordings::erase_provider_copies(&voice, &tenant).await.unwrap();
        assert_eq!(erased, 1);
        assert!(!fake.has_recording("rec-erase"));
        assert_eq!(held(tenant.clone()).await, None);
        let again = crate::voice::recordings::erase_provider_copies(&voice, &tenant).await.unwrap();
        assert_eq!(again, 0);
    })
    .await
    .unwrap();
}

/// Cuộc gọi của khách `tenant` có bản ghi quá hạn lưu, giữ ở nhà cung cấp `provider` và (nếu có `key`) trong kho.
fn expired_call(
    tenant: &TenantContext,
    provider: &str,
    recording: &str,
    key: Option<String>,
) -> crate::entity::call::Model {
    let now = Timestamp::now();
    crate::entity::call::Model {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: tenant.id().as_uuid(),
        thread_id: Uuid::now_v7(),
        callback_id: None,
        direction: "inbound".into(),
        status: "completed".into(),
        provider: provider.into(),
        provider_call_id: None,
        agent_user_id: None,
        caller_user_id: None,
        started_at: Some(now),
        answered_at: Some(now),
        ended_at: Some(now),
        duration_seconds: Some(30),
        recording_enabled: true,
        recording_ack_at: Some(now),
        provider_recording_id: Some(recording.into()),
        recording_ref: key,
        recording_expires_at: Some(now - autoxide_kernel::time::Duration::from_hours(1)),
        created_at: now,
        updated_at: now,
    }
}

/// Module tắt vẫn dọn theo hạn (`DormantContext::retention_job`): worker chạy `conversations.purge` và
/// `conversations.purge_recordings` theo lịch của chúng ở database có bảng của `conversations` — cuộc trò chuyện quá
/// hạn lưu bị xoá, bản ghi âm quá hạn bị xoá trong kho và ở nhà cung cấp (bộ nối đang bật). Bộ nối của nhà cung cấp
/// giữ bản ghi không bật: báo lỗi, không đụng gì (thử lại sau).
#[tokio::test]
async fn module_tat_van_don_theo_han() {
    TestDatabase::run(async |test| {
        let storage: Arc<dyn Storage> = Arc::new(autoxide_testkit::MemoryStorage::default());
        let fake = Arc::new(autoxide_testkit::FakeVoiceProvider::default());
        let app = TestApp::builder(test)
            .provide::<dyn Storage>(storage.clone())
            .contribute::<dyn autoxide_kernel::unstable::voice::VoiceProvider>(fake.clone())
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `conversations`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - autoxide_kernel::time::Duration::from_hours(24 * 400);
        let thread = |id: Uuid, at: Timestamp| crate::entity::thread::Model {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            customer_user_id: None,
            subject: None,
            status: "closed".into(),
            assignee_user_id: None,
            open_key: None,
            unread_customer: 0,
            unread_staff: 0,
            auto_reply_paused: false,
            auto_replies_in_row: 0,
            needs_agent: false,
            ticket_id: None,
            draft_reply: None,
            draft_for: None,
            locale: None,
            last_message_at: at,
            closed_at: Some(at),
            notify_customer_from: None,
            notify_staff_from: None,
            created_at: at,
            updated_at: at,
        };
        let (expired, fresh) = (Uuid::now_v7(), Uuid::now_v7());
        insert(&tenant, thread(expired, old)).await;
        insert(&tenant, thread(fresh, now)).await;
        let key = format!("conversations/recordings/{}", Uuid::now_v7());
        let call = expired_call(
            &tenant,
            autoxide_testkit::FAKE_VOICE_PROVIDER,
            "rec-expired",
            Some(key.clone()),
        );
        let call_id = call.id;
        // Bản ghi có thật ở nhà cung cấp (bộ nối giả): job phải xoá ở đó.
        let held_at_provider = format!("rec-{call_id}");
        fake.emit(call_id, autoxide_kernel::unstable::voice::CallStatus::Completed, Some(30), true);
        assert!(fake.has_recording(&held_at_provider));
        let call = crate::entity::call::Model {
            thread_id: fresh,
            provider_recording_id: Some(held_at_provider.clone()),
            ..call
        };
        insert(&tenant, call).await;
        let store = TenantStorage::new(storage.clone(), &tenant);
        let body = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"audio"))]);
        store.put(&key, Box::pin(body)).await.unwrap();
        // Còn ở nhà cung cấp mà chưa có hạn lưu (job tải về chưa chạy trước khi module tắt), cuộc gọi kết thúc quá
        // hạn lưu bản ghi (mặc định 90 ngày): cũng bị xoá.
        let unfetched = crate::entity::call::Model {
            ended_at: Some(old),
            recording_expires_at: None,
            ..expired_call(&tenant, autoxide_testkit::FAKE_VOICE_PROVIDER, "rec-unfetched", None)
        };
        let unfetched_id = unfetched.id;
        insert(&tenant, unfetched).await;
        // Cuộc gọi không còn bản ghi của cuộc trò chuyện quá hạn: đi cùng cuộc trò chuyện.
        let plain = crate::entity::call::Model {
            thread_id: expired,
            provider_recording_id: None,
            recording_expires_at: None,
            ..expired_call(&tenant, autoxide_testkit::FAKE_VOICE_PROVIDER, "unused", None)
        };
        let plain_id = plain.id;
        insert(&tenant, plain).await;

        let worker = app.modules().worker(1).unwrap();
        assert!(!worker.modules().contains(&"conversations"));
        while worker.run_once().await.unwrap() > 0 {}
        use autoxide_kernel::job::JobStatus;
        let done = worker.list("conversations", JobStatus::Completed, 10).await.unwrap();
        for kind in [crate::privacy::PURGE, crate::voice::recordings::PURGE_RECORDINGS] {
            assert!(done.iter().any(|job| job.kind == kind), "{kind}: {done:?}");
        }
        assert!(worker.list("conversations", JobStatus::Failed, 10).await.unwrap().is_empty());

        use crate::entity::call::Model as Call;
        use crate::entity::thread::Model as Thread;
        let read = tenant.db().read();
        let left: Vec<Uuid> =
            read.find::<Thread>().all().await.unwrap().into_iter().map(|row| row.id).collect();
        assert_eq!(left, vec![fresh]);
        assert!(store.get(&key).await.unwrap().is_none(), "the expired recording is deleted");
        let row = read.find::<Call>().filter(Call::ID.eq(call_id)).one().await.unwrap().unwrap();
        assert_eq!((row.recording_ref, row.provider_recording_id), (None, None));
        assert_eq!(row.recording_expires_at, None);
        assert!(!fake.has_recording(&held_at_provider), "deleted at the provider too");
        // Dòng không có cuộc trò chuyện (đã đi): xoá bản ghi xong thì dòng đi theo.
        assert!(
            read.find::<Call>().filter(Call::ID.eq(unfetched_id)).one().await.unwrap().is_none()
        );
        assert!(read.find::<Call>().filter(Call::ID.eq(plain_id)).one().await.unwrap().is_none());
        // Module tắt không ghi event (không ai giao event của nó).
        let all = autoxide_testkit::all_tenants(app.database());
        let events = all
            .read()
            .sql("SELECT name FROM conversations_events")
            .all::<(String,)>()
            .await
            .unwrap();
        assert!(events.is_empty(), "{events:?}");

        // Nhà cung cấp mà không bộ nối nào bật: lỗi (thử lại), dấu vết còn nguyên.
        let stranded = expired_call(&tenant, "elsewhere", "rec-stranded", None);
        let stranded_id = stranded.id;
        insert(&tenant, stranded.clone()).await;
        let voice: Vec<Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>> =
            vec![fake.clone()];
        let eraser = crate::voice::recordings::RecordingEraser::Dormant {
            storage: Some(storage.clone()),
            voice: &voice,
        };
        let error = eraser.purge(&tenant, &stranded).await.unwrap_err();
        assert_eq!(error.code(), "conversations.voice_provider_unavailable");
        let row =
            read.find::<Call>().filter(Call::ID.eq(stranded_id)).one().await.unwrap().unwrap();
        assert_eq!(row.provider_recording_id.as_deref(), Some("rec-stranded"));
        assert_eq!(
            row.recording_expires_at, stranded.recording_expires_at,
            "the expiry is not pushed"
        );
    })
    .await
    .unwrap();
}
