//! What `#[derive(Validate)]` calls: the five rules (`length`, `range`, `email`, `url`, `nested`) and the error
//! collector. Hidden (`__private::check`): only generated code uses it, so the rules and their errors live in the
//! kernel and not in a library a module would have to declare.
//!
//! A `length` bound is an unsigned integer; a negative one does not compile:
//!
//! ```compile_fail
//! # use autoxide_kernel::http::Validate;
//! #[derive(Validate)]
//! struct New { #[validate(length(min = -1))] title: String }
//! ```
//!
//! Control (a literal, a `usize` constant, a block):
//!
//! ```
//! # use autoxide_kernel::http::Validate;
//! const MAX: usize = 20;
//! #[derive(Validate)]
//! struct New { #[validate(length(min = 1, max = MAX))] title: String, #[validate(length(max = { MAX }))] body: String }
//! assert!(New { title: "a".into(), body: String::new() }.check().is_ok());
//! assert!(New { title: String::new(), body: String::new() }.check().is_err());
//! ```

// Ghi chú cho chủ dự án: trước đây derive của kernel sinh mã của thư viện `validator`. Giờ nó gọi các hàm ở đây;
// lỗi trả về giữ nguyên (mã, tham số, câu, đường dẫn trường) vì cùng đi qua `error::describe_field`. Email và URL
// kiểm bằng hàm của kernel, đúng y luật của `validator` trước đây (test so từng ca; `validator` chỉ còn là
// dev-dependency cho các test so đó).

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::Value;

use crate::error::{Error, FieldError, describe_field};

/// The errors of one input, collected field by field.
#[derive(Debug, Default)]
pub struct Errors {
    fields: Vec<FieldError>,
    // Lỗi không phải lỗi đầu vào từ một `Validate` viết tay lồng bên trong: trả nguyên, không đổi thành lỗi trường.
    other: Option<Error>,
}

impl Errors {
    pub fn new() -> Self {
        Errors::default()
    }

    /// Field `field` breaks rule `code`; `params` are the rule's bounds (and the offending `value`).
    pub fn fail(
        &mut self,
        field: &str,
        code: &str,
        message: Option<&str>,
        params: &[(&str, Value)],
    ) {
        let params: HashMap<&str, &Value> =
            params.iter().map(|(name, value)| (*name, value)).collect();
        self.fields.push(describe_field(field.to_owned(), code, message, |name| {
            params.get(name).copied()
        }));
    }

    /// Whether field `field` already has an error (a nested check is skipped then, as `validator` did).
    pub fn has(&self, field: &str) -> bool {
        self.fields.iter().any(|error| error.field == field)
    }

    /// The errors of a nested input under `field` (`field.inner`).
    pub fn nested<T: super::Validate + ?Sized>(&mut self, field: &str, value: &T) {
        self.prefixed(field, value.check());
    }

    /// The errors of every item of a nested list under `field[index]`.
    pub fn nested_list<T: super::Validate>(&mut self, field: &str, items: &[T]) {
        for (index, item) in items.iter().enumerate() {
            self.prefixed(&format!("{field}[{index}]"), item.check());
        }
    }

    fn prefixed(&mut self, prefix: &str, result: Result<(), Error>) {
        let Err(error) = result else { return };
        let fields = error.fields();
        if fields.is_empty() {
            if self.other.is_none() {
                self.other = Some(error);
            }
            return;
        }
        for inner in fields {
            let mut inner = inner.clone();
            inner.field = format!("{prefix}.{}", inner.field);
            self.fields.push(inner);
        }
    }

    /// `Ok` when nothing failed, otherwise `validation_failed` with every field (sorted, as before).
    pub fn finish(mut self) -> Result<(), Error> {
        if let Some(other) = self.other {
            return Err(other);
        }
        if self.fields.is_empty() {
            return Ok(());
        }
        self.fields.sort_by(|a, b| (&a.field, &a.code).cmp(&(&b.field, &b.code)));
        Err(Error::validation(self.fields))
    }
}

