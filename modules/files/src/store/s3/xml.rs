// Đọc trả lời XML của S3 mà `rusty-s3` không đọc giúp: `ListParts` và thân lỗi. Tìm thẳng theo tên thẻ, không thêm thư
// viện XML: chỉ cần vài trường, và chữ trong thẻ được giải mã thực thể đúng chuẩn XML (`unescape`).

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::storage::UploadedPart;

use super::storage_error;

/// Đọc trả lời `ListParts`: các phần (số, cỡ, ETag) và số phần để đọc trang sau (`None`: trang cuối). Tự đọc thay
/// `ListParts::parse_response` của `rusty-s3`: nó đòi phần tử gốc `ListPartsResult` và từ chối mọi biến thể, trong khi
/// dịch vụ tương thích S3 trả khác nhau (moto: `ListPartsResponse`). Chỉ cần ba trường của mỗi `<Part>` và hai trường
/// phân trang, nên tìm thẳng theo tên thẻ, bỏ qua phần còn lại.
pub(super) fn parse_list_parts(body: &str) -> Result<(Vec<UploadedPart>, Option<u16>), Error> {
    let invalid = || storage_error("ListParts: unexpected answer");
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("<Part>") {
        let after = &rest[start + "<Part>".len()..];
        let end = after.find("</Part>").ok_or_else(invalid)?;
        let part = &after[..end];
        let number = text(part, "PartNumber").and_then(|text| text.trim().parse().ok());
        let size = text(part, "Size").and_then(|text| text.trim().parse().ok());
        // ETag gửi lại nguyên văn trong `CompleteMultipartUpload`: phải giải mã đúng, không thì S3 báo `InvalidPart`
        // (MinIO viết dấu nháy là `&#34;`, AWS là `&quot;`).
        let etag = text(part, "ETag");
        let (Some(number), Some(size), Some(etag)) = (number, size, etag) else {
            return Err(invalid());
        };
        parts.push(UploadedPart::new(number, size, etag));
        rest = &after[end + "</Part>".len()..];
    }
    // Trường phân trang nằm ngoài các `<Part>`: đọc trên thân đã bỏ chúng đi cho chắc.
    let outside = body
        .split("<Part>")
        .map(|piece| piece.split_once("</Part>").map_or(piece, |(_, tail)| tail));
    let outside: String = outside.collect();
    let truncated = text(&outside, "IsTruncated").is_some_and(|text| text.trim() == "true");
    let next = match truncated {
        true => Some(
            text(&outside, "NextPartNumberMarker")
                .and_then(|text| text.trim().parse().ok())
                .ok_or_else(invalid)?,
        ),
        false => None,
    };
    Ok((parts, next))
}

/// `Code: Message` trong thân lỗi XML của S3 (rỗng: thân trống, vd lỗi của `HEAD`).
pub(super) fn s3_error(body: &str) -> String {
    match (text(body, "Code"), text(body, "Message")) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        (Some(code), None) => code,
        _ => body.chars().take(200).collect(),
    }
}

/// Chữ (đã giải mã thực thể) trong thẻ `<tag>…</tag>` đầu tiên của `xml`.
pub(super) fn text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{tag}>"))?;
    Some(unescape(&xml[start..start + end]))
}

/// Giải mã thực thể XML trong chữ của một thẻ: năm thực thể có tên (`&quot;` `&apos;` `&lt;` `&gt;` `&amp;`), mã số
/// thập phân (`&#34;`) và thập lục phân (`&#x22;`). Một lượt từ trái sang phải, nên `&amp;quot;` ra `&quot;` chứ không
/// ra `"`. Mã không hợp lệ (tên lạ, số ngoài Unicode, thiếu `;`) giữ nguyên văn: S3 không gửi chúng, và giữ nguyên
/// dễ nhận ra hơn là đoán.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        // Tìm `;` trong khoảng ngắn (đủ cho `#x10FFFF` kèm số 0 đứng đầu) để `&` lẻ không quét cả chuỗi.
        let decoded = after
            .char_indices()
            .take(32)
            .find(|(_, c)| *c == ';')
            .and_then(|(end, _)| entity(&after[..end]).map(|c| (c, end)));
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Ký tự của thực thể `name` (phần giữa `&` và `;`).
fn entity(name: &str) -> Option<char> {
    match name {
        "quot" => Some('"'),
        "apos" => Some('\''),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    u32::from_str_radix(hex, 16).ok()?
                }
                None if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
                    number.parse().ok()?
                }
                _ => return None,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn etags(body: &str) -> Vec<(u32, u64, String)> {
        let (parts, _) = parse_list_parts(body).unwrap();
        parts.iter().map(|part| (part.number, part.size, part.etag.clone())).collect()
    }

    /// `ListParts` như S3 trả (kèm `Initiator`, `Owner`, `StorageClass`, checksum): đọc được phần, cỡ, ETag, trang sau.
    #[test]
    fn doc_list_parts_cua_s3() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?>
