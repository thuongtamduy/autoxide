//! What went wrong with a row or a whole run, kept as its template and values rather than as a finished sentence: it is
//! rendered in the language of whoever reads it, not of whoever started the run.

use crate::error::{Error, ErrorKind, FieldError};
use crate::i18n::{Language, Translations};

/// Code of a run whose file cannot be read: its stored sentence is the problem of the field `file`.
const UNREADABLE_FILE: &str = "import_unreadable_file";

/// The sentence of an error as stored: `message` is the English template, `params` the values of its `{name}`
/// placeholders (JSON, pairs in order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredMessage {
    pub(crate) message: String,
    /// `None`: a sentence stored before templates were kept, already filled in.
    pub(crate) params: Option<String>,
}

fn stored<'a>(
    template: &str,
    params: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<StoredMessage, Error> {
    let params: Vec<(&str, &str)> = params.collect();
    let params = serde_json::to_string(&params).map_err(Error::internal)?;
    Ok(StoredMessage { message: template.to_owned(), params: Some(params) })
}

impl StoredMessage {
    /// The sentence of `error` (without its fields).
    pub(crate) fn of(error: &Error) -> Result<Self, Error> {
        stored(error.template(), error.params())
    }

    /// The sentence of `field`.
    pub(crate) fn of_field(field: &FieldError) -> Result<Self, Error> {
        stored(field.template(), field.params())
    }

    /// The values, `None` for a sentence already filled in.
    fn values(&self) -> Option<Vec<(String, String)>> {
        self.params.as_deref().and_then(|params| serde_json::from_str(params).ok())
    }

    /// The sentence of a row's problem in `language`: of a column (looked up by the template), or of the whole row
    /// (looked up by `code`).
    pub(crate) fn of_row(
        &self,
        code: &str,
        whole_row: bool,
        translations: &Translations,
        language: Language,
    ) -> String {
        if whole_row {
            self.whole(code, translations, language)
        } else {
            self.field(translations, language)
        }
    }

    /// The sentence of the error `code` in `language`.
    pub(crate) fn whole(
        &self,
        code: &str,
        translations: &Translations,
        language: Language,
    ) -> String {
        let Some(values) = self.values() else { return self.message.clone() };
        let error = if code == UNREADABLE_FILE {
            unreadable(&self.field(translations, language))
        } else {
            values.into_iter().fold(
                // Loại lỗi không ảnh hưởng câu: chỉ cần mã, câu mẫu và tham số.
                Error::new(ErrorKind::Validation, code.to_owned(), self.message.clone()),
                |error, (name, value)| error.with_param(name, value),
            )
        };
        translations.message(&error, language)
    }

    fn field(&self, translations: &Translations, language: Language) -> String {
        let Some(values) = self.values() else { return self.message.clone() };
        let field = values
            .into_iter()
            .fold(FieldError::new("", "", self.message.clone()), |field, (name, value)| {
                field.with_param(name, value)
            });
        translations.field_message(&field, language)
    }
}

/// The file of the run cannot be read, because of `problem` (a sentence without its subject).
fn unreadable(problem: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "import_unreadable_file",
        "The file cannot be read: {problem}.",
    )
    .with_param("problem", problem)
}

/// Why a whole run fails, as stored: an error's code and sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) code: String,
    pub(crate) sentence: StoredMessage,
}

impl Failure {
    pub(crate) fn of(error: &Error) -> Result<Self, Error> {
        Ok(Failure { code: error.code().to_owned(), sentence: StoredMessage::of(error)? })
    }

    /// The file cannot be read: `error` is what reading it answered (a problem of the field `file`).
    pub(crate) fn unreadable_file(error: &Error) -> Result<Self, Error> {
        let sentence = match error.fields().first() {
            Some(problem) => StoredMessage::of_field(problem)?,
            None => StoredMessage::of(error)?,
        };
        Ok(Failure { code: UNREADABLE_FILE.to_owned(), sentence })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translations() -> Translations {
        Translations::new(vec![(
            "lab",
            vec![("vi", r#"{"lab.name_taken": "Đã có món `{name}`."}"#)],
        )])
        .unwrap()
    }

    #[test]
    fn cau_loi_theo_ngon_ngu_nguoi_xem() {
        let translations = translations();
        // Giá trị người dùng gõ chứa `{name}`: không bị điền tiếp.
        let error = Error::conflict("lab.name_taken", "Item `{name}` exists.")
            .with_param("name", "bút {name}");
        let kept = StoredMessage::of(&error).unwrap();
        let read = |language| kept.of_row("lab.name_taken", true, &translations, language);
        assert_eq!(read(Language::En), "Item `bút {name}` exists.");
        assert_eq!(read(Language::Vi), "Đã có món `bút {name}`.");
        let field = FieldError::new("qty", "integer", "must be a whole number");
        let kept = StoredMessage::of_field(&field).unwrap();
        assert_eq!(kept.of_row("integer", false, &translations, Language::Vi), "phải là số nguyên");
        // Mã và câu không có bản dịch: câu tiếng Anh đã điền.
        let field = FieldError::new("name", "odd", "is {what}").with_param("what", "odd");
        let kept = StoredMessage::of_field(&field).unwrap();
        assert_eq!(kept.of_row("odd", false, &translations, Language::Vi), "is odd");
    }

    #[test]
    fn cau_da_dien_cua_ban_cu_giu_nguyen() {
        let old =
            StoredMessage { message: "must be at most 3 characters".to_owned(), params: None };
        for whole_row in [true, false] {
            let text = old.of_row("length", whole_row, &translations(), Language::Vi);
            assert_eq!(text, "must be at most 3 characters");
        }
    }

    #[test]
    fn file_hong_dich_ca_ly_do() {
        let error = Error::validation(vec![
            FieldError::new("file", "csv_quote", "a quoted cell in row {row} is never closed")
                .with_param("row", 2),
        ]);
        let failure = Failure::unreadable_file(&error).unwrap();
        let read = |language| failure.sentence.whole(&failure.code, &translations(), language);
        assert_eq!(
            read(Language::En),
            "The file cannot be read: a quoted cell in row 2 is never closed."
        );
        assert!(read(Language::Vi).contains("dòng 2"), "{}", read(Language::Vi));
    }
}
