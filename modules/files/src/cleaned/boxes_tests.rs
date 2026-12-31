//! Chữ tự do trong các hộp ĐƯỢC GIỮ của HEIF, và metadata khai trùm lên cấu trúc: không chữ nào đi ra, ảnh thường của điện thoại vẫn
//! qua, và không bao giờ phát ra một file không mở được.

use super::tests::{SECRET, XMP_TYPE, boxed, clean, exif_block, heif_of, holds, tells};

const PIXELS: (&[u8; 4], &str, &[u8]) = (b"hvc1", "", b"PIXELS");
const THUMB: (&[u8; 4], &str, &[u8]) = (b"hvc1", "", b"THUMB");

fn find(bytes: &[u8], name: &[u8; 4]) -> usize {
    bytes.windows(4).position(|part| part == name).unwrap()
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn wide(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|number| number.to_be_bytes()).collect()
}

/// Ảnh `source` ([`heif_of`]) với hộp `uuid` trong `meta` của nó đổi thành `extra`; mọi chỗ trỏ tới dữ liệu dời theo.
fn with(source: &[u8], extra: &[u8]) -> Vec<u8> {
    swap(source, b"uuid", extra)
}

/// Như [`with`], với hộp `name` đứng trước dữ liệu.
fn swap(source: &[u8], name: &[u8; 4], extra: &[u8]) -> Vec<u8> {
    let (meta, old) = (find(source, b"meta") - 4, find(source, name) - 4);
    let length = number(source, old) as usize;
    let moved = |value: u32| value + extra.len() as u32 - length as u32;
    let mut made = source.to_vec();
    made[meta..meta + 4].copy_from_slice(&moved(number(source, meta)).to_be_bytes());
    for item in 0..items(source) {
        let at = place(source, item);
        made[at..at + 4].copy_from_slice(&moved(number(source, at)).to_be_bytes());
    }
    made.splice(old..old + length, extra.iter().copied());
    made
}

fn items(source: &[u8]) -> usize {
    let list = find(source, b"iloc") + 4;
    usize::from(u16::from_be_bytes(source[list + 6..list + 8].try_into().unwrap()))
}

/// Chỗ ghi vị trí dữ liệu của mục thứ `item` (từ 0); độ dài nằm ngay sau.
fn place(source: &[u8], item: usize) -> usize {
    find(source, b"iloc") + 4 + 8 + item * 14 + 6
}

async fn made(source: &[u8]) -> Result<Vec<u8>, &'static str> {
    Ok(clean("image/heic", source).await?.apply(source))
}

#[tokio::test]
async fn quan_he_giua_cac_muc_chi_mang_so() {
    let source = heif_of(1, &[PIXELS, THUMB]);
    let list = |ids: &[u16]| -> Vec<u8> { ids.iter().flat_map(|id| id.to_be_bytes()).collect() };
    let short = |lists: &[(&[u8; 4], Vec<u8>)]| {
        let lists: Vec<u8> = lists.iter().flat_map(|(kind, list)| boxed(kind, list)).collect();
        boxed(b"iref", &[&[0; 4][..], &lists].concat())
    };
    // Mục 2 là ảnh thu nhỏ của mục 1; quan hệ loại chưa biết mà đúng dạng thì cũng chỉ là số.
    let good = short(&[(b"thmb", list(&[2, 1, 1])), (b"newr", list(&[1, 2, 1, 2]))]);
    let long = [wide(&[2]), list(&[1]), wide(&[1])].concat();
    let long = boxed(b"iref", &[&[1, 0, 0, 0][..], &boxed(b"thmb", &long)].concat());
    for links in [good, long, short(&[])] {
        let source = with(&source, &links);
        let made = made(&source).await.unwrap();
        assert!(holds(&made, &links) && holds(&made, b"PIXELSTHUMB"));
    }
    for (name, broken) in [
        ("chữ sau danh sách", [list(&[2, 1, 1]), SECRET.to_vec()].concat()),
        ("chữ thay cho danh sách", SECRET.to_vec()),
        ("mục không có", list(&[2, 1, 9])),
        ("của mục không có", list(&[9, 1, 1])),
        ("thiếu số", list(&[2, 2, 1])),
        ("rỗng", vec![]),
    ] {
        let source = with(&source, &short(&[(b"thmb", broken)]));
        assert!(made(&source).await.is_err(), "{name}");
    }
    // Nhóm mục cũng có số: quan hệ được trỏ vào nhóm có thật, không trỏ vào nhóm bị bỏ.
    for (kind, fine) in [(b"altr", true), (b"text", false)] {
        let links = short(&[(b"cdsc", list(&[2, 1, 9]))]);
        let groups = boxed(b"grpl", &boxed(kind, &wide(&[0, 9, 1, 1])));
        let made = made(&with(&source, &[links, groups].concat())).await;
        assert_eq!(made.is_ok(), fine, "{kind:?}");
    }
    // Byte sau danh sách của nhóm thành 0; ảnh nhiều cỡ còn ghi số của nó ở đó.
    for (kind, kept) in [(b"altr", false), (b"pymd", true)] {
        let group = boxed(kind, &[&wide(&[0, 9, 1, 1])[..], b"GPS!"].concat());
        let made = made(&with(&source, &boxed(b"grpl", &group))).await.unwrap();
        assert!(holds(&made, &[&kind[..], &wide(&[0, 9, 1, 1])].concat()));
        assert_eq!(holds(&made, b"GPS!"), kept, "{kind:?}");
    }
}

