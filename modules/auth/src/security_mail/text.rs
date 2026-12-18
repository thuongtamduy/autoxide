//! Chữ người dùng tự đặt (tên key, tên client…) trước khi vào thư bảo mật: một dòng, ngắn, không còn dạng link hay số
//! điện thoại gọi được.

use serde_json::Value;

use super::NAME_MAX;

/// Chữ người dùng tự đặt, trên một dòng (xuống dòng, ký tự điều khiển thành dấu cách) và tối đa [`NAME_MAX`] ký tự:
/// không tách thành đoạn riêng trông như câu của hệ thống trong thư.
pub(super) fn one_line(value: &Value) -> String {
    clip(value.as_str().unwrap_or_default(), NAME_MAX)
}

/// Một dòng, tối đa `max` ký tự, và không còn gì trình đọc thư tự biến thành link: tên do người đã chiếm phiên tự đặt
/// không thành link lừa đảo bấm được trong thư bảo mật thật. Trình đọc thư nhận cả tên miền trần (`acct-help.com`),
/// mọi kiểu hoa thường (`WWW.`), địa chỉ email: nên `.` thành `[.]`, `@` thành `[at]`, `://` bỏ. Ký tự định dạng
/// (đảo chiều chữ U+202E, khoảng trắng không rộng…) bị bỏ: chúng làm chữ hiện khác với chữ thật.
///
/// Dãy từ [`PHONE_DIGITS`] chữ số trở lên (số điện thoại: trình đọc thư biến thành link gọi) bị che phần giữa bằng `*`.
pub(super) fn clip(raw: &str, max: usize) -> String {
    let visible: String = raw.chars().filter(|c| !is_format(*c)).map(ascii_lookalike).collect();
    let words: Vec<&str> = visible
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    // Thay trước rồi mới cắt: kết quả không bao giờ quá `max` ký tự.
    let line = mask_numbers(&words.join(" "));
    let line = line.replace("://", " ").replace('.', "[.]").replace('@', "[at]");
    line.chars().take(max).collect()
}

/// Số chữ số ít nhất của một dãy bị coi là số điện thoại (số cố định Việt Nam ngắn nhất không mã vùng: 7 chữ số).
const PHONE_DIGITS: usize = 7;

/// Che phần giữa mọi dãy có từ [`PHONE_DIGITS`] chữ số trở lên (xen dấu cách, `-`, `.`, `(`, `)`, `+`, `/`, `_` vẫn tính một
/// dãy): giữ hai chữ số đầu và hai chữ số cuối, còn lại thành `*` — trình đọc thư không nhận số có `*` là số gọi được.
fn mask_numbers(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let joins =
        |c: char| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+' | '/' | '_');
    let mut out = String::with_capacity(line.len());
    let mut start = 0;
    while let Some(first) = chars.get(start) {
        let end = if joins(*first) {
            chars[start..].iter().position(|c| !joins(*c)).map_or(chars.len(), |at| start + at)
        } else {
            start + 1
        };
        let run = &chars[start..end];
        let digits = run.iter().filter(|c| c.is_ascii_digit()).count();
        let mut seen = 0;
        for c in run {
            if c.is_ascii_digit() && digits >= PHONE_DIGITS {
                seen += 1;
                out.push(if seen > 2 && seen + 2 <= digits { '*' } else { *c });
            } else {
                out.push(*c);
            }
        }
        start = end;
    }
    out
}

/// Dấu chấm và `@` dạng Unicode mà chuẩn tên miền (UTS 46) hay trình đọc thư (NFKC) coi như `.` / `@`: đưa về ASCII
/// để bước thay ở `clip` bắt được.
fn ascii_lookalike(c: char) -> char {
    match c {
        '\u{3002}' | '\u{FF0E}' | '\u{FF61}' | '\u{2024}' | '\u{FE52}' => '.',
        '\u{FF20}' | '\u{FE6B}' => '@',
        '\u{FF1A}' => ':',
        '\u{FF0F}' => '/',
        // Gạch nối Unicode (cả gạch không ngắt dòng) và dấu rộng: về ASCII để bước che số thấy dãy liền.
        '\u{2010}'..='\u{2015}' | '\u{FF0D}' => '-',
        '\u{FF0B}' => '+',
        '\u{FF08}' => '(',
        '\u{FF09}' => ')',
        // Chữ số rộng (`０`–`９`): về chữ số thường để bước che số điện thoại thấy.
        '\u{FF10}'..='\u{FF19}' => char::from_u32(c as u32 - 0xFF10 + u32::from(b'0')).unwrap_or(c),
        other => other,
    }
}

/// Ký tự vô hình (Unicode loại Cf, và ký tự trông như khoảng trống): gạch nối mềm, khoảng trắng / nối không rộng, dấu
/// hướng chữ, BOM, tag characters. Dải U+200B–U+200F gồm cả ZWJ / ZWNJ: emoji ghép hay chữ Ấn / Ba Tư trong tên hiện
/// kém đi, đổi lại chữ trong thư hiện đúng như chữ thật.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{61C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn chu_tu_dat_tren_mot_dong_va_cat_ngan() {
        let value = serde_json::json!("Go\n\nhttps://e.co\tWWW.e.co x@e.com \u{202E}moc");
        let wide = serde_json::json!("evil\u{3002}com x\u{FF20}e\u{FF0E}co");
        assert_eq!(super::one_line(&wide), "evil[.]com x[at]e[.]co");
        let ats = serde_json::json!("@".repeat(100));
        assert_eq!(super::one_line(&ats).chars().count(), super::NAME_MAX, "thay rồi mới cắt");
        assert_eq!(super::one_line(&value), "Go https e[.]co WWW[.]e[.]co x[at]e[.]com moc");
        let long = serde_json::json!("x".repeat(500));
        assert_eq!(super::one_line(&long).chars().count(), super::NAME_MAX);
        // Số điện thoại (kể cả xen dấu) bị che phần giữa; số ngắn giữ nguyên.
        let phone = serde_json::json!("Call +84 912-345-678 or (028) 3822 1234, key v2 2024");
        assert_eq!(super::one_line(&phone), "Call +84 ***-***-*78 or (02*) **** **34, key v2 2024");
        assert_eq!(
            super::one_line(&serde_json::json!(
                "091/234/5678 or ０９１２３４５６７８ or ０９１－２３４\u{2011}５６７８"
            )),
            "09*/***/**78 or 09******78 or 09*-***-**78"
        );
    }
}
