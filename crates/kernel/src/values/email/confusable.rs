//! Whole-script confusables (Unicode UTS #39, section 4): a label written in one script whose every letter looks
//! like Latin letters or digits (`аре` in Cyrillic reads as `ape`) passes the one-script rule yet still passes for
//! another address. Such a label is refused, unless the top-level domain belongs to that script: written in it
//! (`.рф`) or the country code of a country that writes it (`.ru`, `.gr`, `.am`), where readers expect it (as browsers
//! show internationalized domain names). The tables hold the Cyrillic, Greek and Armenian letters (both cases) that
//! Unicode `confusables.txt` (version 18.0.0, the Unicode version of the `icu_properties` data) maps to ASCII letters
//! or digits only.

use icu_properties::props::Script;
use icu_properties::script::ScriptWithExtensions;

/// A script with letters that look Latin.
struct Lookalikes {
    script: Script,
    /// Letters `confusables.txt` maps to ASCII letters or digits only.
    letters: &'static str,
    /// Country-code top-level domains of countries that write the script.
    country_codes: &'static [&'static str],
}

// Sinh từ confusables.txt 18.0.0: dòng một ký tự nguồn (chữ thường / hoa của hệ chữ đó) → chuỗi đích chỉ gồm chữ / số
// ASCII (kể cả nhiều ký tự: `ӕ` → `ae`). Không thêm thư viện: bảng nhỏ, sinh lại khi nâng bản Unicode của
// `icu_properties`.
const SCRIPTS: [Lookalikes; 3] = [
    Lookalikes {
        script: Script::Cyrillic,
        letters: "ꙄЗӠбᲄаАӕӔЬВЫсᲃСԁеҽЕԌһҺНіꙇјЈКІӏӀЮМоᲂОꚙꚘѹѸрРԛԚгѕЅТѵѴѡшԝԜхХуүУҮ",
        country_codes: &[
            "ba", "bg", "by", "kg", "kz", "me", "mk", "mn", "rs", "ru", "su", "tj", "ua", "uz",
        ],
    },
    Lookalikes {
        script: Script::Greek,
        letters: "αΑΒϲϹΕϜΗιϳͿΚΙΜϺΝοσΟρϱϸΡᴦΤυνΧγΥϒΖ",
        country_codes: &["cy", "gr"],
    },
    Lookalikes {
        script: Script::Armenian, letters: "ՅքցհւյոռօՕգզՠՏսՍա", country_codes: &["am"]
    },
];

/// Whether `label` (outside ASCII, already in one script) is made only of letters that look Latin, and the top-level
/// domain `tld` (Unicode form) does not belong to their script.
pub(super) fn looks_latin_only(label: &str, tld: &str) -> bool {
    if label.is_ascii() {
        return false;
    }
    let scripts = ScriptWithExtensions::new();
    SCRIPTS.iter().any(|lookalikes| {
        let mut any = false;
        let all = label.chars().all(|c| {
            // Ký tự ASCII không phải chữ (số, `-`, `!`, `=`…) chung mọi hệ chữ: không làm nhãn bớt giống chữ Latin.
            if c.is_ascii() && !c.is_ascii_alphabetic() {
                return true;
            }
            any = true;
            lookalikes.letters.contains(c)
        });
        // Kiểm cả dạng gốc (tên miền ASCII còn chữ hoa): `RU` cũng là `ru`.
        let home = lookalikes.country_codes.iter().any(|code| code.eq_ignore_ascii_case(tld))
            || tld.chars().any(|c| scripts.has_script(c, lookalikes.script));
        all && any && !home
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nhan_toan_chu_trong_nhu_latin_bi_bat() {
        for label in [
            "аре",
            "АРЕ",
            "КОТ",
            "ΑΡΕ",
            "рауа1",
            "аре!",
            "рауа=",
            "ехо-у",
            "οροσ",
            "ոսօ",
            "ѕсһооӏ",
            "ӕ",
        ] {
            assert!(looks_latin_only(label, "com"), "{label:?}");
        }
        for label in
            ["ape", "иван", "пример", "рф", "αλφα", "東京", "nguyễn", "123", "", "мир", "кот"]
        {
            assert!(!looks_latin_only(label, "com"), "{label:?}");
        }
    }

    #[test]
    fn duoi_ten_mien_cung_he_chu_thi_nhan() {
        assert!(!looks_latin_only("аре", "рф"));
        assert!(!looks_latin_only("аре", "ru"));
        assert!(!looks_latin_only("аре", "RU"));
        assert!(!looks_latin_only("οροσ", "gr"));
        assert!(!looks_latin_only("ոսօ", "am"));
        // Đuôi khác hệ chữ: vẫn bắt.
        assert!(looks_latin_only("аре", "ελ"));
        assert!(looks_latin_only("аре", "gr"));
        assert!(looks_latin_only("οροσ", "ru"));
    }
}