#[tokio::test]
async fn chu_tu_do_trong_hop_duoc_giu_thanh_khong() {
    let xmp = [b"<rdf:RDF exif:GPSLatitude=\"1\">", SECRET].concat();
    let source = heif_of(1, &[PIXELS, (b"mime", XMP_TYPE, &xmp)]);
    let url = |flags: u8, text: &[u8]| boxed(b"url ", &[&[0, 0, 0, flags][..], text].concat());
    let table =
        [&[0, 0, 0, 0, 0, 0, 0, 3][..], &url(1, b""), &url(0, SECRET), &boxed(b"alis", SECRET)];
    let extra = [boxed(b"dref", &table.concat()), boxed(b"text", SECRET)].concat();
    let named = with(&source, &boxed(b"dinf", &extra));
    let made_named = made(&named).await.unwrap();
    assert!(tells(&named) && !tells(&made_named) && holds(&made_named, b"PIXELS"));
    // Bảng vẫn đủ ba mục, đúng chỗ và độ dài.
    assert_eq!(made_named.len(), clean("image/heic", &named).await.unwrap().size() as usize);
    for kept in [&b"dref\0\0\0\0\0\0\0\x03"[..], &url(1, b""), b"alis"] {
        assert!(holds(&made_named, kept));
    }
    // Sau số của mục chính.
    let main = swap(&source, b"pitm", &boxed(b"pitm", &[&[0, 0, 0, 0, 0, 1][..], SECRET].concat()));
    let made_main = made(&main).await.unwrap();
    assert!(tells(&main) && !tells(&made_main) && holds(&made_main, b"pitm\0\0\0\0\0\x01"));
    // Bảng cụt.
    assert!(made(&with(&source, &boxed(b"dinf", &boxed(b"dref", &[0; 6])))).await.is_err());

    // Tên của mục (ở cuối hộp `infe`) và của bộ xử lý (sau 24 byte của hộp `hdlr`).
    let mut titled = heif_of(1, &[(b"hvc1", "SECRET-PLACE", b"PIXELS"), THUMB]);
    let plain = titled.clone();
    assert!(holds(&titled, b"hvc1\0SECRET-PLACE"));
    let handler = find(&titled, b"hdlr") - 4;
    let grown = boxed(b"hdlr", &[b"\0\0\0\0GPS!pictGPS!GPS!GPS!", SECRET, b"\0"].concat());
    let more = grown.len() as u32 - number(&titled, handler);
    let old = number(&titled, handler) as usize;
    titled.splice(handler..handler + old, grown);
    let meta = find(&titled, b"meta") - 4;
    let length = number(&titled, meta) + more;
    titled[meta..meta + 4].copy_from_slice(&length.to_be_bytes());
    for item in 0..2 {
        let at = place(&titled, item);
        let moved = number(&titled, at) + more;
        titled[at..at + 4].copy_from_slice(&moved.to_be_bytes());
    }
    for source in [plain, titled] {
        let made = made(&source).await.unwrap();
        assert!(!holds(&made, SECRET) && holds(&made, b"PIXELSTHUMB") && holds(&made, b"hvc1\0"));
        // Loại của bộ xử lý (file mẫu đầu không ghi) còn nguyên, chỗ để dành quanh nó thành 0.
        assert_eq!(holds(&made, b"\0\0\0\0pict\0\0\0\0"), holds(&source, b"pict"));
        assert!(!holds(&made, b"GPS!"));
    }
}

