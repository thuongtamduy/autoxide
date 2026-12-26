//! CSV, both ways: a streaming reader for imported files (RFC 4180, UTF-8 with or without a BOM, `,` or `;` found
//! from the header line) and the cell writer of the CSV the kernel sends back (errors, templates), which defuses
//! cells a spreadsheet would run as a formula.

// Tự viết thay vì thêm thư viện `csv`: đọc theo khối byte từ database (không có `Read` đồng bộ), vài chục dòng là đủ.

use std::collections::VecDeque;

use crate::error::Error;

/// The longest record accepted (bytes), so one broken quote cannot hold the whole file in memory.
const MAX_RECORD_BYTES: usize = 1024 * 1024;
/// The most columns a record may have.
const MAX_FIELDS: usize = 1000;

/// Reads CSV records from bytes fed in pieces of any size.
pub(crate) struct CsvReader {
    /// `None` until the first line is complete.
    delimiter: Option<u8>,
    /// Bytes of the first line while the delimiter is not known.
    head: Vec<u8>,
    field: Vec<u8>,
    record: Vec<String>,
    record_bytes: usize,
    in_quotes: bool,
    /// A `"` was just read inside quotes: either the closing quote or the first half of `""`.
    quote_pending: bool,
    /// The last byte ended a record with `\r`: a `\n` right after belongs to it.
    skip_lf: bool,
    /// Records read, counting the header (the number of the record being read is this plus one).
    records_read: u64,
    /// Complete records, with their number (the header is 1).
    ready: VecDeque<(u64, Vec<String>)>,
}

impl CsvReader {
    pub(crate) fn new() -> Self {
        CsvReader {
            delimiter: None,
            head: Vec::new(),
            field: Vec::new(),
            record: Vec::new(),
            record_bytes: 0,
            in_quotes: false,
            quote_pending: false,
            skip_lf: false,
            records_read: 0,
            ready: VecDeque::new(),
        }
    }

    /// The next complete record and its number (the header is 1), if any.
    pub(crate) fn pop(&mut self) -> Option<(u64, Vec<String>)> {
        self.ready.pop_front()
    }

    /// Reads `bytes`.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.delimiter.is_some() {
            return self.parse(bytes);
        }
        // Chưa biết dấu phân cách: giữ byte tới hết dòng đầu (dòng tiêu đề).
        self.head.extend_from_slice(bytes);
        if self.head.len() > MAX_RECORD_BYTES || first_line_end(&self.head).is_some() {
            self.decide()?;
        }
        Ok(())
    }

    /// Picks the delimiter from the first line (`;` when it has more `;` than `,` outside quotes), then reads the
    /// bytes kept so far.
    fn decide(&mut self) -> Result<(), Error> {
        let mut head = std::mem::take(&mut self.head);
        // BOM UTF-8 ở đầu file (Excel hay ghi): bỏ qua.
        if head.starts_with(b"\xEF\xBB\xBF") {
            head.drain(..3);
        }
        let end = first_line_end(&head).unwrap_or(head.len());
        let (mut commas, mut semicolons, mut quoted) = (0, 0, false);
        for &byte in &head[..end] {
            match byte {
                b'"' => quoted = !quoted,
                b',' if !quoted => commas += 1,
                b';' if !quoted => semicolons += 1,
                _ => {}
            }
        }
        self.delimiter = Some(if semicolons > commas { b';' } else { b',' });
        self.parse(&head)
    }

    /// Ends the file: the last record (with no line break after it) and any bytes still kept.
    pub(crate) fn finish(&mut self) -> Result<(), Error> {
        if self.delimiter.is_none() {
            self.decide()?;
        }
        if self.in_quotes && !self.quote_pending {
            return Err(bad_file(
                crate::error::FieldError::new(
                    "file",
                    "csv_quote",
                    "a quoted cell in row {row} is never closed",
                ),
                self.records_read + 1,
            ));
        }
        self.in_quotes = false;
        self.quote_pending = false;
        if !self.field.is_empty() || !self.record.is_empty() {
            self.end_record()?;
        }
        Ok(())
    }

    fn parse(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let delimiter = self.delimiter.unwrap_or(b',');
        for &byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            self.record_bytes += 1;
            if self.record_bytes > MAX_RECORD_BYTES {
                return Err(bad_file(
                    crate::error::FieldError::new(
                        "file",
                        "csv_record_too_long",
                        "row {row} is longer than 1 MiB: check that its quotes are closed",
                    ),
                    self.records_read + 1,
                ));
            }
            if self.in_quotes {
                if self.quote_pending {
                    self.quote_pending = false;
                    if byte == b'"' {
                        self.field.push(b'"');
                        continue;
                    }
                    self.in_quotes = false;
                } else if byte == b'"' {
                    self.quote_pending = true;
                    continue;
                } else {
                    self.field.push(byte);
                    continue;
                }
            }
            match byte {
                b'"' if self.field.is_empty() => self.in_quotes = true,
                b'\n' => self.end_record()?,
                b'\r' => {
                    self.end_record()?;
                    self.skip_lf = true;
                }
                _ if byte == delimiter => self.end_field()?,
                _ => self.field.push(byte),
            }
        }
        Ok(())
    }

    fn end_field(&mut self) -> Result<(), Error> {
        let bytes = std::mem::take(&mut self.field);
        let text = String::from_utf8(bytes).map_err(|_| {
            bad_file(
                crate::error::FieldError::new(
                    "file",
                    "csv_not_utf8",
                    "row {row} is not UTF-8 text: save the file as \"CSV UTF-8\"",
                ),
                self.records_read + 1,
            )
        })?;
        self.record.push(text);
        if self.record.len() > MAX_FIELDS {
            return Err(bad_file(
                crate::error::FieldError::new(
                    "file",
                    "csv_too_many_columns",
                    "row {row} has more than 1000 columns",
                ),
                self.records_read + 1,
            ));
        }
        Ok(())
    }

    fn end_record(&mut self) -> Result<(), Error> {
        self.end_field()?;
        let record = std::mem::take(&mut self.record);
        self.record_bytes = 0;
        self.records_read += 1;
        // Dòng trống (thường là dòng cuối file) không phải bản ghi.
        if record.len() == 1 && record[0].is_empty() {
            return Ok(());
        }
        self.ready.push_back((self.records_read, record));
        Ok(())
    }
}

