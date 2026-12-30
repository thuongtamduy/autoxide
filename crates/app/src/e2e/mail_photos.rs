//! Ảnh đính kèm đi ra ngoài không mang nơi chụp, cả hai database, với module `files` thật: byte tới máy chủ SMTP là bản đã bỏ
//! metadata, file khác nguyên từng byte; ảnh không bỏ được thì thư bị từ chối lúc yêu cầu, thất bại một lần nếu đã nhận.

use std::path::PathBuf;

use autoxide_kernel::access::Principal;
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_mail::api::MailCheck;
use autoxide_testkit::{TestApp, TestDatabase};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::{ImageBuffer, ImageFormat, Rgb};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use uuid::Uuid;

const LOCATION_NOT_REMOVABLE: &str = "mail.attachment_location_not_removable";
const ADA: u128 = 0xada;
/// Toạ độ giả, đứng trong khối EXIF của ảnh test.
const PLACE: &[u8] = b"GPS 12.34N 56.78E";
const PDF: &[u8] = b"%PDF-1.7\n\xE2\xE3\xCF\xD3\nGPS 12.34N 56.78E\n%%EOF\n";
/// File Photoshop: không bỏ được metadata.
const PSD: &[u8] = b"8BPS\0\x01 GPS 12.34N 56.78E";

/// Thư mục riêng của một test (file, thư `.eml`), tự xoá khi xong.
struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        Dirs(std::env::temp_dir().join(format!("autoxide-mail-photo-{}", Uuid::now_v7())))
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// Mọi thư `.eml` đã ghi.
    fn written(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.0.join("mail")) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, dirs: &Dirs, extra: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dirs.path("mail"))
        .setting("AUTOXIDE_FILES_DIR", &dirs.path("files"));
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    builder
        .user("ada", ADA, &["files.upload"])
        .user("reader", 0x4ead, &["mail.messages.read"])
        .publish_users()
        .module(autoxide_mail::module())
        .module(autoxide_files::module())
        .build()
        .await
        .unwrap()
}

/// Một ảnh JPEG không metadata, và cùng ảnh đó mang `metadata` byte EXIF bắt đầu bằng toạ độ.
fn photo(metadata: usize) -> (Vec<u8>, Vec<u8>) {
    let mut plain = Vec::new();
    ImageBuffer::from_fn(48, 32, |x, y| Rgb([x as u8, y as u8, 7]))
        .write_to(&mut std::io::Cursor::new(&mut plain), ImageFormat::Jpeg)
        .unwrap();
    let mut exif = [b"Exif\0\0", PLACE].concat();
    exif.resize(metadata, b' ');
    let length = u16::try_from(exif.len() + 2).unwrap().to_be_bytes();
    let tagged = [&plain[..2], &[0xFF, 0xE1], &length, &exif, &plain[2..]].concat();
    (plain, tagged)
}

async fn upload(app: &TestApp, name: &str, content_type: &str, content: &[u8]) -> Uuid {
    let (status, body) = super::file_upload::upload(app, "ada", name, content_type, content).await;
    assert_eq!(status, 200, "{body}");
    body["data"]["file"]["id"].as_str().unwrap().parse().unwrap()
}

/// Máy chủ SMTP giả nhận đúng một thư: cổng của nó, và nội dung thư (phần `DATA`) khi đã nhận xong.
async fn smtp() -> (u16, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let receiving = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = socket.into_split();
        let mut lines = BufReader::new(reader).lines();
        writer.write_all(b"220 fake ESMTP\r\n").await.unwrap();
        let mut data: Option<String> = None;
        while let Some(line) = lines.next_line().await.unwrap() {
            let reply: &[u8] = match &mut data {
                Some(data) if line == "." => {
                    writer.write_all(b"250 queued\r\n").await.unwrap();
                    return std::mem::take(data);
                }
                Some(data) => {
                    data.push_str(&line);
                    data.push('\n');
                    continue;
                }
                None if line == "DATA" => {
                    data = Some(String::new());
                    b"354 go ahead\r\n"
                }
                None => b"250 ok\r\n",
            };
            writer.write_all(reply).await.unwrap();
        }
        panic!("the connection closed before a mail came");
    });
    (port, receiving)
}

fn mail(files: &[Uuid]) -> Mail {
    let ada = Principal::new(Uuid::from_u128(ADA), ["files.upload".to_owned()]);
    let mail = Mail::new("bob@example.com", "Photos", "See the files.").on_behalf_of(&ada);
    files.iter().fold(mail, |mail, file| mail.attach(*file))
}

