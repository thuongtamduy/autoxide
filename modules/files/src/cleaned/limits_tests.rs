//! File hợp lệ nhưng lớn hay nhiều trang vẫn phát được từ một nơi lưu ở xa, file dựng để phá thì bị chặn sớm, và chỗ nào không
//! chắc thì từ chối thay vì phát ảnh mất hình hay còn nơi chụp. Số lần đọc đo bằng bộ đếm, không đo giờ.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{Storage, StoredFile, TenantStorage};
use autoxide_testkit::{MemoryStorage, TestDatabase};
use bytes::Bytes;
use futures_util::StreamExt as _;
use tokio::sync::{Notify, Semaphore};
use uuid::Uuid;

use super::plan::InPlace;
use super::reader::{Reader, Stop};
use super::tests::{
    SECRET, XMP_TYPE, boxed, clean, codestream, heif_of, holds, jpeg, segment, tells, tiff, webp,
};
use super::{Plan, plan_of};
use crate::testing::{no_limits, service_on, upload};

/// Nơi lưu giữ một nội dung, đếm số lần mở (với S3 mỗi lần là một request) và chặn được lần mở kế.
struct Far {
    inner: MemoryStorage,
    /// Có thì mọi khoá trả nội dung này (ghép từ các mảnh, để có file rất lớn mà không tốn bộ nhớ).
    content: Mutex<Vec<Bytes>>,
    opened: AtomicUsize,
    /// Mỗi lần mở lấy một lượt.
    gate: Semaphore,
    waiting: Notify,
}

impl Far {
    fn new() -> Arc<Self> {
        Arc::new(Far {
            inner: MemoryStorage::default(),
            content: Mutex::default(),
            opened: AtomicUsize::new(0),
            gate: Semaphore::new(Semaphore::MAX_PERMITS),
            waiting: Notify::new(),
        })
    }

    /// Từ nay mọi khoá có nội dung `parts`; trả cỡ của nó.
    fn hold(&self, parts: Vec<Bytes>) -> u64 {
        let size = parts.iter().map(|part| part.len() as u64).sum();
        *self.content.lock().unwrap() = parts;
        size
    }

    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
}

#[autoxide_kernel::async_trait]
impl Storage for Far {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }

    async fn get_range(&self, _: &str, range: Range<u64>) -> Result<Option<StoredFile>, Error> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        self.waiting.notify_one();
        self.gate.acquire().await.unwrap().forget();
        let mut at = 0;
        let mut chunks = Vec::new();
        for part in &*self.content.lock().unwrap() {
            let end = at + part.len() as u64;
            let (from, to) = (range.start.max(at), range.end.min(end));
            if from < to {
                let part = part.slice((from - at) as usize..(to - at) as usize);
                chunks.extend((0..part.len()).step_by(64 * 1024).map(|start| {
                    Ok::<_, Error>(part.slice(start..part.len().min(start + 64 * 1024)))
                }));
            }
            at = end;
        }
        let content = futures_util::stream::iter(chunks).boxed();
        Ok(Some(StoredFile::new(range.end - range.start, content)))
    }
}

/// Chỗ đặt mảng vị trí của một trang TIFF so với thư mục của trang.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arrays {
    Before,
    After,
}

/// TIFF nhiều trang như máy quét ghi: mỗi trang là hai khối ảnh `strip`, rồi thư mục kèm chữ và mảng vị trí của nó.
fn pages(count: usize, strip: &[u8], compression: u32, arrays: Arrays) -> Vec<u8> {
    let four = |value: usize| (value as u32).to_le_bytes();
    let mut file = b"II*\0\0\0\0\0".to_vec();
    // Chỗ ghi vị trí của thư mục kế.
    let mut link = 4;
    for _ in 0..count {
        let strips = file.len();
        file.extend(strip);
        file.extend(strip);
        // Khối sau được kể trước: thứ tự trong thư mục không phải thứ tự trong file.
        let values = [
            &four(strips + strip.len())[..],
            &four(strips),
            &four(strip.len()),
            &four(strip.len()),
            SECRET,
        ]
        .concat();
        let table = 2 + 6 * 12 + 4;
        let (directory, place) = match arrays {
            Arrays::Before => (file.len() + values.len(), file.len()),
            Arrays::After => (file.len(), file.len() + table),
        };
        if arrays == Arrays::Before {
            file.extend(&values);
        }
        file[link..link + 4].copy_from_slice(&four(directory));
        file.extend(6u16.to_le_bytes());
        for (tag, kind, count, value) in [
            (256u16, 4u16, 1usize, 8usize),
            (257, 4, 1, 2),
            (259, 4, 1, compression as usize),
            (270, 2, SECRET.len(), place + 16),
            (273, 4, 2, place),
            (279, 4, 2, place + 8),
        ] {
            file.extend([&tag.to_le_bytes()[..], &kind.to_le_bytes()].concat());
            file.extend([four(count), four(value)].concat());
        }
        link = file.len();
        file.extend([0; 4]);
        if arrays == Arrays::After {
            file.extend(&values);
        }
    }
    file
}