/// Where the first line of `bytes` ends (a line break outside quotes), if it does.
fn first_line_end(bytes: &[u8]) -> Option<usize> {
    let mut quoted = false;
    bytes.iter().position(|&byte| {
        if byte == b'"' {
            quoted = !quoted;
        }
        !quoted && (byte == b'\n' || byte == b'\r')
    })
}

/// The file cannot be read: a 422 naming the row, kept as the run's error.
fn bad_file(problem: crate::error::FieldError, row: u64) -> Error {
    Error::validation(vec![problem.with_param("row", row)])
}

/// Where a program that splits the file at another character than `,` can start a new cell inside a quoted one: it takes
/// the quotes for text, so a `;`, a tab or a line break of the text ends its cell.
const SPLITS: [char; 4] = [';', '\t', '\n', '\r'];

/// Whether a spreadsheet would run a cell starting with `text` as a formula: it starts with `=`, `+`, `-`, `@`, a tab or a
/// carriage return, also after spaces, quotes or invisible characters (dropped before looking for a formula).
//
// Bỏ qua cả các dấu `'` ở đầu để thêm và gỡ dấu chặn là hai phép ngược nhau với MỌI chuỗi: chữ vốn đã là `'=x` được thêm một dấu nữa khi
// ghi, nên lúc đọc gỡ đúng một dấu thì ra lại chính nó.
fn runs_as_formula(text: &str) -> bool {
    // Bốn ký tự cuối: dạng toàn khổ của `=`, `+`, `-`, `@` (bảng tính bản tiếng Nhật, Trung đọc như dạng thường).
    const TRIGGERS: [char; 8] = ['=', '+', '-', '@', '＝', '＋', '－', '＠'];
    // Kể cả ký tự vô hình không tính là khoảng trắng (U+200B, U+FEFF).
    let skipped = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\u{200b}' | '\u{feff}');
    let rest = text.trim_start_matches(skipped);
    rest.starts_with(TRIGGERS) || text[..text.len() - rest.len()].contains(['\t', '\r'])
}

/// The parts of `text` that can start a cell: all of it, then what follows each of [`SPLITS`].
fn starts(text: &str) -> impl Iterator<Item = &str> {
    // Phần đầu xét trên cả chữ: khoảng trắng đầu ô có thể gồm cả tab và xuống dòng.
    std::iter::once(text).chain(text.split(SPLITS).skip(1))
}

/// One CSV cell of text. Values come from users: a cell a spreadsheet would run as a formula (CSV injection) gets a `'`
/// in front, and so does a part of it after a `;`, a tab or a line break; a cell with one of those, a comma or a quote is
/// quoted.
pub(crate) fn cell(text: &str) -> String {
    let guarded = marked(text, |start| if runs_as_formula(start) { Mark::Add } else { Mark::Keep });
    if guarded.contains([',', ';', '"', '\n', '\r', '\t']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

/// The text of a cell [`cell`] wrote: without the `'` it put in front of formulas. Any other text is left as it is.
pub(crate) fn unguarded(text: &str) -> String {
    marked(text, |start| match start.strip_prefix('\'') {
        Some(rest) if runs_as_formula(rest) => Mark::Remove,
        _ => Mark::Keep,
    })
}

/// What to do with the `'` at a place a cell can start.
enum Mark {
    Add,
    Remove,
    Keep,
}

/// `text` with the marks `decide` gives each of its [`starts`].
fn marked(text: &str, decide: impl Fn(&str) -> Mark) -> String {
    let mut out = String::with_capacity(text.len() + 1);
    let mut pieces = text.split_inclusive(SPLITS);
    for start in starts(text) {
        // Chữ rỗng, hay kết thúc bằng dấu tách: phần sau cùng rỗng, `split_inclusive` không trả nó.
        let piece = pieces.next().unwrap_or_default();
        match decide(start) {
            Mark::Add => {
                out.push('\'');
                out.push_str(piece);
            }
            Mark::Remove => out.push_str(piece.strip_prefix('\'').unwrap_or(piece)),
            Mark::Keep => out.push_str(piece),
        }
    }
    out
}

/// One CSV line (RFC 4180, `,`, CRLF at the end) of cells of text. A cell a spreadsheet would run as a formula (CSV
/// injection) gets a `'` in front, and so does a part of a cell after a `;`, a tab or a line break, which a spreadsheet
/// set to split at another character reads as a cell of its own.
pub fn line<'a>(cells: impl IntoIterator<Item = &'a str>) -> String {
    joined(&cells.into_iter().map(cell).collect::<Vec<_>>())
}

/// One CSV line of cells already written with [`cell`], or that need no quoting, ending with CRLF.
pub(crate) fn joined(cells: &[String]) -> String {
    let mut out = cells.join(",");
    out.push_str("\r\n");
    out
}
