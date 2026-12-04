//! Sửa văn bản theo đoạn byte, và sổ ghi những gì một lượt đã đổi / phát hiện.

/// Thay `raw[start..end]` bằng `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
}

impl Edit {
    pub(crate) fn new(start: usize, end: usize, text: &str) -> Self {
        Edit { start, end, text: text.to_owned() }
    }

    pub(crate) fn covers(&self, at: usize) -> bool {
        self.start <= at && at < self.end
    }
}

/// Áp các sửa đổi (thứ tự bất kỳ). Hai sửa đổi chồng nhau thì giữ cái bắt đầu trước.
pub(crate) fn apply(raw: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|edit| (edit.start, edit.end));
    let mut out = String::with_capacity(raw.len());
    let mut at = 0;
    for edit in edits {
        if edit.start < at {
            continue;
        }
        out.push_str(&raw[at..edit.start]);
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(&raw[at..]);
    out
}

/// Một việc người viết module phải tự làm, trỏ tới mục của `docs/UPGRADING-1.0.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub line: usize,
    /// Neo của mục trong `docs/UPGRADING-1.0.md`.
    pub section: &'static str,
    pub message: String,
}

/// Sổ của một file: thay đổi đã làm (đếm theo loại), việc phải tự làm, import phải thêm.
#[derive(Debug, Default)]
pub(crate) struct Log {
    pub(crate) changes: Vec<&'static str>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) needs: Vec<Vec<String>>,
}

impl Log {
    pub(crate) fn change(&mut self, what: &'static str) {
        self.changes.push(what);
    }

    pub(crate) fn finding(
        &mut self,
        raw: &str,
        offset: usize,
        section: &'static str,
        message: String,
    ) {
        let line = raw[..offset.min(raw.len())].bytes().filter(|byte| *byte == b'\n').count() + 1;
        let finding = Finding { line, section, message };
        if !self.findings.contains(&finding) {
            self.findings.push(finding);
        }
    }

    pub(crate) fn need(&mut self, path: &[&str]) {
        let path: Vec<String> = path.iter().map(|segment| (*segment).to_owned()).collect();
        if !self.needs.contains(&path) {
            self.needs.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ap_sua_doi_theo_thu_tu_va_bo_cho_chong() {
        let edits = vec![Edit::new(4, 5, "E"), Edit::new(0, 1, "A"), Edit::new(0, 3, "x")];
        assert_eq!(apply("abcdef", edits), "AbcdEf");
    }
}
