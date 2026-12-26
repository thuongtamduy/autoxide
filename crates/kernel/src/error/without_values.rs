//! An [`Error`] stripped of what it was given at run time.

use std::borrow::Cow;

use super::Error;

/// What stands for a value left out by [`Error::without_values`].
const LEFT_OUT: &str = "•••";

impl Error {
    /// This error without anything put into it at run time, for where the values it was asked with must not be kept (a
    /// stored failure, a log): the code and the sentence when they were written in the program, every value of
    /// the sentence masked, no field and no root cause. A code or sentence built at run time gives way to `fallback`.
    // `Cow::Borrowed` của `'static` là chữ viết sẵn trong chương trình nên không thể mang giá trị nào; `Owned` (`format!`) thì có thể.
    pub(crate) fn without_values(self, fallback: Error) -> Error {
        let (Cow::Borrowed(code), Cow::Borrowed(template)) = (self.code, self.template) else {
            return fallback;
        };
        let mut error = Error::new(self.kind, code, template);
        for (name, _) in self.params {
            // Tên chỗ trống dựng lúc chạy thì bỏ: câu giữ nguyên `{tên}`.
            if let Cow::Borrowed(name) = name {
                error = error.with_param(name, LEFT_OUT);
            }
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ErrorKind, FieldError};
    use super::*;

    #[test]
    fn chi_giu_chu_viet_san() {
        let kept = |error: Error| {
            let kept = error.without_values(Error::conflict("fallback", "Fallback."));
            let text = format!("{kept} {:?}", kept.fields());
            assert!(!text.contains("Lan"), "{text}");
            (kept.code().to_owned(), kept.message(), kept.kind())
        };
        let named = Error::not_found("lab.gone", "No `{name}` in {place}.")
            .with_param("name", "Lan")
            .with_param("place", 3)
            .with_field(FieldError::new("Lan", "odd", "is Lan"))
            .with_source("Lan");
        let message = "No `•••` in •••.".to_owned();
        assert_eq!(kept(named), ("lab.gone".to_owned(), message, ErrorKind::NotFound));
        let fallback = || ("fallback".to_owned(), "Fallback.".to_owned(), ErrorKind::Conflict);
        assert_eq!(kept(Error::not_found("lab.gone", format!("No {}.", "Lan"))), fallback());
        assert_eq!(kept(Error::not_found(format!("lab.{}", "Lan"), "No.")), fallback());
        let odd = Error::not_found("lab.gone", "No.").with_param("Lan".to_owned(), 1);
        assert_eq!(kept(odd).1, "No.");
        let internal = kept(Error::internal("Lan is broken"));
        assert_eq!((internal.0.as_str(), internal.2), ("internal_error", ErrorKind::Internal));
    }
}
