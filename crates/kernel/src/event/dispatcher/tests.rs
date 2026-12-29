use super::*;

use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
use crate::event::EventHandler;
use crate::tenancy::{TenancyConfig, TenantContext};
use autoxide_testkit::TestDatabase;

// Bên nhận chờ `wait` rồi nhận.
struct Sleeper(Duration);

#[async_trait::async_trait]
impl EventHandler for Sleeper {
    async fn handle(&self, _event: &Delivered) -> Result<(), Error> {
        tokio::time::sleep(self.0).await;
        Ok(())
    }
}

// Hết thời gian của lượt: bên đang chạy bị cắt (một lần lỗi), bên sau chưa tới lượt (`NotReached`, thử lại
// ngay không tính lần thử); bên trước đã nhận thì không có trong danh sách.
#[tokio::test]
async fn het_thoi_gian_luot_ben_sau_chua_toi_luot() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let config = reader.finish(config).unwrap().0;
        let database = Database::connect(&config).await.unwrap();
        let registry = crate::host::tenancy::registry(database.clone(), TenancyConfig::default());
        let quick: Arc<dyn EventHandler> = Arc::new(Sleeper(Duration::ZERO));
        let stuck: Arc<dyn EventHandler> = Arc::new(Sleeper(Duration::from_secs(30)));
        let subscriptions = vec![
            ("first", Subscription::new("notes.note_created", quick.clone())),
            ("stuck", Subscription::new("notes.note_created", stuck)),
            ("later", Subscription::new("notes.note_created", quick)),
        ];
        let dispatcher =
            Dispatcher::new(registry, vec!["notes"], subscriptions, Arc::new(Notify::new()));
        let event = Delivered::new(
            TenantContext::default_on(database),
            "notes",
            "notes.note_created",
            serde_json::json!({}),
        );

        let missed = dispatcher.fan_out(&event, Duration::from_millis(200)).await.missed;
        assert_eq!(missed.len(), 2, "{missed:?}");
        assert_eq!(missed[0].0, "stuck");
        assert!(
            matches!(&missed[0].1, Missed::Failed(error) if error.contains("took longer")),
            "{missed:?}"
        );
        assert_eq!(missed[1], ("later", Missed::NotReached));
    })
    .await
    .unwrap();
}

/// Event bản 0.9 ghi bằng uỷ quyền, chưa giao lúc nâng cấp, không được đọc thành "vào thẳng".
#[test]
fn event_cu_vao_bang_uy_quyen_khong_thanh_vao_thang() {
    let access = access_of(Some("delegation"), Some(Uuid::from_u128(1)));
    assert_ne!(access, crate::access::AccessPath::Direct);
}