<ListPartsResponse xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Bucket>b</Bucket><Key>k</Key><UploadId>u</UploadId><PartNumberMarker>0</PartNumberMarker><NextPartNumberMarker>2</NextPartNumberMarker><MaxParts>2</MaxParts><IsTruncated>true</IsTruncated><Part><PartNumber>1</PartNumber><LastModified>2026-12-10T05:12:52.000Z</LastModified><ETag>"aa"</ETag><Size>10</Size></Part><Part><PartNumber>2</PartNumber><LastModified>2026-12-10T05:12:52.000Z</LastModified><ETag>&quot;bb&quot;</ETag><ChecksumCRC32>x</ChecksumCRC32><Size>3</Size></Part><Initiator><ID>i</ID><DisplayName>d</DisplayName></Initiator><Owner><DisplayName>d</DisplayName><ID>i</ID></Owner><StorageClass>STANDARD</StorageClass></ListPartsResponse>"#;
        assert_eq!(etags(body), [(1, 10, "\"aa\"".to_owned()), (2, 3, "\"bb\"".to_owned())]);
        assert_eq!(parse_list_parts(body).unwrap().1, Some(2));
        let last =
            body.replace("<IsTruncated>true</IsTruncated>", "<IsTruncated>false</IsTruncated>");
        assert_eq!(parse_list_parts(&last).unwrap().1, None);
    }

    /// Test xâm nhập 0.0.5: MinIO viết dấu nháy của ETag bằng mã số `&#34;`. Trước đây chỉ giải `&quot;`, ETag gửi lại
    /// sai và `CompleteMultipartUpload` bị từ chối (400 `InvalidPart`).
    #[test]
    fn doc_list_parts_cua_minio_etag_ma_so() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListPartsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Bucket>b</Bucket><Key>k</Key><UploadId>u</UploadId><Initiator><ID>i</ID><DisplayName>d</DisplayName></Initiator><Owner><ID>i</ID><DisplayName>d</DisplayName></Owner><StorageClass>STANDARD</StorageClass><PartNumberMarker>0</PartNumberMarker><NextPartNumberMarker>2</NextPartNumberMarker><MaxParts>1000</MaxParts><IsTruncated>false</IsTruncated><Part><PartNumber>1</PartNumber><ETag>&#34;0d4bd1e9a2e7a5e3c0e4e6f0f2b1c8d7&#34;</ETag><LastModified>2026-12-10T05:12:52.000Z</LastModified><Size>5242880</Size></Part><Part><PartNumber>2</PartNumber><ETag>&#x22;ab&#X22;</ETag><LastModified>2026-12-10T05:12:52.000Z</LastModified><Size>7</Size></Part></ListPartsResult>"#;
        assert_eq!(
            etags(body),
            [
                (1, 5_242_880, "\"0d4bd1e9a2e7a5e3c0e4e6f0f2b1c8d7\"".to_owned()),
                (2, 7, "\"ab\"".to_owned())
            ]
        );
        assert_eq!(parse_list_parts(body).unwrap().1, None);
    }

    #[test]
    fn giai_ma_thuc_the_xml() {
        assert_eq!(unescape("&quot;a&apos;&lt;b&gt;&amp;"), "\"a'<b>&");
        assert_eq!(unescape("&#34;x&#x22;&#X41;&#233;"), "\"x\"Aé");
        assert_eq!(unescape("&#x0000000022;"), "\"");
        // Một lượt: `&amp;` ra `&`, không giải tiếp.
        assert_eq!(unescape("&amp;quot;&amp;#34;"), "&quot;&#34;");
        // Mã không hợp lệ giữ nguyên văn.
        assert_eq!(
            unescape("a & b &foo; &#; &#x; &#xZZ; &#1114112; &#55296; &quot"),
            "a & b &foo; &#; &#x; &#xZZ; &#1114112; &#55296; &quot"
        );
        assert_eq!(unescape("không có gì"), "không có gì");
        assert_eq!(unescape("&&quot;"), "&\"");
    }

    #[test]
    fn doc_loi_xml_cua_s3() {
        let body = "<?xml version=\"1.0\"?><Error><Code>NoSuchBucket</Code><Message>The bucket does not \
                    exist</Message></Error>";
        assert_eq!(s3_error(body), "NoSuchBucket: The bucket does not exist");
        let quoted =
            "<Error><Code>InvalidPart</Code><Message>Part &#34;1&#34; &amp; more</Message></Error>";
        assert_eq!(s3_error(quoted), "InvalidPart: Part \"1\" & more");
        assert_eq!(s3_error(""), "");
    }
}
