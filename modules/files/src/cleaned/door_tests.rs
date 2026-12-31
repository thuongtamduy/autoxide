//! Mọi đường mà người chưa đăng nhập (hay chưa được xem file) lấy được một ảnh đều phát bản đã bỏ nơi chụp, với độ dài,
//! `ETag`, `Range` của đúng bản đó; người có quyền tải nhận bản gốc từng byte. Cả hai database.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase, TestResponse};
use bytes::Bytes;
use futures_util::TryStreamExt as _;
use serde_json::json;
use uuid::Uuid;

use super::tests::{SECRET, holds, jpeg, png, svg, tells, webp};
use crate::api::{Attachments, EvidenceStore, Files, RecordKey, Which};
use crate::entity::FileRow;
use crate::range::RangeRequest;
use crate::testing::{no_limits, service_on, upload, upload_http};

const PSD: &[u8] = b"8BPS\0\x01 SECRET-PLACE";

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
    let all = ["files.upload", "files.share", "files.share_permanent"];
    TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
        .user("ada", 0xada, &all)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn uploaded(app: &TestApp, kind: &str, content: &[u8]) -> String {
    let (status, body) = upload_http(app, "ada", "photo", kind, content).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().to_owned()
}

fn refused(answer: &TestResponse) -> (StatusCode, String) {
    (answer.status_code(), answer.json()["code"].as_str().unwrap_or_default().to_owned())
}

async fn share(app: &TestApp, id: &str) -> TestResponse {
    let path = format!("/api/v1/files/{id}/share-links");
    app.post(&path).token("ada").json(json!({"permanent": true})).send().await.unwrap()
}

#[tokio::test]
async fn moi_duong_cong_khai_phat_ban_sach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (kind, source) in [
            ("image/jpeg", jpeg(6)),
            ("image/png", png(6)),
            ("image/webp", webp(6)),
            ("image/svg+xml", svg()),
        ] {
            let id = uploaded(&app, kind, &source).await;
            let file = format!("/api/v1/files/{id}");
            let content = format!("{file}/content");
            let public = app.put(&format!("{file}/public")).token("ada").send().await.unwrap();
            let link = app.get(&format!("{file}/download-url")).token("ada").send().await.unwrap();
            let url = |answer: TestResponse| {
                assert!(answer.status_code().is_success(), "{}", answer.text());
                answer.json()["data"]["url"].as_str().unwrap().to_owned()
            };
            let doors =
                [(url(public), false), (url(share(&app, &id).await), true), (url(link), true)];

            // Người có quyền: đúng từng byte.
            let original = app.get(&content).token("ada").send().await.unwrap();
            assert_eq!(original.body(), source, "{kind}");
            for (door, ranges) in doors {
                let got = app.get(&door).send().await.unwrap();
                assert_eq!(got.status_code(), StatusCode::OK, "{door}: {}", got.text());
                assert!(!tells(got.body()), "{kind} {door}");
                assert_eq!(got.header("content-type"), kind);
                assert_eq!(got.header("content-length"), got.body().len().to_string());
                let etag = got.header("etag").to_owned();
                assert_ne!(etag, original.header("etag"));
                let head = app.request(Method::HEAD, &door).send().await.unwrap();
                assert_eq!(head.header("content-length"), got.header("content-length"));
                assert_eq!(head.header("etag"), etag);
                let same = app.get(&door).header("if-none-match", &etag).send().await.unwrap();
                assert_eq!(same.status_code(), StatusCode::NOT_MODIFIED);
                // Cache còn giữ bản gốc từ trước (theo `ETag` cũ) thì phải lấy lại.
                let stale = original.header("etag");
                let fresh = app.get(&door).header("if-none-match", stale).send().await.unwrap();
                assert_eq!(fresh.body(), got.body());
                if !ranges {
                    continue;
                }
                let size = got.body().len();
                for (start, end) in [(0, 1), (1, 40), (size / 2, size - 1), (size - 1, size - 1)] {
                    let range = format!("bytes={start}-{end}");
                    let part = app.get(&door).header("range", &range).send().await.unwrap();
                    assert_eq!(part.status_code(), StatusCode::PARTIAL_CONTENT);
                    assert_eq!(part.body(), &got.body()[start..=end], "{kind} {range}");
                    assert_eq!(part.header("content-range"), format!("bytes {start}-{end}/{size}"));
                }
                let beyond = format!("bytes={size}-");
                let beyond = app.get(&door).header("range", &beyond).send().await.unwrap();
                assert_eq!(beyond.status_code(), StatusCode::RANGE_NOT_SATISFIABLE);
                assert_eq!(beyond.header("content-range"), format!("bytes */{size}"));
            }
        }
    })
    .await
    .unwrap();
}