/// Things whose length `length(…)` measures: characters of a text, items of a list.
pub trait HasLength {
    fn length(&self) -> u64;
}

impl HasLength for str {
    fn length(&self) -> u64 {
        self.chars().count() as u64
    }
}

impl HasLength for String {
    fn length(&self) -> u64 {
        self.as_str().length()
    }
}

impl HasLength for Cow<'_, str> {
    fn length(&self) -> u64 {
        self.as_ref().length()
    }
}

impl<T> HasLength for [T] {
    fn length(&self) -> u64 {
        self.len() as u64
    }
}

impl<T> HasLength for Vec<T> {
    fn length(&self) -> u64 {
        self.len() as u64
    }
}

impl<K, V, S> HasLength for HashMap<K, V, S> {
    fn length(&self) -> u64 {
        self.len() as u64
    }
}

impl<T: HasLength + ?Sized> HasLength for &T {
    fn length(&self) -> u64 {
        (**self).length()
    }
}

/// `length(min, max, equal)`: `equal` wins over the bounds (as `validator`).
pub fn length<T: HasLength + ?Sized>(
    value: &T,
    min: Option<u64>,
    max: Option<u64>,
    equal: Option<u64>,
) -> bool {
    let length = value.length();
    if let Some(equal) = equal {
        return length == equal;
    }
    min.is_none_or(|min| length >= min) && max.is_none_or(|max| length <= max)
}

/// `range(min, max, exclusive_min, exclusive_max)`.
pub fn range<T: PartialOrd>(
    value: T,
    min: Option<T>,
    max: Option<T>,
    exclusive_min: Option<T>,
    exclusive_max: Option<T>,
) -> bool {
    // Như `validator` (`!(v < min)`): không so được (NaN) thì qua cận đóng, như trước.
    use std::cmp::Ordering;
    min.is_none_or(|min| value.partial_cmp(&min) != Some(Ordering::Less))
        && max.is_none_or(|max| value.partial_cmp(&max) != Some(Ordering::Greater))
        && exclusive_min.is_none_or(|min| value > min)
        && exclusive_max.is_none_or(|max| value < max)
}

/// A rule's bound as an error parameter (JSON).
pub fn param<T: serde::Serialize + ?Sized>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Bounds `length(…)` accepts: unsigned integers (a negative or fractional bound does not compile).
pub trait LengthBound {
    fn to_u64(self) -> u64;
}

macro_rules! length_bounds {
    ($($ty:ty),*) => {$(
        impl LengthBound for $ty {
            fn to_u64(self) -> u64 {
                u64::try_from(self).unwrap_or(u64::MAX)
            }
        }
    )*};
}

length_bounds!(u8, u16, u32, u64, usize);

/// A `length(…)` bound written as a constant or an expression.
pub fn length_bound(bound: impl LengthBound) -> u64 {
    bound.to_u64()
}

/// `email`: the kernel's email rule ([`crate::email::accepts`]): the one every module checks addresses with.
pub fn email(value: &str) -> bool {
    // Một luật email cho cả kernel: trước đây `#[validate(email)]` theo luật HTML5 (của `validator`) và lệch với
    // `email::is_valid` (nhận `a@b`, `a..b@x.vn`, từ chối `người@x.vn`). Kiểm trên dạng chuẩn hoá (chữ thường) như
    // service sẽ lưu, để giá trị qua được bước này không bị service từ chối sau (vd `İ` thành `i̇` khi về chữ thường);
    // khoảng trắng hai đầu vẫn bị từ chối như trước. Kiểm cả dạng gốc (`email::accepts`, như `email::checked` của
    // service): chỗ gọi dùng tiếp giá trị gốc, và vài chữ chỉ giống chữ Latin khi viết hoa (`КОТ`).
    value.trim() == value && crate::email::accepts(value)
}