/// Mục metadata trỏ vào đầu file, vào `meta`, hay trùm qua đầu một hộp: xoá nó là hỏng file, nên từ chối.
#[tokio::test]
async fn metadata_tro_vao_cau_truc_thi_tu_choi() {
    let exif = [&[0; 4][..], &exif_block(6)].concat();
    for (kind, mime) in [(b"Exif", ""), (b"mime", XMP_TYPE)] {
        let source = heif_of(1, &[PIXELS, (kind, mime, &exif)]);
        assert!(made(&source).await.is_ok());
        let (at, data) = (place(&source, 1), find(&source, b"mdat") + 4);
        let moved = |start: usize, length: usize| {
            let mut moved = source.clone();
            moved[at..at + 4].copy_from_slice(&(start as u32).to_be_bytes());
            moved[at + 4..at + 8].copy_from_slice(&(length as u32).to_be_bytes());
            moved
        };
        let after = data + PIXELS.2.len();
        for (name, start, length) in [
            ("đầu file", 0, 30),
            ("trong meta", find(&source, b"iprp"), 40),
            ("đầu hộp mdat", data - 8, 8),
            ("từ meta qua mdat", data - 20, 12),
        ] {
            let refused = made(&moved(start, length)).await.unwrap_err();
            assert!(refused.contains("overlaps"), "{kind:?} {name}: {refused}");
        }
        // Trong `mdat` mà không đúng khối thật: chỉ là byte bị xoá.
        let made = made(&moved(after + 2, exif.len() - 2)).await.unwrap();
        assert!(!tells(&made) && holds(&made, b"PIXELS"));
        // Rỗng: không có gì để xoá.
        assert!(self::made(&moved(after, 1)).await.is_ok());
    }
    // Trong hộp lạ đứng giữa, vốn bị xoá: được. Lấn sang hộp sau: không.
    let source = heif_of(1, &[PIXELS, (b"mime", XMP_TYPE, b"x")]);
    let data = find(&source, b"mdat") - 4;
    let mut padded = source.clone();
    padded.splice(data..data, boxed(b"skip", SECRET));
    let shift = SECRET.len() as u32 + 8;
    let first = place(&padded, 0);
    let moved = number(&padded, first) + shift;
    padded[first..first + 4].copy_from_slice(&moved.to_be_bytes());
    let second = place(&padded, 1);
    padded[second..second + 4].copy_from_slice(&(data as u32 + 8).to_be_bytes());
    for (length, fine) in [(SECRET.len(), true), (SECRET.len() + 1, false)] {
        padded[second + 4..second + 8].copy_from_slice(&(length as u32).to_be_bytes());
        let made = made(&padded).await;
        assert_eq!(made.is_ok(), fine, "{length}");
        assert!(made.is_err() || !tells(&made.unwrap()));
    }
}