/// Tài liệu quét nhiều trang nằm ở S3: số request không tăng theo số trang khi trang nhỏ, và có trần khi trang lớn.
#[tokio::test]
async fn tiff_nhieu_trang_khong_mo_lai_noi_luu_moi_trang() {
    TestDatabase::run(async |test| {
        let (_, database) = crate::testing::service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let picture = {
            let whole = jpeg(1);
            let end = whole.windows(2).position(|pair| pair == b"\xFF\xD9").unwrap() + 2;
            whole[..end].to_vec()
        };
        let small = vec![7; 10_000];
        let large = vec![7; 300_000];
        for (name, count, strip, compression, most) in [
            ("trang nhỏ", 1000, &small, 5, 2),
            ("trang JPEG", 300, &picture, 7, 3),
            ("trang lớn", 100, &large, 5, 70),
        ] {
            for arrays in [Arrays::Before, Arrays::After] {
                let source = pages(count, strip, compression, arrays);
                let far = Far::new();
                let size = far.hold(vec![Bytes::from(source.clone())]);
                let store = TenantStorage::new(far.clone(), &tenant);
                let mut reader = Reader::stored(store, "x".to_owned(), size);
                let plan = plan_of(&mut reader, "image/tiff", 0).await.unwrap().unwrap();
                assert!(far.opened() <= most, "{name} {arrays:?}: {}", far.opened());
                let made = plan.apply(&source);
                assert!(tells(&source) && !tells(&made) && made.len() == source.len(), "{name}");
                assert!(
                    made.windows(strip.len()).any(|part| part == strip.as_slice())
                        || compression == 7
                );
            }
        }
    })
    .await
    .unwrap();
}

/// Thư mục con (bản nhỏ của ảnh) được đọc theo thứ tự nó được kể, không ngược lại.
#[tokio::test]
async fn thu_muc_con_cua_tiff_doc_theo_thu_tu() {
    TestDatabase::run(async |test| {
        let (_, database) = crate::testing::service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let mut source = pages(40, &vec![7; 100_000], 1, Arrays::After);
        // Gỡ chuỗi trang, rồi kể mọi trang trong một thư mục gốc ở cuối file.
        let read = |file: &[u8], at: usize| {
            u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize
        };
        let (mut found, mut link) = (Vec::new(), 4);
        while read(&source, link) != 0 {
            let at = read(&source, link);
            source[link..link + 4].fill(0);
            found.push(at as u32);
            link = at + 2 + 6 * 12;
        }
        assert_eq!(found.len(), 40);
        let root = source.len() as u32;
        source[4..8].copy_from_slice(&root.to_le_bytes());
        source.extend(1u16.to_le_bytes());
        source.extend([330u16.to_le_bytes(), 4u16.to_le_bytes()].concat());
        source.extend([40u32.to_le_bytes(), (root + 18).to_le_bytes(), [0; 4]].concat());
        source.extend(found.iter().flat_map(|at| at.to_le_bytes()));
        let far = Far::new();
        let size = far.hold(vec![Bytes::from(source)]);
        let mut reader =
            Reader::stored(TenantStorage::new(far.clone(), &tenant), "x".to_owned(), size);
        assert!(plan_of(&mut reader, "image/tiff", 0).await.unwrap().is_some());
        assert!(far.opened() <= 4, "{}", far.opened());
    })
    .await
    .unwrap();
}