/// Nội dung file `name` đính kèm trong thư `text`.
fn attached(text: &str, name: &str) -> Vec<u8> {
    let (_, part) = text.split_once(&format!("filename=\"{name}\"")).unwrap_or_else(|| {
        panic!("{name} is not attached: {text}");
    });
    // Dòng đầu là phần còn lại của chính dòng `Content-Disposition`; nội dung bắt đầu sau dòng trống kết thúc header.
    let body = part.lines().skip(1).skip_while(|line| !line.is_empty()).skip(1);
    let body: String = body.take_while(|line| !line.starts_with("--")).collect();
    STANDARD.decode(body).unwrap()
}

fn holds_place(content: &[u8]) -> bool {
    content.windows(PLACE.len()).any(|window| window == PLACE)
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// Trạng thái và mã lỗi của mọi thư, cũ trước.
async fn log(app: &TestApp) -> Vec<(String, Option<String>)> {
    let answer = app.get("/api/v1/mail/messages?order=asc").token("reader").send().await.unwrap();
    let rows = answer.json()["data"].as_array().unwrap().clone();
    let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
    rows.iter().map(|row| (text(&row["status"]).unwrap(), text(&row["failure"]))).collect()
}

#[tokio::test]
async fn anh_toi_may_chu_smtp_khong_con_noi_chup() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let (port, received) = smtp().await;
        let url = format!("smtp://127.0.0.1:{port}");
        let app = app(test, &dirs, &[("AUTOXIDE_MAIL_SMTP_URL", &url)]).await;
        let tenant = app.default_tenant();
        let (plain, tagged) = photo(200);
        assert!(holds_place(&tagged));
        let picture = upload(&app, "photo.jpg", "image/jpeg", &tagged).await;
        let document = upload(&app, "terms.pdf", "application/pdf", PDF).await;

        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, mail(&[picture, document])).await.unwrap();
        drain(&app).await;

        let text = received.await.unwrap();
        let sent = attached(&text, "photo.jpg");
        assert!(!holds_place(&sent));
        // Chỉ đúng khối metadata bị bỏ: từng byte còn lại, nên cả điểm ảnh, y hệt.
        assert_eq!(sent, plain);
        let pixels = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().into_rgb8();
        assert_eq!(pixels(&sent), pixels(&tagged));
        assert_eq!(attached(&text, "terms.pdf"), PDF);
        assert_eq!(log(&app).await, [("sent".to_owned(), None)]);
    })
    .await
    .unwrap();
}

/// Lúc yêu cầu: một lỗi nêu mọi ảnh như vậy ở đúng ô của người gọi, không gì vào hàng. `MailCheck` trả lời y hệt.
#[tokio::test]
async fn anh_khong_bo_duoc_noi_chup_bi_tu_choi_ngay() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[("AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES", "600")]).await;
        let tenant = app.default_tenant();
        let psd = "image/vnd.adobe.photoshop";
        let good = upload(&app, "photo.jpg", "image/jpeg", &photo(200).1).await;
        let first = upload(&app, "a.psd", psd, PSD).await;
        let damaged = upload(&app, "b.jpg", "image/jpeg", b"\xFF\xD8\xFF\xE0\0\x10JFIF").await;

        let asked = mail(&[good, good, first, damaged]);
        let sent = app.api::<dyn Mailer>().unwrap().send(&tenant, asked.clone()).await;
        let checked = app.api::<dyn MailCheck>().unwrap().check(&tenant, &asked).await;
        for error in [sent.unwrap_err(), checked.unwrap_err()] {
            assert_eq!(error.code(), LOCATION_NOT_REMOVABLE);
            assert_eq!(error.kind().status(), 422);
            let fields: Vec<_> =
                error.fields().iter().map(|one| (one.field.as_str(), one.code.as_str())).collect();
            let expected = [
                ("attachments[2]", LOCATION_NOT_REMOVABLE),
                ("attachments[3]", LOCATION_NOT_REMOVABLE),
                // Ảnh còn lại một mình đã quá giới hạn 600 byte, cả bản sạch lẫn bản gốc.
                ("attachments", "too_large"),
            ];
            assert_eq!(fields, expected);
            for (field, id) in error.fields().iter().zip([first, damaged]) {
                assert!(field.message.contains(&id.to_string()), "{}", field.message);
                assert!(field.message.contains("JPEG, PNG, WebP or AVIF"), "{}", field.message);
            }
        }
        drain(&app).await;
        assert!(dirs.written().is_empty());
        assert!(log(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Thư đã nhận trước khi biết ảnh hỏng (xếp trong transaction, như thư nằm sẵn trong hàng từ bản cũ): thất bại một lần, có
/// mã trong nhật ký, không thử lại, không vào dead-letter.
#[tokio::test]
async fn thu_da_nhan_thi_that_bai_mot_lan() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let good = upload(&app, "photo.jpg", "image/jpeg", &photo(200).1).await;
        let bad = upload(&app, "a.psd", "image/vnd.adobe.photoshop", PSD).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send_in(&transaction, &tenant, mail(&[good, bad])).await.unwrap();
        transaction.commit().await.unwrap();
        drain(&app).await;
        let failed = ("failed".to_owned(), Some(LOCATION_NOT_REMOVABLE.to_owned()));
        assert_eq!(log(&app).await, [failed]);
        assert!(dirs.written().is_empty(), "thư không được gửi");
        let unfinished: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let read = autoxide_testkit::all_tenants(app.database()).read_latest();
            let sql =
                "SELECT kind FROM mail_jobs WHERE completed_at IS NULL OR last_error IS NOT NULL";
            read.sql(sql).all().await.unwrap()
        };
        assert!(unfinished.is_empty(), "{unfinished:?}");
    })
    .await
    .unwrap();
}

