//! Nhập lại một bộ từng nhập: chỉ bộ ĐANG DÙNG là "đã nhập"; bộ bị thay thì nhập lại được. Và job tự nhập làm nốt phần
//! lượt trước bỏ dở. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::TestDatabase;

use super::mapping::{import as import_mapping, small};
use super::{FIRST, SECOND, all, app, codes, import, manifest};
use crate::entity::{Dataset, MappingSet, UnitMapping};
use crate::import::{holds, import_bundled, parse};
use crate::mapping::{BUNDLED, MappingFilter};
use crate::service::AddressService;

async fn communes(service: &AddressService, province: &str, as_of: &str) -> Vec<String> {
    let page = service.communes("VN", province, Some(as_of), &all()).await.unwrap();
    codes(&page).into_iter().map(str::to_owned).collect()
}

async fn datasets(service: &AddressService) -> u64 {
    u64::try_from(service.control.read_latest().find::<Dataset>().count().await.unwrap()).unwrap()
}

/// Bộ đính chính cùng ngày sai thì nhập lại bộ trước: danh mục quay về đúng như cũ, bộ đó lại là bộ đang dùng.
#[tokio::test]
async fn nhap_lai_bo_truoc_de_bo_ban_dinh_chinh() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let first = import(&service, FIRST, "2025-07-01").await;
        let etag = service.version("VN", "2025-08-01").await.unwrap();
        assert!(import(&service, SECOND, "2025-07-01").await.changed);
        assert_eq!(communes(&service, "79", "2025-08-01").await, ["26999"]);

        let back = import(&service, FIRST, "2025-07-01").await;
        assert!(back.changed);
        assert_eq!(back.dataset_id, first.dataset_id);
        assert_eq!(communes(&service, "79", "2025-08-01").await, ["26734"]);
        let page = service.communes("VN", "01", None, &all()).await.unwrap();
        assert!(page.data.iter().any(|unit| unit.name == "Xã Đông Anh"), "{page:?}");
        assert_eq!(service.latest("VN").await.unwrap().unwrap().id, first.dataset_id);
        // Dữ liệu như cũ thì `ETag` như cũ.
        assert_eq!(service.version("VN", "2025-08-01").await.unwrap(), etag);
        assert!(!import(&service, FIRST, "2025-07-01").await.changed);
        // Đổi qua lại không sinh thêm dòng bộ.
        assert!(import(&service, SECOND, "2025-07-01").await.changed);
        assert_eq!(datasets(&service).await, 2);
    })
    .await
    .unwrap();
}

/// Danh mục quay về đúng như một bộ cũ từ một ngày mới là một bộ mới; nhập bộ cũ với ngày cũ của nó thì báo lỗi, không
/// báo "không đổi" như thể nó đang được dùng.
#[tokio::test]
async fn noi_dung_cu_voi_ngay_moi_la_bo_moi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let sha = autoxide_kernel::secret::sha256(FIRST);
        let rows = parse(FIRST).unwrap();
        let older = service.import(&manifest("2025-07-01"), &rows, &sha).await.unwrap_err();
        assert_eq!(older.code(), "address.import_older");

        assert!(import(&service, FIRST, "2026-06-01").await.changed);
        for (as_of, expected) in
            [("2025-12-31", "26734"), ("2026-05-31", "26999"), ("2026-06-01", "26734")]
        {
            assert_eq!(communes(&service, "79", as_of).await, [expected], "{as_of}");
        }
        assert!(holds(&service.latest("VN").await.unwrap().unwrap(), &sha));
        assert!(!import(&service, FIRST, "2026-06-01").await.changed);
        assert_eq!(datasets(&service).await, 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_lai_bang_doi_truoc_do() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let old = small();
        let fixed = old.replace("Trúc Bạch", "Trúc Bạch (sai)");
        assert!(import_mapping(&service, &old).await.changed);
        let etag = service.mapping_version("VN").await.unwrap();
        assert!(import_mapping(&service, &fixed).await.changed);
        assert_ne!(service.mapping_version("VN").await.unwrap(), etag);
        assert!(import_mapping(&service, &old).await.changed);
        assert_eq!(service.mapping_version("VN").await.unwrap(), etag);
        assert!(!import_mapping(&service, &old).await.changed);
        let page = service.mappings("VN", &MappingFilter::default(), &all()).await.unwrap();
        assert_eq!(page.data.len(), 6);
        assert!(
            page.data.iter().all(|row| row.old_commune_name.as_deref() != Some("Trúc Bạch (sai)"))
        );
    })
    .await
    .unwrap();
}

/// Lượt đầu nhập xong danh mục rồi hỏng trước bảng đổi: lượt job sau nhập nốt bảng đổi, lượt sau nữa không làm gì.
#[tokio::test]
async fn job_nhap_not_bang_doi_con_thieu() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        for (manifest, sha, units) in crate::import::bundled_sets().unwrap() {
            service.import(&manifest, &parse(units).unwrap(), &sha).await.unwrap();
        }
        assert!(service.current_mapping("VN").await.unwrap().is_none());
        app.run_jobs().await.unwrap();
        let set = service.current_mapping("VN").await.unwrap().unwrap();
        assert_eq!(set.sha256, autoxide_kernel::secret::sha256(BUNDLED.1));
        let read = service.control.read_latest();
        assert_eq!(read.find::<UnitMapping>().count().await.unwrap(), i64::from(set.row_count));
        app.run_jobs().await.unwrap();
        assert_eq!(service.current_mapping("VN").await.unwrap().unwrap().id, set.id);
    })
    .await
    .unwrap();
}

/// Lệnh nhập bộ đóng gói không đè thứ người vận hành đã nhập đích danh: bộ đính chính cùng ngày, bảng đổi tải sau.
#[tokio::test]
async fn bo_dong_goi_khong_de_ban_nguoi_van_hanh_nhap() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import_bundled(&service).await.unwrap();
        let (bundled, _) = crate::import::bundled().unwrap();
        assert!(import(&service, SECOND, &bundled.effective_from).await.changed);
        assert!(import_mapping(&service, &small()).await.changed);
        let sets = async || {
            let mapping = service.current_mapping("VN").await.unwrap().unwrap();
            (service.latest("VN").await.unwrap().unwrap().id, mapping.id)
        };
        let before = sets().await;
        for line in import_bundled(&service).await.unwrap() {
            assert!(line.contains("already imported") || line.starts_with("Skipped"), "{line}");
        }
        assert_eq!(sets().await, before);
        // Bảng đổi của người vận hành có trước, chưa từng nhập bảng đóng gói: cũng không đè.
        let tx = service.control.begin_write().await.unwrap();
        let bundled = autoxide_kernel::secret::sha256(BUNDLED.1);
        tx.delete::<MappingSet>().filter(MappingSet::SHA256.eq(bundled)).exec().await.unwrap();
        tx.commit().await.unwrap();
        import_bundled(&service).await.unwrap();
        assert_eq!(sets().await, before);
    })
    .await
    .unwrap();
}
