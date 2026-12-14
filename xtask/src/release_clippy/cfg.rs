//! Giá trị của biểu thức `cfg(…)` ở một lần dựng, khi biết bộ feature của crate: `test` luôn sai (cả hai lần dựng thư
//! viện / binary đều không bật — bản test của lần workspace là chương trình khác), `feature = "x"` theo bộ feature,
//! điều kiện khác (`unix`, `target_os`, `debug_assertions`…) là "không biết".

use crate::rust_tokens::Token;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    True,
    False,
    Unknown,
}

/// Giá trị của biểu thức (token bên trong `cfg( … )`); `feature(f)`: feature `f` có bật không. `Unknown` khi đọc
/// không được.
pub fn eval(predicate: &[Token], feature: &dyn Fn(&str) -> Tri) -> Tri {
    match parse(predicate, 0, feature) {
        Some((value, end)) if end == predicate.len() => value,
        _ => Tri::Unknown,
    }
}

/// Đọc một biểu thức từ `i`; trả (giá trị, vị trí ngay sau nó).
fn parse(tokens: &[Token], i: usize, feature: &dyn Fn(&str) -> Tri) -> Option<(Tri, usize)> {
    let text = |i: usize| tokens.get(i).map(|token| token.text.as_str());
    let name = text(i)?;
    match text(i + 1) {
        Some("(") if matches!(name, "any" | "all" | "not") => {
            let mut values = Vec::new();
            let mut at = i + 2;
            while text(at)? != ")" {
                let (value, next) = parse(tokens, at, feature)?;
                values.push(value);
                at = next;
                if text(at)? == "," {
                    at += 1;
                }
            }
            let value = match name {
                "not" => match values[..] {
                    [Tri::True] => Tri::False,
                    [Tri::False] => Tri::True,
                    [Tri::Unknown] => Tri::Unknown,
                    _ => return None,
                },
                "any" if values.contains(&Tri::True) => Tri::True,
                "any" if values.iter().all(|v| *v == Tri::False) => Tri::False,
                "all" if values.contains(&Tri::False) => Tri::False,
                "all" if values.iter().all(|v| *v == Tri::True) => Tri::True,
                _ => Tri::Unknown,
            };
            Some((value, at + 1))
        }
        Some("=") => {
            let value = text(i + 2)?;
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            let result = if name == "feature" { feature(value) } else { Tri::Unknown };
            Some((result, i + 3))
        }
        _ if name == "test" => Some((Tri::False, i + 1)),
        _ if name.chars().all(|c| c.is_alphanumeric() || c == '_') => Some((Tri::Unknown, i + 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_tokens::spanned;

    fn value(predicate: &str, features: &[&str]) -> Tri {
        let on = |f: &str| if features.contains(&f) { Tri::True } else { Tri::False };
        eval(&spanned(predicate).unwrap(), &on)
    }

    #[test]
    fn test_feature_any_all_not() {
        assert_eq!(value("test", &[]), Tri::False);
        assert_eq!(value("feature = \"testing\"", &["testing"]), Tri::True);
        assert_eq!(value("feature = \"testing\"", &[]), Tri::False);
        assert_eq!(value("not(feature = \"testing\")", &[]), Tri::True);
        assert_eq!(value("any(test, feature = \"bench-seed\")", &[]), Tri::False);
        assert_eq!(value("any(test, feature = \"bench-seed\")", &["bench-seed"]), Tri::True);
        assert_eq!(value("all(unix, feature = \"x\")", &[]), Tri::False);
        assert_eq!(value("all(unix, feature = \"x\")", &["x"]), Tri::Unknown);
        assert_eq!(value("any(unix, test)", &[]), Tri::Unknown);
        assert_eq!(value("target_os = \"linux\"", &[]), Tri::Unknown);
        assert_eq!(value("not(test, unix)", &[]), Tri::Unknown);
        assert_eq!(value("feature = ", &[]), Tri::Unknown);
    }
}
