//! One writing system per label of an address, after Unicode UTS #39 ("Highly Restrictive", section 5.2): the
//! letters of a label (a domain label, a dot-separated part of the local part) must share a script — so `pаypal`
//! with a Cyrillic `а` is refused — except the usual mixes of Latin with Han + Hiragana + Katakana (Japanese), Han +
//! Hangul (Korean) or Han + Bopomofo (Chinese). Characters common to every script (digits, `-`, `+`, `_`) and
//! combining marks count for any script. Scripts come from Unicode `Script_Extensions` (`icu_properties`), so a
//! character used by several scripts (a Japanese prolonged sound mark) fits each of them.

use icu_properties::props::Script;
use icu_properties::script::ScriptWithExtensions;

/// A script, or one of the UTS #39 groups a Han character also belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    Script(Script),
    /// Han + Hiragana + Katakana.
    Japanese,
    /// Han + Hangul.
    Korean,
    /// Han + Bopomofo.
    Chinese,
}

/// The tags of `c` (its augmented script set, UTS #39 section 5.1); `None`: any script (Common, Inherited).
fn tags(c: char) -> Option<Vec<Tag>> {
    let scripts = ScriptWithExtensions::new().get_script_extensions_val(c);
    let mut tags = Vec::new();
    for script in scripts.iter() {
        if script == Script::Common || script == Script::Inherited {
            return None;
        }
        tags.push(Tag::Script(script));
        let groups: &[Tag] = match script {
            Script::Han => &[Tag::Japanese, Tag::Korean, Tag::Chinese],
            Script::Hiragana | Script::Katakana => &[Tag::Japanese],
            Script::Hangul => &[Tag::Korean],
            Script::Bopomofo => &[Tag::Chinese],
            _ => &[],
        };
        tags.extend_from_slice(groups);
    }
    Some(tags)
}

/// The tags every letter of `chars` shares; `None`: no letter constrains (only common characters).
fn resolved(chars: impl Iterator<Item = char>) -> Option<Vec<Tag>> {
    let mut shared: Option<Vec<Tag>> = None;
    for c in chars {
        let Some(own) = tags(c) else { continue };
        shared = Some(match shared {
            None => own,
            Some(mut shared) => {
                shared.retain(|tag| own.contains(tag));
                shared
            }
        });
    }
    shared
}

/// Whether `label` keeps to one script (see the module documentation).
pub(super) fn single_script(label: &str) -> bool {
    // Nhãn toàn ASCII: chỉ chữ Latin và ký tự chung — đường nóng (gần như mọi địa chỉ) khỏi tra bảng.
    if label.is_ascii() {
        return true;
    }
    match resolved(label.chars()) {
        None => true,
        Some(shared) if !shared.is_empty() => true,
        // Chữ Latin đi cùng chữ Nhật / Hàn / Trung (`tokyo東京`): bỏ chữ Latin, phần còn lại phải thuộc một nhóm đó.
        Some(_) => {
            let latin = Tag::Script(Script::Latin);
            let rest = label.chars().filter(|c| tags(*c).is_none_or(|own| !own.contains(&latin)));
            resolved(rest).is_some_and(|shared| {
                shared.iter().any(|tag| matches!(tag, Tag::Japanese | Tag::Korean | Tag::Chinese))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mot_he_chu_hay_to_hop_quen_thuoc_thi_nhan() {
        for label in [
            "nguyễn",
            "người",
            "ví-dụ",
            "иван",
            "αλφα",
            "東京",
            "とうきょう",
            "トーキョー",
            "東京タワー",
            "tokyo東京",
            "서울",
            "서울市",
            "seoul서울",
            "ㄅㄆ中文",
            "\u{0628}\u{0627}",
            "a1-b_2+c",
            "",
        ] {
            assert!(single_script(label), "{label:?}");
        }
    }

    #[test]
    fn tron_he_chu_thi_tu_choi() {
        for label in [
            "p\u{0430}ypal", // `а` Cyrillic giữa chữ Latin
            "\u{0430}pple",
            "g\u{043E}\u{043E}gle",
            "\u{03B1}lpha",     // `α` Greek
            "иван\u{0068}",     // Cyrillic + Latin `h`
            "\u{0561}b",        // Armenian + Latin
            "東京\u{0430}",     // Han + Cyrillic
            "서울とうきょう",   // Hangul + Hiragana
            "\u{05D0}\u{0628}", // Hebrew + Arabic
            "a\u{0628}",        // Latin + Arabic
        ] {
            assert!(!single_script(label), "{label:?}");
        }
    }
}