/// Ảnh động có một track; `parts`: hộp thêm vào track, `inner`: hộp thêm vào `minf`, `codec`: tên bộ nén.
fn film(parts: &[u8], inner: &[u8], codec: &[u8]) -> Vec<u8> {
    let table = |name: &[u8; 4], numbers: &[u32]| boxed(name, &wide(numbers));
    let mut frame = vec![0; 78];
    frame[42..42 + codec.len()].copy_from_slice(codec);
    frame.extend(boxed(b"av1C", b"SETTINGS"));
    let build = |place: u32| {
        let index = [
            boxed(b"stsd", &[&wide(&[0, 1])[..], &boxed(b"av01", &frame)].concat()),
            table(b"stsz", &[0, 6, 1]),
            table(b"stsc", &[0, 1, 1, 1, 1]),
            table(b"stco", &[0, 1, place]),
        ];
        let minf = boxed(b"minf", &[inner, &boxed(b"stbl", &index.concat())].concat());
        let handler = boxed(b"hdlr", &[&[0; 8][..], b"pict", &[0; 12], SECRET].concat());
        // Ngôn ngữ của track: chữ dài tuỳ ý.
        let language = boxed(b"elng", &[&[0; 4][..], SECRET].concat());
        let media = boxed(b"mdia", &[boxed(b"mdhd", &[0; 24]), language, handler, minf].concat());
        // Track số 7: ngay sau bản, cờ và hai giờ.
        let head = boxed(b"tkhd", &wide(&[0, 0, 0, 7, 0]));
        let track = boxed(b"trak", &[&head[..], parts, &media].concat());
        let moov = boxed(b"moov", &[boxed(b"mvhd", &[0; 24]), track].concat());
        [boxed(b"ftyp", b"avis\0\0\0\0avis"), moov].concat()
    };
    let place = build(0).len() as u32 + 8;
    [build(place), boxed(b"mdat", &[b"FRAMES", SECRET].concat())].concat()
}

#[tokio::test]
async fn phim_chi_giu_so_trong_hop_quan_he() {
    let clean_film =
        async |source: &[u8]| Ok::<_, &str>(clean("image/avif", source).await?.apply(source));
    let row = wide(&[0, 1, 40, 0, 1 << 16]);
    let parts = [
        boxed(
            b"tref",
            &[boxed(b"auxl", &wide(&[7])), boxed(b"text", SECRET), boxed(b"cdsc", SECRET)].concat(),
        ),
        boxed(
            b"edts",
            &[boxed(b"elst", &[&row[..], SECRET].concat()), boxed(b"text", SECRET)].concat(),
        ),
        boxed(b"trgr", &boxed(b"ster", &[&wide(&[0, 5])[..], SECRET].concat())),
    ];
    let link = boxed(b"url ", &[&[0, 0, 0, 0][..], SECRET].concat());
    let inner = boxed(b"dinf", &boxed(b"dref", &[&wide(&[0, 1])[..], &link].concat()));
    let source = film(&parts.concat(), &inner, SECRET);
    let made = clean_film(&source).await.unwrap();
    assert!(tells(&source) && !tells(&made) && made.len() == source.len());
    let elst = [b"elst", &row[..]].concat();
    for kept in
        [&b"FRAMES"[..], b"auxl\0\0\0\x07", &elst, b"ster\0\0\0\0\0\0\0\x05", b"av1CSETTINGS"]
    {
        assert!(holds(&made, kept), "{}", String::from_utf8_lossy(kept));
    }
    // Bảng dời giờ bản 1: mỗi hàng 20 byte.
    let long = [&[1, 0, 0, 0][..], &wide(&[1, 0, 40, 0, 0, 1 << 16])].concat();
    let source = film(&boxed(b"edts", &boxed(b"elst", &[&long[..], SECRET].concat())), &[], b"");
    let made = clean_film(&source).await.unwrap();
    assert!(!tells(&made) && holds(&made, &long));

    for (name, parts) in [
        ("kênh trong suốt của track không có", boxed(b"tref", &boxed(b"auxl", &wide(&[8])))),
        ("chữ trong quan hệ cần để hiện", boxed(b"tref", &boxed(b"prem", b"\0\0\0\x07x"))),
        ("bảng dời giờ cụt", boxed(b"edts", &boxed(b"elst", &wide(&[0, 9, 40, 0, 1])))),
        ("bảng dời giờ rỗng", boxed(b"edts", &boxed(b"elst", b"\0"))),
    ] {
        assert!(clean_film(&film(&parts, &[], b"")).await.is_err(), "{name}");
    }
}
