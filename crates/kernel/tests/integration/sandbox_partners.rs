//! Bộ bọc sandbox của các hợp đồng đối tác còn lại (SMS, web push, đẩy di động): khách không có trong sổ (vd job
//! còn sót của một sandbox đã xoá) bị từ chối với `tenant_not_found` và KHÔNG tới bên gửi thật; khách thật vẫn tới
//! bên gửi như cũ. Bên module nhận qua `context.require` chính là bản đã bọc. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::push::{
    DeviceToken, MobilePushSender, PushContent, WebPushSender, WebPushSubscription,
};
use autoxide_kernel::unstable::sms::{SmsMessage, SmsPurpose, SmsSender};
use autoxide_testkit::{
    FakeMobilePushSender, FakeSmsSender, FakeWebPushSender, TestApp, TestDatabase,
};

fn sms(tenant: TenantId) -> SmsMessage {
    let to = PhoneNumber::parse("+84901234567", "84").unwrap();
    SmsMessage::new(tenant, to, "Your code is 123456", SmsPurpose::Otp, "otp-1")
}

#[tokio::test]
async fn khach_khong_co_trong_so_khong_toi_doi_tac_that() {
    TestDatabase::run(async |test| {
        let (sms_fake, web_fake, mobile_fake) = (
            Arc::new(FakeSmsSender::new()),
            Arc::new(FakeWebPushSender::new()),
            Arc::new(FakeMobilePushSender::new()),
        );
        let app = TestApp::builder(test)
            .provide::<dyn SmsSender>(sms_fake.clone())
            .provide::<dyn WebPushSender>(web_fake.clone())
            .provide::<dyn MobilePushSender>(mobile_fake.clone())
            .tenant("acme")
            .build()
            .await
            .unwrap();
        let (sms_sender, web, mobile) = (
            app.api::<dyn SmsSender>().unwrap(),
            app.api::<dyn WebPushSender>().unwrap(),
            app.api::<dyn MobilePushSender>().unwrap(),
        );
        let missing = TenantId::from_uuid(uuid::Uuid::now_v7());
        let subscription = WebPushSubscription::new("https://push.example.com/x", "key", "auth");
        let device = DeviceToken::new("android", "token-1", "app");
        let content = PushContent::new("Hi", "Hello", None, "ref-1");

        let refused = sms_sender.send(sms(missing)).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
        let refused = web.send(missing, &subscription, &content).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
        let refused = mobile.send(missing, &device, &content).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_not_found");
        assert!(sms_fake.sent.lock().unwrap().is_empty(), "the real SMS sender was called");
        assert!(web_fake.sent.lock().unwrap().is_empty(), "the real web push was called");
        assert!(mobile_fake.sent.lock().unwrap().is_empty(), "the real mobile push was called");

        // Khách có trong sổ vẫn đi tới bên gửi như cũ.
        let acme = app.tenant("acme").await.unwrap().id();
        sms_sender.send(sms(acme)).await.unwrap();
        web.send(acme, &subscription, &content).await.unwrap();
        mobile.send(acme, &device, &content).await.unwrap();
        assert_eq!(sms_fake.sent.lock().unwrap().len(), 1);
        assert_eq!(web_fake.sent.lock().unwrap().len(), 1);
        assert_eq!(mobile_fake.sent.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}