/// Giới hạn tính theo bản gửi đi; bản sạch dài hơn bản gốc (GIF thiếu dấu kết thúc) không làm hỏng thư vừa giới hạn.
#[tokio::test]
async fn gioi_han_tinh_theo_ban_gui_di() {
    TestDatabase::run(async |test| {
        let (plain, tagged) = photo(5000);
        let mut gif = Vec::new();
        ImageBuffer::from_pixel(1, 1, image::Rgba([1u8, 2, 3, 255]))
            .write_to(&mut std::io::Cursor::new(&mut gif), ImageFormat::Gif)
            .unwrap();
        assert_eq!(gif.pop(), Some(0x3B));
        let ended = [&gif[..], b"\x3B"].concat();
        for (name, kind, source, clean, limit) in [
            ("photo.jpg", "image/jpeg", &tagged, &plain, plain.len()),
            ("still.gif", "image/gif", &gif, &ended, gif.len()),
        ] {
            let dirs = Dirs::new();
            let limit = limit.to_string();
            let app = app(test, &dirs, &[("AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES", &limit)]).await;
            let tenant = app.default_tenant();
            let file = upload(&app, name, kind, source).await;
            let mailer = app.api::<dyn Mailer>().unwrap();
            mailer.send(&tenant, mail(&[file])).await.unwrap();
            drain(&app).await;
            let written = dirs.written();
            assert_eq!(written.len(), 1, "{name}: {:?}", log(&app).await);
            assert_eq!(&attached(&written[0], name), clean, "{name}");

            let more = upload(&app, "more.txt", "text/plain", &[b'x'; 40]).await;
            let error = mailer.send(&tenant, mail(&[file, more])).await.unwrap_err();
            assert_eq!(error.fields()[0].code, "too_large", "{name}");
        }
    })
    .await
    .unwrap();
}

/// Nơi lưu hỏng lúc gửi: thư ở lại hàng, nơi lưu chạy lại thì đi.
#[tokio::test]
async fn noi_luu_hong_thi_thu_lai() {
    TestDatabase::run(async |test| {
        test.clock().set(autoxide_kernel::time::Timestamp::now());
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let (plain, tagged) = photo(200);
        let file = upload(&app, "photo.jpg", "image/jpeg", &tagged).await;
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, mail(&[file])).await.unwrap();
        std::fs::rename(dirs.path("files"), dirs.path("away")).unwrap();
        drain(&app).await;
        assert_eq!(log(&app).await, [("queued".to_owned(), None)]);
        let _ = std::fs::remove_dir_all(dirs.path("files"));
        std::fs::rename(dirs.path("away"), dirs.path("files")).unwrap();
        test.clock().advance(autoxide_kernel::time::Duration::from_mins(1));
        drain(&app).await;
        assert_eq!(log(&app).await, [("sent".to_owned(), None)]);
        assert_eq!(attached(&dirs.written()[0], "photo.jpg"), plain);
    })
    .await
    .unwrap();
}

/// Người gửi mất quyền xem ảnh sau khi thư vào hàng: thư thất bại như với mọi file khác, không gửi.
#[tokio::test]
async fn mat_quyen_xem_anh_sau_khi_xep_hang() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let file = upload(&app, "photo.jpg", "image/jpeg", &photo(200).1).await;
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&app.default_tenant(), mail(&[file])).await.unwrap();
        app.users().set("ada", Principal::new(Uuid::from_u128(ADA), Vec::<String>::new()));
        drain(&app).await;
        let failed = ("failed".to_owned(), Some("mail.attachment_unavailable".to_owned()));
        assert_eq!(log(&app).await, [failed]);
        assert!(dirs.written().is_empty(), "thư không được gửi");
    })
    .await
    .unwrap();
}
