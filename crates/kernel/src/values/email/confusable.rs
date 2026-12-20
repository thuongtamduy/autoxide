//! Whole-script confusables (Unicode UTS #39, section 4): a label written in one script whose every letter looks
//! like Latin letters or digits (`аре` in Cyrillic reads as `ape`) passes the one-script rule yet still passes for
//! another address. Such a label is refused, unless the top-level domain belongs to that script, where readers expect
//! it (as browsers show internationalized domain names): a domain label under a top-level domain written in the
//! script (`.рф`, `.бг`, `.ελ`, `.հայ`, `.онлайн`) or the country code of a country that writes it (`.ru`, `.gr`,
//! `.am`); a local part only under a top-level domain written in the script (the registry of `.ru` has no say over
//! mailbox names). A top-level domain written in the script that is itself a lookalike (`.со` in Cyrillic, read as
//! `.co`) exempts nothing and is refused as a label, unless it is a listed country code (`.бг`). The tables hold the Cyrillic, Greek and Armenian letters (both cases) that
//! Unicode `confusables.txt` (version 18.0.0, the Unicode version of the `icu_properties` data) maps to ASCII letters
//! or digits only.

use icu_properties::props::Script;
use icu_properties::script::ScriptWithExtensions;

/// A script with letters that look Latin (Cyrillic, Greek, Armenian).
struct Lookalikes {
    script: Script,
    /// Letters `confusables.txt` maps to ASCII letters or digits only.
    letters: &'static str,
    /// Country-code top-level domains of countries that write the script.
    country_codes: &'static [&'static str],
    /// Country-code top-level domains written in the script (IANA root zone, internationalized ccTLDs): they exempt
    /// even when every letter of theirs looks Latin (`бг`).
    native_country_codes: &'static [&'static str],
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
        native_country_codes: &["бг", "бел", "ею", "қаз", "мкд", "мон", "рф", "срб", "укр"],
    },
    Lookalikes {
        script: Script::Greek,
        letters: "αΑΒϲϹΕϜΗιϳͿΚΙΜϺΝοσΟρϱϸΡᴦΤυνΧγΥϒΖ",
        country_codes: &["cy", "gr"],
        native_country_codes: &["ελ", "ευ"],
    },
    Lookalikes {
        script: Script::Armenian,
        letters: "ՅքցհւյոռօՕգզՠՏսՍա",
        country_codes: &["am"],
        native_country_codes: &["հայ"],
    },
];

/// Where a label sits in the address: the top-level domains that exempt it differ.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Local,
    Domain,
}

/// Whether `label` (outside ASCII, already in one script) is made only of letters that look Latin, and the top-level
/// domain `tld` (Unicode form) does not belong to their script for that `part` of the address.
pub(super) fn looks_latin_only(label: &str, part: Part, tld: &str) -> bool {
    if label.is_ascii() {
        return false;
    }
    let tld = tld.to_lowercase();
    let scripts = ScriptWithExtensions::new();
    SCRIPTS.iter().any(|lookalikes| {
        // Đuôi viết bằng hệ chữ đó (`.рф`, `.онлайн`) miễn, trừ đuôi tự nó giả chữ Latin (`.со`) mà không phải mã nước
        // trong danh sách (`.бг`). Phần trước `@` chỉ được miễn dưới đuôi như vậy: nhà đăng ký `.ru` không quản tên hộp
        // thư; nhãn tên miền còn được miễn dưới mã nước ASCII của nước dùng hệ chữ đó.
        let written_in =
            !tld.is_empty() && tld.chars().all(|c| scripts.has_script(c, lookalikes.script));
        let native = lookalikes.native_country_codes.contains(&tld.as_str())
            || (written_in && !only_lookalikes(&tld, lookalikes));
        let home =
            native || (part == Part::Domain && lookalikes.country_codes.contains(&tld.as_str()));
        !home && only_lookalikes(label, lookalikes)
    })
}

/// Whether every letter of `label` is one of `lookalikes` (at least one letter; ASCII digits and signs do not count).
fn only_lookalikes(label: &str, lookalikes: &Lookalikes) -> bool {
    let mut any = false;
    let all = label.chars().all(|c| {
        // Ký tự ASCII không phải chữ (số, `-`, `!`, `=`…) chung mọi hệ chữ: không làm nhãn bớt giống chữ Latin.
        if c.is_ascii() && !c.is_ascii_alphabetic() {
            return true;
        }
        any = true;
        lookalikes.letters.contains(c)
    });
    all && any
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
            assert!(looks_latin_only(label, Part::Domain, "com"), "{label:?}");
            assert!(looks_latin_only(label, Part::Local, "com"), "{label:?}");
        }
        for label in
            ["ape", "иван", "пример", "рф", "αλφα", "東京", "nguyễn", "123", "", "мир", "кот"]
        {
            assert!(!looks_latin_only(label, Part::Domain, "com"), "{label:?}");
        }
    }

    #[test]
    fn duoi_ten_mien_cung_he_chu_thi_nhan() {
        for part in [Part::Local, Part::Domain] {
            assert!(!looks_latin_only("аре", part, "рф"));
            assert!(!looks_latin_only("аре", part, "РФ"));
            assert!(!looks_latin_only("аре", part, "бг"));
            assert!(!looks_latin_only("οροσ", part, "ελ"));
            assert!(!looks_latin_only("ոսօ", part, "հայ"));
            // Chính đuôi trong danh sách (`бг` toàn chữ giống Latin) không bị bắt.
            assert!(!looks_latin_only("бг", part, "бг"));
        }
        // Mã nước ASCII chỉ miễn cho nhãn tên miền, không cho phần trước `@`.
        assert!(!looks_latin_only("аре", Part::Domain, "ru"));
        assert!(!looks_latin_only("аре", Part::Domain, "RU"));
        assert!(!looks_latin_only("οροσ", Part::Domain, "gr"));
        assert!(!looks_latin_only("ոսօ", Part::Domain, "am"));
        assert!(looks_latin_only("аре", Part::Local, "ru"));
        // Đuôi khác hệ chữ, hay đuôi tự nó giả chữ Latin (`.со` như `.co`): vẫn bắt.
        assert!(looks_latin_only("аре", Part::Domain, "ελ"));
        assert!(looks_latin_only("аре", Part::Domain, "gr"));
        assert!(looks_latin_only("οροσ", Part::Domain, "ru"));
        assert!(looks_latin_only("аррӏе", Part::Domain, "со"));
        assert!(looks_latin_only("со", Part::Domain, "со"));
        assert!(looks_latin_only("аре", Part::Local, "со"));
        // Đuôi chung viết bằng hệ chữ đó (không giả chữ Latin) miễn như mã nước.
        for part in [Part::Local, Part::Domain] {
            assert!(!looks_latin_only("сосо", part, "онлайн"));
            assert!(!looks_latin_only("аре", part, "ком"));
        }
        assert!(looks_latin_only("сосо", Part::Domain, "орг"));
    }
}