/// `url`: an absolute URL, as before.
pub fn url(value: &str) -> bool {
    ::url::Url::parse(value).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_dem_ky_tu_khong_dem_byte() {
        assert!(length("Đà Lạt", Some(6), Some(6), None));
        assert!(!length("", Some(1), None, None));
        assert!(length(&vec![1, 2], None, None, Some(2)));
        assert!(!length("abc", Some(1), Some(5), Some(2)));
    }

    // `#[validate(email)]` dùng đúng luật của `email::is_valid` — so từng ca, kể cả ca luật HTML5 cũ trả khác.
    #[test]
    fn email_la_luat_chung_cua_kernel() {
        let long_user = format!("{}@example.com", "a".repeat(65));
        let long_label = format!("a@{}.com", "b".repeat(64));
        let cases: [(&str, bool); 27] = [
            ("name@example.com", true),
            ("first.last+tag@sub.example.co", true),
            ("Name@Example.COM", true),
            ("tên@example.com", true),
            ("name@ví-dụ.vn", true),
            ("name@xn--v-d-0ua.vn", true),
            ("a!#$%&'*+/=?^_`{|}~-@example.com", true),
            ("a@b", false),
            ("", false),
            ("@example.com", false),
            ("name@", false),
            ("name@@example.com", false),
            ("na me@example.com", false),
            ("name@exa mple.com", false),
            ("name@-example.com", false),
            ("name@example-.com", false),
            ("name@example..com", false),
            ("name@.example.com", false),
            ("na..me@example.com", false),
            ("name@[127.0.0.1]", false),
            ("name@[::1]", false),
            ("\u{202e}name@example.com", false),
            ("name\u{200d}@example.com", false),
            ("na\u{200b}me@example.com", false),
            (long_user.as_str(), false),
            (long_label.as_str(), false),
            ("name@example.com\n", false),
        ];
        for (value, valid) in cases {
            assert_eq!(email(value), valid, "email {value:?}");
        }
        // Giá trị qua `#[validate(email)]` thì service (`email::checked`) cũng nhận, và ngược lại — kể cả `İ`, chữ đổi
        // độ dài khi về chữ thường, và `КОТ`, chỉ giống chữ Latin khi viết hoa.
        let long_dotted = format!("{}@example.com", "\u{130}".repeat(32));
        for value in [
            "a@\u{130}stanbul.com",
            "\u{130}@example.com",
            long_dotted.as_str(),
            "Ada@Example.COM",
            "\u{41A}\u{41E}\u{422}@example.com",
        ] {
            assert_eq!(
                email(value),
                crate::email::checked(value, "email", &mut Vec::new()).is_some(),
                "email {value:?}"
            );
        }
    }

    // Luật URL của kernel trả đúng như hàm của `validator` (luật cũ) trên mọi ca, kể cả ca lạ.
    #[test]
    fn url_nhu_validator() {
        use validator::ValidateUrl as _;
        let urls = [
            "https://example.com/a?b=c",
            "http://",
            "example.com",
            "",
            "mailto:a@b.c",
            "https://[::1]:8080/",
        ];
        for value in urls {
            assert_eq!(url(value), value.validate_url(), "url {value:?}");
        }
    }

    #[test]
    fn nan_qua_can_dong_nhu_validator() {
        assert!(range(f64::NAN, Some(-0.5), Some(0.5), None, None));
        assert!(!range(f64::NAN, None, None, Some(0.0), None));
    }

    #[test]
    fn range_bien_mo_va_dong() {
        assert!(range(5, Some(1), Some(5), None, None));
        assert!(!range(5, None, None, None, Some(5)));
        assert!(!range(0.0, None, None, Some(0.0), None));
    }

    #[test]
    fn loi_long_nhau_co_tien_to_va_sap_xep() {
        let mut errors = Errors::new();
        errors.fail("title", "length", None, &[("max", param(&5))]);
        assert!(errors.has("title"));
        let Err(error) = errors.finish() else { panic!("expected an error") };
        let field = &error.fields()[0];
        assert_eq!((field.field.as_str(), field.code.as_str()), ("title", "length"));
        assert_eq!(field.message, "must be at most 5 characters long");
    }
}