/// Ảnh không bỏ được nơi chụp: không công khai, không chia sẻ, không cấp địa chỉ; đã công khai từ trước thì địa chỉ đóng.
/// Người có quyền vẫn tải bản gốc.
#[tokio::test]
async fn anh_khong_lam_sach_duoc_thi_khong_ra_ngoai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = uploaded(&app, "image/vnd.adobe.photoshop", PSD).await;
        let file = format!("/api/v1/files/{id}");
        let conflict = (StatusCode::CONFLICT, "files.location_not_removable".to_owned());
        let publish = app.put(&format!("{file}/public")).token("ada").send().await.unwrap();
        assert_eq!(refused(&publish), conflict);
        assert_eq!(refused(&share(&app, &id).await), conflict);
        let address = app.get(&format!("{file}/download-url")).token("ada").send().await.unwrap();
        assert_eq!(refused(&address), conflict);
        let own = app.get(&format!("{file}/content")).token("ada").send().await.unwrap();
        assert_eq!(own.body(), PSD);

        // Công khai từ bản trước: dấu đã có sẵn trong database.
        let photo = uploaded(&app, "image/jpeg", &jpeg(1)).await;
        let tenant = app.tenant("default").await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let ids = [&id, &photo].map(|id| Uuid::parse_str(id).unwrap());
        let update =
            transaction.update::<FileRow>().set(FileRow::PUBLISHED_AT, Some(Timestamp::now()));
        assert_eq!(update.filter(FileRow::ID.is_in(ids)).exec().await.unwrap(), 2);
        transaction.commit().await.unwrap();
        let closed = app.get(&format!("/api/v1/files/public/{id}")).send().await.unwrap();
        let missing = (StatusCode::NOT_FOUND, "files.public_file_not_found".to_owned());
        assert_eq!(refused(&closed), missing);
        let served = app.get(&format!("/api/v1/files/public/{photo}")).send().await.unwrap();
        assert_eq!(served.status_code(), StatusCode::OK);
        assert!(!tells(served.body()));
    })
    .await
    .unwrap();
}

