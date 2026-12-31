//! Ảnh nằm trong chữ của SVG: viết kiểu nào cũng được tìm thấy và làm sạch, chữ quanh nó giữ nguyên, thời gian không tăng vọt.

use super::tests::{SECRET, base64, clean, holds, jpeg, tells};

fn percent(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

/// Mọi chuỗi base64 dài trong `text`, đã giải mã.
fn inner(text: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let runs = text.split(|byte| !(byte.is_ascii_alphanumeric() || b"+/=".contains(byte)));
    let engine = base64::engine::general_purpose::STANDARD;
    runs.filter(|run| run.len() > 60)
        .flat_map(|run| engine.decode(run).unwrap_or_default())
        .collect()
}

/// Nhãn của ảnh nhúng trong SVG do người viết file đặt: ảnh được nhận theo nội dung, viết kiểu nào cũng được làm sạch.
#[tokio::test]
async fn anh_nhung_trong_svg_nhan_theo_noi_dung() {
    let picture = base64(&jpeg(6));
    let page = base64(format!("<img src='data:image/jpeg;base64,{picture}'>").as_bytes());
    for link in [
        format!("href=\"data:;base64,{picture}\""),
        format!("href=\"data:img/jpeg;base64,{picture}\""),
        format!("href=\"data:text/plain;base64,{picture}\""),
        format!("href='DATA:binary/octet-stream;base64,{picture}'"),
        format!("href=\"data&#58;image&#47;jpeg;base64,{picture}\""),
        format!("href=\"data:text/html;base64,{page}\""),
        format!("style=\"background:url(&quot;data:image/jpeg;base64,{picture}&quot;)\""),
        format!("content=\"&lt;a style=&quot;image=data:image/jpeg,{picture};x=1;&quot;/&gt;\""),
    ] {
        let source = format!("<svg><image {link}/><path/></svg>").into_bytes();
        assert!(tells(&inner(&source)) || link.contains("html"), "{}", &link[..40]);
        let made = clean("image/svg+xml", &source).await;
        let made = made.unwrap_or_else(|reason| panic!("{}: {reason}", &link[..40]));
        let made = made.apply(&source);
        let pictures = inner(&made);
        assert!(pictures.len() > 500 && !tells(&pictures), "{}", &link[..40]);
        assert!(!tells(&inner(&pictures)) && made.ends_with(b"/><path/></svg>"), "{}", &link[..40]);
    }
    // Cách viết khác của cùng một ảnh: ngắt dòng, đuôi `#…`, chữ thay bằng ký hiệu của XML, CSS, JavaScript, không ghi nhãn.
    let lines = |width: usize, end: &str| {
        let parts = picture.as_bytes().chunks(width).map(|part| String::from_utf8_lossy(part));
        parts.collect::<Vec<_>>().join(end)
    };
    let drawn = format!("<svg><metadata>{}</metadata></svg>", String::from_utf8_lossy(SECRET));
    let coded = |text: &str| text.bytes().map(|byte| format!("&#{byte};")).collect::<String>();
    let icon = base64(b"<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0h9v9'/></svg>");
    let holder = base64(format!("<svg><image href='data:;base64,{picture}'/></svg>").as_bytes());
    for text in [
        format!("<image href=\"data:;base64,{picture}#x\"/>"),
        format!("<image href=\"data:image/jpeg;base64,{}\"/>", lines(76, "%0D%0A")),
        // Dòng đầu ngắn: phần mềm gập dòng tính cả phần đầu của thẻ.
        format!("<image href=\"data:image/jpeg;base64,{}\n{}\"/>", &picture[..8], &picture[8..]),
        format!("<image href=\"data:;base64,\n  {}\n{}\"/>", &picture[..5], &picture[5..]),
        format!(
            "<text>Put &lt;metadata&gt; in</text><image href=\"data:image/svg+xml,{}\"/>",
            percent(&drawn)
        ),
        format!("<image href=\"data:octet/stream;bas&#10;e64,{}&#32;\"/>", lines(60, "&#x0A;")),
        format!("<image href=\"data:image/svg+xml;base64,{}#icon\"/>", base64(drawn.as_bytes())),
        format!("<image href=\"data:image/svg+xml,{}\"/>", base64(drawn.as_bytes())),
        format!("<image href=\"data:image/svg+xml,{}\"/>", coded(&drawn)),
        format!("<image href=\"data:image/svg+xml,{}%0A#x\"/>", percent(&drawn)),
        format!("<image href=\"&#100;ata&#058;image/jpeg;base64,{picture}\"/>"),
        format!("<a b=\"data%3Aimage%2Fjpeg%3Bbase64%2C{}\"/>", picture.replace('+', "%2B")),
        format!("<style>a{{b:url(\\64 ata:image/jpeg;base64\\2c {})}}</style>", lines(60, "\\\n")),
        format!("<style><![CDATA[a{{b:url('data:image/svg,<svg>{drawn}')}}]]></style>"),
        format!("<script>x = \"{}\"</script>", picture.replace('/', "\\/").replace('+', "\\u002B")),
        format!("<image href=\"data:text/css,a%7Bb:url(%22data:;base64,{picture}%22)%7D\"/>"),
        format!(
            "<image href=\"data:text/css;base64,{}\"/>",
            base64(&[&b"/* \xE9 */ a{b:url(data:;base64,"[..], picture.as_bytes(), b")}"].concat())
        ),
        // Sơ đồ của draw.io: nhiều ảnh trong một thuộc tính, không ghi `;base64`.
        format!(
            "<g content=\"&lt;mxCell style=&quot;image=data:image/svg+xml,{icon};x=1;&quot;&gt;&lt;mxGeometry/&gt;\
             &lt;mxCell style=&quot;image=data:image/svg+xml,{holder};&quot;/&gt;\
             &lt;mxCell value=&quot;&amp;lt;metadata&amp;gt;SECRET-PLACE&amp;lt;/metadata&amp;gt;&quot;/&gt;\
             &lt;mxCell style=&quot;image=data:image/jpeg,{picture};&quot;/&gt;\"/>"
        ),
    ] {
        let source = format!("<svg>{text}<path/></svg>");
        let made = clean("image/svg+xml", source.as_bytes()).await;
        let made = made.unwrap_or_else(|reason| panic!("{text}: {reason}"));
        assert!(!made.is_whole(source.len() as u64), "{text}");
        let made = String::from_utf8(made.apply(source.as_bytes())).unwrap();
        let pictures = inner(made.as_bytes());
        assert!(
            !tells(made.as_bytes()) && !tells(&pictures) && !tells(&inner(&pictures)),
            "{text}"
        );
        assert!(made.ends_with("/><path/></svg>") || made.ends_with("><path/></svg>"), "{made}");
        // Chữ quanh ảnh giữ nguyên.
        for kept in ["#x\"/>", "#icon\"/>", "%22)%7D", "&gt;&lt;mxGeometry/&gt;", icon.as_str()] {
            assert_eq!(made.contains(kept), source.contains(kept), "{kept} {made}");
        }
    }
    // Ngay trong khai báo của file.
    let source =
        format!("<!DOCTYPE svg [<!ENTITY r \"{picture}\">]><svg><a b=\"data:;base64,&r;\"/></svg>");
    let made = clean("image/svg+xml", source.as_bytes()).await.unwrap().apply(source.as_bytes());
    assert!(!tells(&inner(&made)) && holds(&made, b"&r;"));
    // Không đọc chắc được: từ chối, không phát nguyên.
    let wide: Vec<u8> = drawn.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for source in [
        "<svg><image href=\"data:image/jpeg,%ff%d8%ff%e1%00\"/></svg>".to_owned(),
        format!("<svg><image href=\"data:;base64,{}\"/></svg>", base64(&wide)),
        format!(
            "<svg><image href=\"data:image/x-psd;base64,{}\"/></svg>",
            base64(&[&b"8BPS\0"[..], &[1; 90]].concat())
        ),
        "<svg><g exif:GPSLatitude=\"1\"/></svg>".to_owned(),
    ] {
        assert!(clean("image/svg+xml", source.as_bytes()).await.is_err(), "{source}");
    }
    // File hết ngay giữa một mẩu: không panic.
    for end in ["&lt;", "&lt;metadata&gt;&lt;", "&amp;", "&", "%", "%3", "\\", "=", "AAAA="] {
        let source = format!("<svg/>{end}");
        assert_eq!(
            clean("image/svg+xml", source.as_bytes()).await.unwrap().size(),
            source.len() as u64
        );
    }
    for kind in ["image/svg+xml", "application/octet-stream", "text/xml"] {
        assert!(clean(kind, &wide).await.is_err(), "{kind}");
    }
    let many = "&lt;metadata&gt;".repeat(100_000);
    let mut unfinished = vec![format!("<svg><text>{many}</text></svg>&lt;/metadata")];
    unfinished.push(format!("<svg a=\"{many}&lt;/metadata\"/>"));
    unfinished
        .push(format!("<svg><style>{}%3C/metadata</style></svg>", many.replace("&lt;", "%3C")));
    unfinished.push(format!("<svg><![CDATA[{}</metadata]]></svg>", many.replace("&lt;", "<")));
    unfinished.push(format!("<svg><g {}/></svg>", "&lt;metadata \"\" ".repeat(100_000)));
    for source in unfinished {
        let _ = clean("image/svg+xml", source.as_bytes()).await;
    }
    let late = format!("<!--{}-->{drawn}", "x".repeat(super::SVG_HEAD as usize));
    assert!(clean("text/xml", late.as_bytes()).await.is_err());
    // Mẩu dở dang lặp hàng triệu lần: mỗi byte chỉ được đọc một số lần cố định, không thì mất hàng giờ.
    for many in [
        "&lt;metadata ",
        "&lt;metadata&gt;",
        "&lt;/metadata",
        "\\d\n",
        "data:,",
        "&amp;",
        "a ",
        "%",
    ] {
        let source = format!("<svg><text>{}</text></svg>", many.repeat(4_000_000 / many.len()));
        assert!(clean("image/svg+xml", source.as_bytes()).await.is_ok(), "{many}");
    }

    // Không phải ảnh, hay không đủ dài để là ảnh: không đụng tới.
    for whole in [
        "<svg><!DOCTYPE></svg>",
        "<!DOCTYPE svg [ <!-- don't --> <!ENTITY a \"b\"> ]><svg/>",
        "<svg><image href=\"data:image/png;base64,\"/><text>data:image/png…, and more</text></svg>",
        "<svg><style>a{src:url(data:font/woff2;base64,AAAA)}</style></svg>",
        "<!DOCTYPE svg [<!ENTITY ns \"http://www.w3.org/2000/svg\">]><svg xmlns=\"&ns;\"/>",
        "<svg><text>data: a, data: b, data: c, data: d, data: e, data: f</text></svg>",
        "<!DOCTYPE svg [ <!-- <!ENTITY x> --> ]><svg><style>g>#a{b:c}</style><text>#1</text></svg>",
        "<svg><text>&lt;metadata&gt;</text><text>&lt;/metadata&gt;</text></svg>",
        "<svg><g title=\"List&lt;Metadata\"/><g title='&lt;metadata&gt;' id='&lt;/metadata&gt;'/></svg>",
        "<svg><a href=\"/v8/developers/documentation/reference/objects\"/></svg>",
        "<svg><desc>&lt;metadata&gt; is where a drawing says what it shows.</desc></svg>",
        "<svg><desc>Write data:image/png;base64, followed by the content of the picture, encoded, \
         and nothing else at all in the address of the picture.</desc></svg>",
        "<svg id=\"metadata: a, b\"><text>100% d\\d &amp; data</text></svg>",
    ] {
        let plan = clean("image/svg+xml", whole.as_bytes()).await;
        let made =
            plan.unwrap_or_else(|reason| panic!("{whole}: {reason}")).apply(whole.as_bytes());
        assert_eq!(String::from_utf8(made).unwrap(), whole);
    }
}