/// Request bị cắt giữa chừng (quá hạn, người gọi bỏ đi) không làm mất phần đã làm: lần gọi sau dùng tiếp kết quả của chính lần
/// đọc đó, nên ảnh nào cuối cùng cũng phát được. Cả danh sách mảnh lẫn SHA-256.
#[tokio::test]
async fn request_bi_cat_khong_phai_lam_lai_tu_dau() {
    TestDatabase::run(async |test| {
        let far = Far::new();
        let (files, database) = service_on(test, no_limits(), far.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::with_all_permissions(Uuid::now_v7());
        let source = jpeg(6);
        let mut file = upload(&files, &tenant, &ada, "a.jpg", "image/jpeg", &source).await;
        file.size = far.hold(vec![Bytes::from(source)]) as i64;
        let before = far.opened();
        // Nơi lưu chưa trả lời thì request bị bỏ.
        far.gate.forget_permits(Semaphore::MAX_PERMITS);
        tokio::select! {
            biased;
            () = far.waiting.notified() => {}
            _ = files.cleaned(&tenant, &file) => panic!("nơi lưu chưa trả lời"),
        }
        far.gate.add_permits(1000);
        let plan = files.cleaned(&tenant, &file).await.unwrap().unwrap();
        assert_eq!(far.opened() - before, 1);

        let before = far.opened();
        far.gate.forget_permits(1000);
        tokio::select! {
            biased;
            () = far.waiting.notified() => {}
            _ = files.cleaned_sha256(&tenant, &file, &plan) => panic!("nơi lưu chưa trả lời"),
        }
        far.gate.add_permits(1000);
        let hash = files.cleaned_sha256(&tenant, &file, &plan).await.unwrap();
        assert_eq!((far.opened() - before, hash.len()), (1, 64));
    })
    .await
    .unwrap();
}

/// Request bỏ đi để lại không quá vài việc, chia theo chủ file: một người gửi bao nhiêu ảnh nặng rồi ngắt cũng không giữ mãi bộ
/// nhớ, và không chặn việc của người khác.
#[tokio::test]
async fn viec_khong_ai_cho_co_tran_theo_nguoi() {
    TestDatabase::run(async |test| {
        let far = Far::new();
        let (files, database) = service_on(test, no_limits(), far.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::with_all_permissions(Uuid::now_v7());
        let source = jpeg(6);
        let mut file = upload(&files, &tenant, &ada, "a.jpg", "image/jpeg", &source).await;
        file.size = far.hold(vec![Bytes::from(source)]) as i64;
        // Lúc tải lên, máy chủ đã mở nơi lưu một lần để đọc kích thước ảnh: bỏ dấu báo của lần đó.
        far.waiting.notified().await;
        far.gate.forget_permits(Semaphore::MAX_PERMITS);
        // Ảnh khác của `owner`, được hỏi rồi bị bỏ khi nơi lưu chưa trả lời.
        let abandoned = async |owner: Uuid| {
            let mut file = file.clone();
            (file.id, file.owner_id) = (Uuid::now_v7(), owner);
            tokio::select! {
                biased;
                () = far.waiting.notified() => {}
                _ = files.cleaned(&tenant, &file) => panic!("nơi lưu chưa trả lời"),
            }
            file
        };
        let mut kept = Vec::new();
        for index in 0..10 {
            let file = abandoned(ada.user_id()).await;
            if index < 2 {
                kept.push(file);
            }
            assert_eq!(files.plans.leftover.count(), 2.min(index + 1));
        }
        kept.push(abandoned(Uuid::now_v7()).await);
        assert_eq!(files.plans.leftover.count(), 3);
        for _ in 0..10 {
            abandoned(Uuid::now_v7()).await;
        }
        assert_eq!(files.plans.leftover.count(), 6);
        // Việc được giữ lại làm tiếp tới xong, không mở lại nguồn; ảnh không còn chỗ thì vẫn đọc được trong request.
        let before = far.opened();
        far.gate.add_permits(1000);
        for file in &kept {
            assert!(files.cleaned(&tenant, file).await.unwrap().is_some());
        }
        assert_eq!(far.opened(), before);
        far.gate.forget_permits(1000);
        far.gate.add_permits(1000);
        let mut other = file.clone();
        other.id = Uuid::now_v7();
        assert!(files.cleaned(&tenant, &other).await.unwrap().is_some());
        assert_eq!(files.plans.leftover.count(), 0);
    })
    .await
    .unwrap();
}

/// Ảnh phải đọc hết mà dài hơn phần công việc dành cho file nhỏ vẫn làm sạch được.
#[tokio::test]
async fn anh_rat_lon_van_lam_sach_duoc() {
    TestDatabase::run(async |test| {
        let far = Far::new();
        let (files, database) = service_on(test, no_limits(), far.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::with_all_permissions(Uuid::now_v7());
        let source = jpeg(6);
        let mut file = upload(&files, &tenant, &ada, "a.jpg", "image/jpeg", &source).await;
        let part = Bytes::from(segment(0xEB, &vec![7; 65_533]));
        let count = (super::READ_MAX / part.len() as u64) as usize + 100;
        let source = Bytes::from(source);
        let mut parts = vec![source.slice(..2)];
        parts.extend(std::iter::repeat_n(part, count));
        parts.push(source.slice(2..));
        file.size = far.hold(parts) as i64;
        let before = far.opened();
        let plan = files.cleaned(&tenant, &file).await.unwrap().unwrap();
        assert!(plan.size() < source.len() as u64);
        // Hàng nghìn đoạn, một lần mở: đọc tới dấu kế, hay đọc lại phần đầu đã xem, không phải mở lại.
        assert_eq!(far.opened() - before, 1);

        // Hết chỗ đọc trọn vào bộ nhớ: ảnh nhỏ được đọc dần, vẫn một lần mở.
        file.id = Uuid::now_v7();
        file.size = far.hold(vec![source.clone()]) as i64;
        let _full = super::WHOLE.acquire_many(16).await.unwrap();
        let before = far.opened();
        assert!(files.cleaned(&tenant, &file).await.unwrap().is_some());
        assert_eq!(far.opened() - before, 1);
    })
    .await
    .unwrap();
}

/// Ảnh HEIC / AVIF không bao giờ đi ra mà mất hình: mục loại lạ, mục chính không phải ảnh hay không có thật, metadata chồng lên
/// ảnh đều bị từ chối. Ảnh của điện thoại (lưới khối, ảnh thu nhỏ, EXIF, XMP) và loại ảnh mới đã biết vẫn qua.
#[tokio::test]
async fn heif_khong_phat_anh_mat_hinh() {
    let exif = [&[0; 4][..], &super::tests::exif_block(6)].concat();
    let thumbnail: (&[u8; 4], &str, &[u8]) = (b"hvc1", "", b"THUMB");
    let refused = [
        ("mục lạ", 1, vec![(b"zzzz", "", &b"PIXEL"[..]), thumbnail]),
        ("mục lạ không phải mục chính", 2, vec![(b"zzzz", "", b"PIXEL"), thumbnail]),
        ("ảnh khai bằng kiểu MIME", 2, vec![(b"mime", "image/jpeg", b"PIXEL"), thumbnail]),
        ("mục chính là metadata", 1, vec![(b"Exif", "", &exif), thumbnail]),
        ("mục chính không có", 9, vec![thumbnail]),
        ("không nêu mục chính", 0, vec![thumbnail]),
        ("mục lạ rỗng", 2, vec![(b"zzzz", "", b""), thumbnail]),
    ];
    for (name, primary, items) in refused {
        let source = heif_of(primary, &items);
        for kind in ["image/heif", "application/octet-stream"] {
            assert!(clean(kind, &source).await.is_err(), "{name}");
        }
    }
    // Mục metadata khai độ dài 0, tức là cả file: xoá nó là xoá luôn ảnh.
    let source = heif_of(2, &[(b"Exif", "", b""), (b"hvc1", "", &[9; 64])]);
    let refused = clean("image/heif", &source).await.unwrap_err();
    assert!(refused.contains("overlaps"), "{refused}");
    // Hình nằm trong hộp sẽ bị xoá trắng hay cắt đi; phim cắt đoạn.
    let source = heif_of(1, &[thumbnail]);
    let data = source.windows(4).position(|name| name == b"mdat").unwrap();
    for (kind, tail) in [(b"imda", &b""[..]), (b"free", &boxed(b"mdat", b"x")), (b"uuid", b"")] {
        let mut hidden = source.clone();
        hidden[data..data + 4].copy_from_slice(kind);
        hidden.extend(tail);
        assert!(clean("image/heif", &hidden).await.is_err(), "{kind:?}");
    }
    let source = [&source[..data - 4], &boxed(b"moof", b"index"), &source[data - 4..]].concat();
    assert!(clean("image/heif", &source).await.is_err());
    // Thuộc tính không cần để hiện ảnh (giờ chụp, hệ toạ độ bản đồ, loại lạ) bị xoá, thuộc tính cần thì giữ.
    let source = heif_of(1, &[thumbnail]);
    let place = source.windows(4).position(|name| name == b"udes").unwrap();
    for (kind, kept) in [(b"crtt", false), (b"mcrs", false), (b"zzzz", false), (b"colr", true)] {
        let mut other = source.clone();
        other[place..place + 4].copy_from_slice(kind);
        let made = clean("image/heif", &other).await.unwrap().apply(&other);
        assert_eq!(tells(&made), kept, "{kind:?}");
    }

    for kind in [b"hvc1", b"av01", b"unci", b"hvt1", b"sato"] {
        let xmp = [b"<rdf:RDF exif:GPSLatitude=\"1\">", SECRET].concat();
        let items: [(&[u8; 4], &str, &[u8]); 7] = [
            (kind, "", b"TILE-1"),
            (kind, "", b"TILE-2"),
            (b"grid", "", b"\0\0\0\x01\0\x08\0\x08"),
            (b"hvc1", "", b"THUMB"),
            (b"Exif", "", &exif),
            (b"mime", XMP_TYPE, &xmp),
            (b"it35", "", b"\xB5\0\x3C"),
        ];
        let source = heif_of(3, &items);
        let made = clean("image/heif", &source).await;
        let made = made.unwrap_or_else(|reason| panic!("{kind:?}: {reason}")).apply(&source);
        assert!(!tells(&made));
        for part in [&b"TILE-1TILE-2\0\0\0\x01\0\x08\0\x08THUMB"[..], b"irot"] {
            assert!(holds(&made, part), "{kind:?}");
        }
    }
    // EXIF, XMP chỉ khai trong một track của ảnh động, và byte không ai khai: chỉ khung hình được giữ.
    let xmp = [b"<rdf:RDF exif:GPSLatitude=\"1\">", SECRET].concat();
    let mut source = heif_of(1, &[thumbnail, (b"Exif", "", &exif), (b"mime", XMP_TYPE, &xmp)]);
    let find = |bytes: &[u8], name: &[u8]| bytes.windows(4).position(|part| part == name).unwrap();
    let (meta, data) = (find(&source, b"meta") - 4, find(&source, b"mdat") - 4);
    let end = data + 8 + thumbnail.2.len() + exif.len() + xmp.len() + SECRET.len();
    source.truncate(end);
    source[end - SECRET.len()..].copy_from_slice(b"FRAMES-HERE!");
    let place = (end - SECRET.len()) as u32;
    // Hai cụm: 2 khung (3 + 4 byte), rồi 1 khung (5 byte).
    let film = |kind: &[u8; 4], sizes: &[u32], places: &[u32]| {
        let table = |name: &[u8; 4], numbers: &[u32]| {
            boxed(name, &numbers.iter().flat_map(|n| n.to_be_bytes()).collect::<Vec<u8>>())
        };
        let places = [&[0, places.len() as u32], places].concat();
        // Hộp không cần để chiếu, ở mọi tầng: `loci` là nơi quay.
        let place_box = boxed(b"loci", SECRET);
        let frame =
            [&[0; 78][..], &boxed(b"av1C", b"SETTINGS"), &boxed(b"irot", b"\x03"), &place_box]
                .concat();
        let index = [
            place_box.clone(),
            boxed(b"stsd", &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &boxed(kind, &frame)].concat()),
            table(b"stsz", sizes),
            table(b"stsc", &[0, 2, 1, 2, 1, 2, 1, 1]),
            table(b"stco", &places),
        ];
        let index = boxed(b"minf", &[&place_box[..], &boxed(b"stbl", &index.concat())].concat());
        // Giờ tạo, giờ sửa, rồi số khác.
        let dated = |name: &[u8; 4]| boxed(name, b"\0\0\0\0TIMETIMEREST");
        let media = boxed(
            b"mdia",
            &[dated(b"mdhd"), boxed(b"hdlr", b"\0\0\0\0\0\0\0\0pict"), index].concat(),
        );
        let track =
            boxed(b"trak", &[&source[meta..data], &dated(b"tkhd"), &media, &place_box].concat());
        let film =
            [&source[..], &boxed(b"moov", &[dated(b"mvhd"), track, place_box].concat())].concat();
        [&film[..meta + 4], b"free", &film[meta + 8..]].concat()
    };
    let sizes = [0, 0, 3, 3, 4, 5];
    let good = film(b"av01", &sizes, &[place, place + 7]);
    let made = clean("image/avif", &good).await.unwrap().apply(&good);
    assert!(tells(&good) && !tells(&made) && holds(&made, b"FRAMES-HERE!"));
    assert!(!holds(&made, b"TIME") && made.windows(4).filter(|part| part == b"REST").count() == 3);
    // Bộ giải mã lấy hướng xoay của ảnh động ở mô tả khung, không ở `meta`.
    assert!(holds(&made, b"av1CSETTINGS\0\0\0\x09irot\x03"));
    // Khung cùng cỡ: ghi cỡ một lần. Khung cuối không được khai thì byte của nó không đi ra.
    let same = film(b"av01", &[0, 3, 2], &[place]);
    let made = clean("image/avif", &same).await.unwrap().apply(&same);
    assert!(holds(&made, b"FRAMES\0\0\0\0\0\0"));
    let again = good.windows(4).position(|name| name == b"moov").unwrap() - 4;
    let twice = [&good[..], &good[again..]].concat();
    let mut disordered = good.clone();
    let row = good.windows(4).position(|name| name == b"stsc").unwrap() + 4 + 8 + 12;
    disordered[row..row + 4].copy_from_slice(&1u32.to_be_bytes());
    for (name, broken) in [
        ("hai phim", twice),
        ("bảng cụm không theo thứ tự", disordered),
        ("khung là file JPEG", film(b"jpeg", &sizes, &[place, place + 7])),
        ("cụm ngoài file", film(b"av01", &sizes, &[place, u32::MAX])),
        ("thiếu cụm", film(b"av01", &sizes, &[place])),
        ("thiếu cỡ", film(b"av01", &sizes[..5], &[place, place + 7])),
        ("số khung khổng lồ", film(b"av01", &[0, 0, u32::MAX, 3], &[place, place + 7])),
        ("không khung nào", film(b"av01", &[0, 0, 0], &[place])),
    ] {
        assert!(clean("image/avif", &broken).await.is_err(), "{name}");
    }
    // `meta` của file khai metadata trùm lên khung hình.
    let mut both = good.clone();
    both[meta + 4..meta + 8].copy_from_slice(b"meta");
    let made = clean("image/avif", &both).await.unwrap().apply(&both);
    assert!(!tells(&made) && holds(&made, b"FRAMES-HERE!") && holds(&made, b"THUMB"));
    let length = find(&both, b"iloc") + 4 + 8 + 14 + 10;
    let longer = (end - data - 8 - thumbnail.2.len()) as u32;
    both[length..length + 4].copy_from_slice(&longer.to_be_bytes());
    assert!(clean("image/avif", &both).await.unwrap_err().contains("overlaps"));
    // Hộp lạ trong danh sách mục; hai hộp cùng loại thì không biết hộp nào đúng.
    let source = heif_of(1, &[thumbnail]);
    let meta = find(&source, b"meta") - 4;
    let grow = |inner: usize, at: usize, more: &[u8]| {
        let mut grown = source.clone();
        for place in [meta, inner] {
            let length = u32::from_be_bytes(grown[place..place + 4].try_into().unwrap());
            grown[place..place + 4].copy_from_slice(&(length + more.len() as u32).to_be_bytes());
        }
        // Mọi hộp phía sau lùi lại: chỗ của ảnh cũng vậy.
        let offset = find(&grown, b"iloc") + 4 + 8 + 6;
        let place = u32::from_be_bytes(grown[offset..offset + 4].try_into().unwrap());
        grown[offset..offset + 4].copy_from_slice(&(place + more.len() as u32).to_be_bytes());
        grown.splice(at..at, more.iter().copied());
        grown
    };
    let names = find(&source, b"iinf") - 4;
    let length = u32::from_be_bytes(source[names..names + 4].try_into().unwrap()) as usize;
    let strange = grow(names, names + length, &boxed(b"uuid", SECRET));
    let made = clean("image/heif", &strange).await.unwrap().apply(&strange);
    assert!(!tells(&made) && holds(&made, b"THUMB"));
    // Cũng vậy trong danh sách nhóm; nhóm biết được giữ. Đặt vào chỗ của hộp `uuid` cùng độ dài.
    let place = find(&source, b"uuid") - 4;
    for (kind, kept) in [(b"text", false), (b"altr", true)] {
        let groups = boxed(b"grpl", &boxed(kind, b"GPS!"));
        let mut grouped = source.clone();
        grouped[place..place + groups.len()].copy_from_slice(&groups);
        let made = clean("image/heif", &grouped).await.unwrap().apply(&grouped);
        assert_eq!(holds(&made, b"GPS!"), kept, "{kind:?}");
    }
    let list = find(&source, b"iloc") - 4;
    let length = u32::from_be_bytes(source[list..list + 4].try_into().unwrap()) as usize;
    let mut twice = source.clone();
    twice.splice(list..list, source[list..list + length].iter().copied());
    let total = u32::from_be_bytes(source[meta..meta + 4].try_into().unwrap()) + length as u32;
    twice[meta..meta + 4].copy_from_slice(&total.to_be_bytes());
    assert!(clean("image/heif", &twice).await.is_err());
    // Ảnh nằm trong `idat`: byte thừa quanh nó không đi ra.
    let mut stored = heif_of(1, &[thumbnail]);
    let store = boxed(b"idat", &[SECRET, b"PIXELS", SECRET].concat());
    let places = find(&stored, b"iloc") + 4;
    // `iloc` bản 1: thêm cách tìm (1: trong `idat`) vào sau số của mục.
    let entry = [&[0, 1, 0, 1, 0, 0, 0, 1][..], &12u32.to_be_bytes(), &6u32.to_be_bytes()].concat();
    let new = boxed(b"iloc", &[&[1, 0, 0, 0, 0x44, 0, 0, 1][..], &entry].concat());
    let old = u32::from_be_bytes(stored[places - 8..places - 4].try_into().unwrap()) as usize;
    let grown = (new.len() + store.len() - old) as u32;
    stored.splice(places - 8..places - 8 + old, [new, store].concat());
    let meta = find(&stored, b"meta") - 4;
    let length = u32::from_be_bytes(stored[meta..meta + 4].try_into().unwrap()) + grown;
    stored[meta..meta + 4].copy_from_slice(&length.to_be_bytes());
    let made = clean("image/heif", &stored).await.unwrap().apply(&stored);
    assert!(!tells(&made) && holds(&made, b"PIXELS"));
    // Dòng mã JPEG 2000 trong HEIF: chú thích của nó cũng bị xoá.
    let source = heif_of(1, &[(b"j2k1", "", &codestream())]);
    let made = clean("image/heif", &source).await.unwrap().apply(&source);
    assert!(!tells(&made) && holds(&made, b"\xFF\x93pixels\xFF\xD9"));
    // Nó khai dài trùm sang ảnh sau: phần nối đuôi của nó chính là hình của ảnh sau.
    let mut source = heif_of(1, &[(b"j2k1", "", &codestream()), thumbnail]);
    assert!(clean("image/heif", &source).await.is_ok());
    let length = find(&source, b"iloc") + 4 + 8 + 10;
    let longer = (codestream().len() as u32 + 3).to_be_bytes();
    source[length..length + 4].copy_from_slice(&longer);
    assert!(clean("image/heif", &source).await.unwrap_err().contains("overlaps"));
}

/// File nhỏ có hàng nghìn thư mục chồng nhau: chặn ngay khi phần phải viết lại quá trần, trước khi giữ hết trong bộ nhớ.
#[tokio::test]
async fn phan_viet_lai_bi_chan_ngay_luc_them() {
    let mut edit = InPlace::default();
    let block = Bytes::from(vec![0; 10 * 1024 * 1024]);
    let mut add = |at: u64| edit.write(at, block.clone());
    assert!(add(0).is_ok() && add(1).is_ok());
    assert!(matches!(add(2), Err(Stop::Refused(_))));

    // BigTIFF: một mảng 400 thư mục con, cái nào cũng bắt đầu trong cùng một vùng byte và tự khai 4096 mục; thư mục kế của mỗi
    // cái ở vị trí 4096, cũng trong vùng đó.
    let count = 400u64;
    let mut source = b"II+\0\x08\0\0\0".to_vec();
    source.extend(16u64.to_le_bytes());
    let entry = |tag: u16, kind: u16, count: u64, value: u64| {
        [&tag.to_le_bytes()[..], &kind.to_le_bytes(), &count.to_le_bytes(), &value.to_le_bytes()]
            .concat()
    };
    let list = 16 + 8 + 3 * 20 + 8;
    source.extend(3u64.to_le_bytes());
    source.extend(entry(273, 16, 1, 0));
    source.extend(entry(279, 16, 1, 8));
    source.extend(entry(330, 16, count, list));
    source.extend(0u64.to_le_bytes());
    let area = (list + count * 8).next_multiple_of(8);
    source.extend((0..count).flat_map(|index| (area + index * 8).to_le_bytes()));
    source.resize(area as usize, 0);
    source.extend(4096u64.to_le_bytes().repeat(count as usize + 4096 * 20 / 8 + 2));
    assert!(source.len() < 100_000);
    let refused = clean("image/tiff", &source).await.unwrap_err();
    assert!(refused.contains("rewritten"), "{refused}");
}

/// Dòng mã JPEG XL trần không nói ảnh hết ở đâu nên không biết có gì nối sau: từ chối.
#[tokio::test]
async fn jpeg_xl_tran_bi_tu_choi() {
    let source = [b"\xFF\x0Apixels", SECRET].concat();
    let refused = clean("image/jxl", &source).await.unwrap_err();
    assert!(refused.contains("container"), "{refused}");
    // Trong hộp mà hộp không ghi độ dài thì cũng vậy.
    let boxes = |length: u32| {
        let lead = [boxed(b"JXL ", b"\x0D\x0A\x87\x0A"), boxed(b"ftyp", b"jxl \0\0\0\0jxl ")];
        [&lead.concat()[..], &length.to_be_bytes(), b"jxlc", b"\xFF\x0Apixels"].concat()
    };
    assert!(clean("image/jxl", &boxes(16)).await.is_ok());
    let refused = clean("image/jxl", &boxes(0)).await.unwrap_err();
    assert!(refused.contains("where the picture ends"), "{refused}");
}

/// TIFF: phần phải xoá lấn vào điểm ảnh thì từ chối, không phát ảnh thủng.
#[tokio::test]
async fn tiff_khong_phat_anh_mat_hinh() {
    let source = tiff(true, 1, &[0; 400]);
    assert!(clean("image/tiff", &source).await.is_ok());
    let entry = |tag: u16| source.windows(2).rposition(|pair| pair == tag.to_le_bytes()).unwrap();
    // Con trỏ GPS cũ trỏ vào giữa điểm ảnh; thẻ lạ khai vùng trùm lên ảnh.
    for (tag, value) in [(34853, 100u32), (33922, 8), (270, 50)] {
        let mut stale = source.clone();
        let place = entry(tag) + 8;
        stale[place..place + 4].copy_from_slice(&value.to_le_bytes());
        let refused = clean("image/tiff", &stale).await.unwrap_err();
        assert!(refused.contains("overlaps"), "{tag}: {refused}");
    }
    // Khối JPEG đầu khai dài trùm sang khối sau.
    let picture = {
        let whole = jpeg(1);
        let end = whole.windows(2).position(|pair| pair == b"\xFF\xD9").unwrap() + 2;
        whole[..end].to_vec()
    };
    let mut source = pages(1, &picture, 7, Arrays::After);
    assert!(clean("image/tiff", &source).await.is_ok());
    let place = source.len() - SECRET.len() - 4;
    let longer = (picture.len() as u32 * 2).to_le_bytes();
    source[place..place + 4].copy_from_slice(&longer);
    assert!(clean("image/tiff", &source).await.unwrap_err().contains("overlaps"));
    // Khối JPEG của trang này trùm lên khối không nén của trang khác; thẻ bị bỏ dùng chung giá trị với thẻ được giữ.
    let mut source = pages(2, &picture, 7, Arrays::After);
    let table = 2 + 6 * 12 + 4 + 16 + SECRET.len();
    let last = source.len() - table;
    source[last + 2 + 2 * 12 + 8] = 1;
    assert!(clean("image/tiff", &source).await.is_ok());
    let shared = (last as u32 + 2 + 6 * 12 + 4).to_le_bytes();
    let mut both = source.clone();
    both[last + 2 + 3 * 12 + 8..][..4].copy_from_slice(&shared);
    assert!(clean("image/tiff", &both).await.unwrap_err().contains("overlaps"));
    // Độ dài hai khối của trang đầu: khối sau trong file kéo tới giữa trang hai.
    let first = 8 + 2 * picture.len() + 2 + 6 * 12 + 4 + 8;
    let longer = (picture.len() as u32 + table as u32 + 20).to_le_bytes();
    source[first..first + 4].copy_from_slice(&longer);
    assert!(clean("image/tiff", &source).await.unwrap_err().contains("overlaps"));
    // Thẻ cần để giải nén LERC, và để biết ảnh có mấy lát, được giữ.
    for tag in [50674u16, 32997] {
        let mut source = tiff(true, 34887, b"PIXELS!!");
        let place = source.windows(2).rposition(|pair| pair == 270u16.to_le_bytes()).unwrap();
        source[place..place + 2].copy_from_slice(&tag.to_le_bytes());
        let made = clean("image/tiff", &source).await.unwrap().apply(&source);
        assert!(holds(&made, &source[place..place + 12]), "{tag}");
    }
    // Khai kiểu nén hai lần.
    let mut source = tiff(true, 7, &picture);
    let place = source.windows(2).rposition(|pair| pair == 262u16.to_le_bytes()).unwrap();
    source[place..place + 2].copy_from_slice(&259u16.to_le_bytes());
    assert!(clean("image/tiff", &source).await.is_err());
}

/// Giới hạn thật thì lời từ chối nêu đúng nó.
#[tokio::test]
async fn loi_tu_choi_neu_dung_gioi_han() {
    let refused = clean("image/svg+xml", &vec![b' '; 20 * 1024 * 1024 + 1]).await.unwrap_err();
    assert!(refused.contains("20 MiB"), "{refused}");
    let refused = clean("image/tiff", &pages(1001, b"x", 1, Arrays::After)).await.unwrap_err();
    assert!(refused.contains("1000 pages"), "{refused}");
}

/// Khối ảnh nén WebP, JPEG 2000 trong TIFF mang metadata riêng: bị xoá tại chỗ, ảnh trong khối vẫn mở được. Kiểu nén không biết
/// chắc thì từ chối.
#[tokio::test]
async fn khoi_anh_trong_tiff_cung_duoc_lam_sach() {
    let tile = webp(6);
    let source = tiff(true, 50001, &tile);
    let made = clean("image/tiff", &source).await.unwrap().apply(&source);
    assert!(!tells(&made));
    let read = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().to_rgb8();
    assert_eq!(read(&made[8..8 + tile.len()]), read(&tile));

    let tile = codestream();
    for compression in [33003, 33005, 34712] {
        let source = tiff(false, compression, &tile);
        let made = clean("image/tiff", &source).await.unwrap().apply(&source);
        assert!(!tells(&made) && holds(&made, b"\xFF\x93pixels\xFF\xD9"), "{compression}");
    }
    for compression in [1, 4, 5, 8, 32773, 32946, 50000] {
        assert!(clean("image/tiff", &tiff(true, compression, b"PIXELS!!")).await.is_ok());
    }
    // JPEG XL, JBIG, JPEG XR, và số không ai dùng.
    for compression in [50002, 52546, 34661, 34934, 22610, 61234] {
        let source = tiff(true, compression, b"PIXELS!!");
        assert!(clean("image/tiff", &source).await.is_err(), "{compression}");
    }
    // Khối bị cắt ở mọi chỗ, đổi từng byte: không panic, cỡ không đổi.
    for (compression, tile) in [(50001, webp(6)), (33005, codestream())] {
        for at in 0..tile.len() {
            let mut broken = tile.clone();
            broken[at] ^= 0xFF;
            for tile in [&tile[..at], &broken] {
                let source = tiff(true, compression, tile);
                let plan: Result<Plan, _> = clean("image/tiff", &source).await;
                assert!(plan.is_err() || plan.is_ok_and(|plan| plan.size() == source.len() as u64));
            }
        }
    }
}