/// Nơi lưu cấp được link ký sẵn: ảnh còn metadata đi qua máy chủ, ảnh sạch sẵn, ảnh thu nhỏ và file khác thì đi thẳng.
#[tokio::test]
async fn link_ky_san_khong_tro_vao_anh_con_noi_chup() {
    TestDatabase::run(async |test| {
        let memory = Arc::new(MemoryStorage::default());
        let (files, database) = service_on(test, no_limits(), memory.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::with_all_permissions(Uuid::now_v7());
        let mut plain = Vec::new();
        image::ImageBuffer::from_pixel(400, 300, image::Rgb([1u8, 2, 3]))
            .write_to(&mut std::io::Cursor::new(&mut plain), image::ImageFormat::Png)
            .unwrap();
        let hidden = upload(&files, &tenant, &ada, "a.jpg", "image/jpeg", &jpeg(6)).await;
        let clean = upload(&files, &tenant, &ada, "b.png", "image/png", &plain).await;
        let other =
            upload(&files, &tenant, &ada, "c.bin", "application/octet-stream", b"\x01c").await;
        let lost = upload(&files, &tenant, &ada, "d.jpg", "image/jpeg", &jpeg(1)).await;
        files.make_variants(&tenant, clean.id).await.unwrap();
        memory.presign(true);
        let ask = async |id: Uuid, variant: Option<u32>| {
            files.download_url(&tenant, &ada, id, variant).await.unwrap().url
        };
        assert!(ask(hidden.id, None).await.starts_with("/api/v1/files/"));
        for (id, variant) in [(clean.id, None), (clean.id, Some(256)), (other.id, None)] {
            assert!(ask(id, variant).await.starts_with("memory://"), "{id}");
        }
        // Nội dung mất rồi có lại: lỗi nơi lưu không được nhớ như kết quả.
        let storage = files.storage().clone();
        let bytes: Vec<Bytes> = storage
            .get(&lost.storage_key())
            .await
            .unwrap()
            .unwrap()
            .content
            .try_collect()
            .await
            .unwrap();
        storage.delete(&lost.storage_key()).await.unwrap();
        assert!(files.cleaned(&tenant, &lost).await.is_err());
        let content = futures_util::stream::iter([Ok(Bytes::from(bytes.concat()))]);
        storage.put(&lost.storage_key(), Box::pin(content)).await.unwrap();
        assert!(files.cleaned(&tenant, &lost).await.unwrap().is_some());
    })
    .await
    .unwrap();
}

/// Bản ghi chỉ mượn ảnh công khai thì đọc được đúng thứ ai cũng tải được; bản ghi được giao ảnh đọc bản gốc.
#[tokio::test]
async fn ban_ghi_muon_anh_khong_doc_duoc_ban_goc() {
    TestDatabase::run(async |test| {
        let (files, database) = crate::testing::service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::with_all_permissions(Uuid::now_v7());
        let source = jpeg(6);
        let image = upload(&files, &tenant, &ada, "a.jpg", "image/jpeg", &source).await;
        files.publish(&tenant, &ada, image.id).await.unwrap();
        let record = |id: &str| RecordKey::new("blog.post", id).unwrap();
        let writer = Principal::new(Uuid::now_v7(), []);
        files.attach(&tenant, &writer, &record("borrows"), image.id).await.unwrap();
        files.attach(&tenant, &ada, &record("owns"), image.id).await.unwrap();
        let open = async |id: &str| {
            let opened = Attachments::open(&*files, &tenant, &record(id), image.id).await.unwrap();
            let content: Vec<Bytes> = opened.content.try_collect().await.unwrap();
            let content = content.concat();
            use sha2::Digest as _;
            assert_eq!(opened.info.size, content.len() as u64);
            assert_eq!(opened.info.sha256, crate::uploads::hex(&sha2::Sha256::digest(&content)));
            content
        };
        assert_eq!(open("owns").await, source);
        let borrowed = open("borrows").await;
        assert!(!tells(&borrowed) && holds(&source, SECRET));
        let whole = RangeRequest::default();
        let public =
            files.download_public_id(&tenant, image.id, None, &whole, |_| false).await.unwrap();
        let public: Vec<Bytes> = public.unwrap().content.unwrap().try_collect().await.unwrap();
        assert_eq!(borrowed, public.concat());
        // Chứng cứ chép từ liên kết mượn cũng vậy; từ bản ghi được giao thì là bản gốc.
        let raw =
            upload(&files, &tenant, &ada, "a.psd", "image/vnd.adobe.photoshop", b"8BPS\0\x01")
                .await;
        // Công khai từ bản trước: nay không công khai được nữa.
        let transaction = tenant.db().begin_write().await.unwrap();
        let update =
            transaction.update::<FileRow>().set(FileRow::PUBLISHED_AT, Some(Timestamp::now()));
        update.filter(FileRow::ID.eq(raw.id)).exec().await.unwrap();
        transaction.commit().await.unwrap();
        files.attach(&tenant, &writer, &record("borrows"), raw.id).await.unwrap();
        for (from, wanted) in [("borrows", &borrowed), ("owns", &source)] {
            let (giver, case) = (record(from), record(&format!("case-{from}")));
            let held = EvidenceStore::hold(
                &*files,
                &tenant,
                Actor::system(),
                (&giver, Which::All),
                &case,
                None,
            );
            let held = held.await.unwrap();
            assert_eq!(held.held, [image.id]);
            // Ảnh không làm sạch được: nêu ra là không giữ, không phải lỗi để thử lại mãi.
            assert_eq!(held.not_held, if from == "borrows" { vec![raw.id] } else { vec![] });
            let kept = EvidenceStore::open(&*files, &tenant, &case, image.id).await.unwrap();
            let size = kept.info.size;
            let content: Vec<Bytes> = kept.content.try_collect().await.unwrap();
            assert_eq!((&content.concat(), size), (wanted, wanted.len() as u64), "{from}");
        }

        // Chủ ảnh xoá tài khoản: bản ghi mượn được giao ảnh, nhưng vẫn không đọc được bản gốc. Người xem được ảnh gắn lại
        // thì mới đọc được.
        let lent = upload(&files, &tenant, &ada, "b.jpg", "image/jpeg", &source).await;
        files.publish(&tenant, &ada, lent.id).await.unwrap();
        files.attach(&tenant, &writer, &record("inherits"), lent.id).await.unwrap();
        let gone = autoxide_kernel::event::Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        autoxide_kernel::event::EventHandler::handle(&*files, &gone).await.unwrap();
        let read = async || {
            let opened = Attachments::open(&*files, &tenant, &record("inherits"), lent.id).await;
            let parts: Vec<Bytes> = opened.unwrap().content.try_collect().await.unwrap();
            parts.concat()
        };
        assert_eq!(read().await, borrowed);
        // Bản sạch lấy qua bản ghi mượn là đúng bản mà `open` đưa.
        let sent = Attachments::open_cleaned(&*files, &tenant, &record("inherits"), lent.id).await;
        let sent: Vec<Bytes> = sent.unwrap().content.try_collect().await.unwrap();
        assert_eq!(sent.concat(), borrowed);
        // Chủ thôi công khai: bản ghi mượn không lấy được cả bản sạch.
        let keeper = Principal::with_all_permissions(Uuid::now_v7());
        let taken = upload(&files, &tenant, &keeper, "c.jpg", "image/jpeg", &source).await;
        files.publish(&tenant, &keeper, taken.id).await.unwrap();
        files.attach(&tenant, &writer, &record("borrows"), taken.id).await.unwrap();
        let ask = async || {
            Attachments::open_cleaned(&*files, &tenant, &record("borrows"), taken.id).await
        };
        assert!(ask().await.is_ok());
        files.unpublish(&tenant, &keeper, taken.id).await.unwrap();
        assert_eq!(ask().await.err().unwrap().code(), "files.file_not_found");
        let manager = Principal::with_all_permissions(Uuid::now_v7());
        files.attach(&tenant, &manager, &record("inherits"), lent.id).await.unwrap();
        assert_eq!(read().await, source);
    })
    .await
    .unwrap();
}

/// Module khác lấy bản đi ra ngoài (`Files::open_cleaned`): ảnh sạch, file khác nguyên từng byte, cỡ và SHA-256 của đúng bản
/// đó; người không xem được file thì như không có; file chưa quét xong có cỡ mà không có nội dung.
#[tokio::test]
async fn module_khac_lay_ban_di_ra_ngoai() {
    TestDatabase::run(async |test| {
        let (service, database) = crate::testing::service(test, no_limits()).await;
        let files: &dyn Files = &*service;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let eve = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let pdf = [b"%PDF-1.7 ", SECRET].concat();
        let photo = upload(&service, &tenant, &ada, "a.jpg", "image/jpeg", &jpeg(6)).await;
        let paper = upload(&service, &tenant, &ada, "a.pdf", "application/pdf", &pdf).await;
        for (id, clean) in [(photo.id, true), (paper.id, false)] {
            let opened = files.open_cleaned(&tenant, &ada, id).await.unwrap();
            let content: Vec<Bytes> = opened.content.try_collect().await.unwrap();
            let content = content.concat();
            assert_eq!(!tells(&content), clean);
            assert!(clean || content == pdf);
            use sha2::Digest as _;
            assert_eq!(opened.info.sha256, crate::uploads::hex(&sha2::Sha256::digest(&content)));
            assert_eq!(opened.info.size, content.len() as u64);
            assert_eq!(files.cleaned_size(&tenant, &ada, id).await.unwrap(), opened.info.size);
            let hidden = files.open_cleaned(&tenant, &eve, id).await.err().unwrap();
            assert_eq!(hidden.code(), "files.file_not_found");
            let hidden = files.cleaned_size(&tenant, &eve, id).await.unwrap_err();
            assert_eq!(hidden.code(), "files.file_not_found");
        }
        // Bản gốc vẫn là bản gốc.
        let original = files.open(&tenant, &ada, photo.id).await.unwrap();
        let original: Vec<Bytes> = original.content.try_collect().await.unwrap();
        assert_eq!(original.concat(), jpeg(6));

        let raw = upload(&service, &tenant, &ada, "a", "image/vnd.adobe.photoshop", PSD).await;
        let opened = files.open_cleaned(&tenant, &ada, raw.id).await.err().unwrap();
        assert_eq!(opened.code(), "files.location_not_removable");
        let sized = files.cleaned_size(&tenant, &ada, raw.id).await.unwrap_err();
        assert_eq!(sized.code(), "files.location_not_removable");

        let transaction = tenant.db().begin_write().await.unwrap();
        let pending = crate::entity::SCAN_PENDING.to_owned();
        let update = transaction.update::<FileRow>().set(FileRow::SCAN_STATUS, pending);
        update.filter(FileRow::ID.eq(photo.id)).exec().await.unwrap();
        transaction.commit().await.unwrap();
        assert!(files.cleaned_size(&tenant, &ada, photo.id).await.is_ok());
        let waiting = files.open_cleaned(&tenant, &ada, photo.id).await.err().unwrap();
        assert_eq!(waiting.code(), "files.scan_pending");
    })
    .await
    .unwrap();
}

/// Job của module chủ bản ghi, không có người gọi (`Attachments::open_cleaned`): cùng bản như `Files::open_cleaned`, chỉ cho file
/// đang gắn vào đúng bản ghi đó, ở đúng khách đó.
#[tokio::test]
async fn module_lay_ban_di_ra_ngoai_theo_ban_ghi() {
    TestDatabase::run(async |test| {
        let (service, database) = crate::testing::service(test, no_limits()).await;
        let files: &dyn Attachments = &*service;
        let tenant = TenantContext::default_on(database.clone());
        let other = crate::testing::other_tenant(&database);
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let cat = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let (record, elsewhere) =
            (RecordKey::new("shop.item", 1).unwrap(), RecordKey::new("shop.item", 2).unwrap());
        let pdf = [b"%PDF-1.7 ", SECRET].concat();
        let photo = upload(&service, &tenant, &ada, "a.jpg", "image/jpeg", &jpeg(6)).await;
        let paper = upload(&service, &tenant, &ada, "a.pdf", "application/pdf", &pdf).await;
        let raw = upload(&service, &tenant, &ada, "a", "image/vnd.adobe.photoshop", PSD).await;
        let theirs = upload(&service, &other, &cat, "b.jpg", "image/jpeg", &jpeg(6)).await;
        files.attach(&other, &cat, &record, theirs.id).await.unwrap();
        let refused = async |tenant: &TenantContext, record: &RecordKey, id: Uuid| {
            let error = files.open_cleaned(tenant, record, id).await.err().unwrap();
            // Không gắn, không có: cùng một lỗi như `open`, cho cùng câu hỏi.
            if error.code() == "files.file_not_found" {
                let opened = files.open(tenant, record, id).await.err().unwrap();
                assert_eq!(opened.to_string(), error.to_string());
            }
            error.code().to_owned()
        };
        for id in [photo.id, paper.id, raw.id, theirs.id, Uuid::now_v7()] {
            assert_eq!(refused(&tenant, &record, id).await, "files.file_not_found");
        }
        for file in [&photo, &paper, &raw] {
            files.attach(&tenant, &ada, &record, file.id).await.unwrap();
        }
        for (id, clean) in [(photo.id, true), (paper.id, false)] {
            let opened = files.open_cleaned(&tenant, &record, id).await.unwrap();
            let by_person = Files::open_cleaned(&*service, &tenant, &ada, id).await.unwrap();
            assert_eq!(opened.info, by_person.info);
            let content: Vec<Bytes> = opened.content.try_collect().await.unwrap();
            let content = content.concat();
            assert_eq!(!tells(&content), clean);
            assert!(clean || content == pdf);
            use sha2::Digest as _;
            assert_eq!(opened.info.sha256, crate::uploads::hex(&sha2::Sha256::digest(&content)));
            assert_eq!(opened.info.size, content.len() as u64);
            assert_eq!(refused(&tenant, &elsewhere, id).await, "files.file_not_found");
            assert_eq!(refused(&other, &record, id).await, "files.file_not_found");
        }
        assert_eq!(refused(&tenant, &record, raw.id).await, "files.location_not_removable");
        // `open` vẫn đưa bản gốc cho bản ghi được giao file.
        let original = files.open(&tenant, &record, photo.id).await.unwrap();
        let original: Vec<Bytes> = original.content.try_collect().await.unwrap();
        assert_eq!(original.concat(), jpeg(6));

        for (status, code) in [
            (crate::entity::SCAN_PENDING, "files.scan_pending"),
            (crate::entity::SCAN_INFECTED, "files.infected"),
            (crate::entity::SCAN_FAILED, "files.scan_failed"),
            (crate::entity::SCAN_CLEAN, ""),
        ] {
            let transaction = tenant.db().begin_write().await.unwrap();
            let update =
                transaction.update::<FileRow>().set(FileRow::SCAN_STATUS, status.to_owned());
            update.filter(FileRow::ID.eq(photo.id)).exec().await.unwrap();
            transaction.commit().await.unwrap();
            if code.is_empty() {
                assert!(files.open_cleaned(&tenant, &record, photo.id).await.is_ok());
            } else {
                assert_eq!(refused(&tenant, &record, photo.id).await, code);
            }
        }
        // Gỡ khỏi bản ghi, hay vào thùng rác, có hiệu lực ngay cả khi bản sao đọc còn cũ.
        test.freeze_reads(&database).await.unwrap();
        files.detach(&tenant, &ada, &record, photo.id).await.unwrap();
        assert_eq!(refused(&tenant, &record, photo.id).await, "files.file_not_found");
        service.delete(&tenant, &ada, paper.id).await.unwrap();
        assert_eq!(refused(&tenant, &record, paper.id).await, "files.file_not_found");
    })
    .await
    .unwrap();
}

/// Trên ổ đĩa và S3 thật (`TEST_S3_ENDPOINT`): ảnh lớn được đọc dần từ nơi lưu và phát sạch, cả file và từng đoạn; ảnh sạch
/// sẵn thì vẫn lấy link thẳng của bucket nếu có.
#[tokio::test]
async fn anh_doc_dan_tu_noi_luu_that() {
    // Phần thừa ở giữa ảnh dài hơn quãng được đọc bỏ: phải mở lại từ chỗ khác.
    let long = vec![7; 60_000];
    let extra: Vec<u8> = (0..12).flat_map(|_| super::tests::segment(0xEB, &long)).collect();
    let base = jpeg(6);
    let source = [&base[..2], &extra, &base[2..]].concat();
    let mut plain = Vec::new();
    image::ImageBuffer::from_pixel(30, 20, image::Rgb([1u8, 2, 3]))
        .write_to(&mut std::io::Cursor::new(&mut plain), image::ImageFormat::Png)
        .unwrap();
    for (name, storage) in crate::tests::backends() {
        let storage = Arc::new(storage);
        TestDatabase::run(async |test| {
            let limits = no_limits();
            let (files, database) = service_on(test, limits, storage.clone()).await;
            let tenant = TenantContext::default_on(database.clone());
            let ada = Principal::with_all_permissions(Uuid::now_v7());
            let put = async |kind: &str, content: &[u8]| {
                let start = crate::uploads::StartUpload {
                    name: "photo".to_owned(),
                    content_type: kind.to_owned(),
                    size: content.len() as u64,
                    sha256: None,
                };
                let content = Bytes::copy_from_slice(content);
                let state = files.upload_inline(&tenant, &ada, start, content).await.unwrap();
                state.file.unwrap()
            };
            let (photo, clean) = (put("image/jpeg", &source).await, put("image/png", &plain).await);
            files.publish(&tenant, &ada, photo.id).await.unwrap();
            let read = async |range: &str| {
                let headers = autoxide_kernel::http::Headers::from_pairs([("Range", range)]);
                let range = RangeRequest::from_headers(&headers, false);
                let file = files.addressed(&tenant, photo.id).await.unwrap().unwrap();
                let copy = crate::downloads::Copy::Cleaned;
                let got = files.serve(&tenant, file, None, copy, &range, |_| false).await.unwrap();
                let parts: Vec<Bytes> = got.unwrap().content.unwrap().try_collect().await.unwrap();
                parts.concat()
            };
            let whole = read("").await;
            assert!(!tells(&whole) && whole.len() < base.len(), "{name}");
            assert_eq!(
                image::load_from_memory(&whole).unwrap().to_rgb8(),
                image::load_from_memory(&source).unwrap().to_rgb8()
            );
            assert_eq!(read("bytes=10-200").await, whole[10..=200], "{name}");
            assert_eq!(read("bytes=-5").await, whole[whole.len() - 5..], "{name}");
            let ask = async |id| files.download_url(&tenant, &ada, id, None).await.unwrap().url;
            assert!(ask(photo.id).await.starts_with("/api/v1/files/"), "{name}");
            assert_eq!(ask(clean.id).await.starts_with("http"), name == "s3");
        })
        .await
        .unwrap();
    }
}
