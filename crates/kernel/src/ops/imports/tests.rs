// Test đơn vị của phần thuần (đọc CSV theo khối, ô CSV chống công thức, kiểm kiểu cột, khai báo); phần chạm database
// ở `tests/integration/imports.rs`, trên cả SQLite và Postgres.

use super::csv::{CsvReader, cell, line};
use super::source::Format;
use super::{ColumnKind, ImportColumn, ImportRegistry, ImportRow, Importer};
use crate::access::Permission;

// Mọi bản ghi của `bytes` khi đọc theo khối `size` byte.
fn records(bytes: &[u8], size: usize) -> Vec<(u64, Vec<String>)> {
    let mut reader = CsvReader::new();
    let mut out = Vec::new();
    for piece in bytes.chunks(size) {
        reader.feed(piece).unwrap();
        while let Some(record) = reader.pop() {
            out.push(record);
        }
    }
    reader.finish().unwrap();
    while let Some(record) = reader.pop() {
        out.push(record);
    }
    out
}

fn row(number: u64, cells: &[&str]) -> (u64, Vec<String>) {
    (number, cells.iter().map(|cell| (*cell).to_owned()).collect())
}

#[test]
fn csv_doc_dung_moi_cach_cat_khoi() {
    let text = "\u{feff}a;b;c\r\n\"x;1\";\"say \"\"hi\"\"\";\r\n\"two\r\nlines\";2;3\n\n4;5;6";
    let expected = vec![
        row(1, &["a", "b", "c"]),
        row(2, &["x;1", "say \"hi\"", ""]),
        row(3, &["two\r\nlines", "2", "3"]),
        row(5, &["4", "5", "6"]),
    ];
    // Mọi cỡ khối (kể cả 1 byte: BOM, `""` và `\r\n` bị cắt đôi) cho cùng kết quả.
    for size in [1, 2, 3, 5, 7, 64, 4096] {
        assert_eq!(records(text.as_bytes(), size), expected, "chunk size {size}");
    }
}

#[test]
fn csv_dau_phay_mac_dinh_va_dong_cuoi_khong_xuong_dong() {
    assert_eq!(records(b"name,qty\nA,1", 4), vec![row(1, &["name", "qty"]), row(2, &["A", "1"])]);
    // Dòng tiêu đề có `;` trong ngoặc kép không làm đổi dấu phân cách.
    assert_eq!(records(b"\"a;b\",c\n1,2\n", 3), vec![row(1, &["a;b", "c"]), row(2, &["1", "2"])]);
    assert!(records(b"", 1).is_empty());
}

#[test]
fn csv_hong_thi_bao_dong() {
    let mut reader = CsvReader::new();
    reader.feed(b"a\n\"open\n").unwrap();
    let error = reader.finish().unwrap_err();
    assert_eq!(error.fields()[0].code, "csv_quote");
    assert!(error.fields()[0].message.contains("row 2"), "{}", error.fields()[0].message);

    let mut reader = CsvReader::new();
    let error = reader.feed(b"a\n\xff\xfe\n").unwrap_err();
    assert_eq!(error.fields()[0].code, "csv_not_utf8");
}

#[test]
fn o_csv_boc_ngoac_va_chan_cong_thuc() {
    assert_eq!(cell("plain"), "plain");
    assert_eq!(cell("a,b"), "\"a,b\"");
    assert_eq!(cell("a;b"), "\"a;b\"");
    assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
    for formula in ["=SUM(A1)", "+1", "-1", "@cmd", "\tx", "\rx", " =1", "\u{a0}@x", "\u{200b}=1"] {
        assert!(
            cell(formula).trim_start_matches('"').starts_with('\''),
            "{formula:?} → {}",
            cell(formula)
        );
    }
    assert_eq!(line(["row", "=1"]), "row,'=1\r\n");
    for (text, written) in [
        ("a;=1", "\"a;'=1\""),
        ("a; +84;b;@x", "\"a;' +84;b;'@x\""),
        ("a;\"=1\"", "\"a;'\"\"=1\"\"\""),
        ("- one\n- two\r\n- three", "\"'- one\n'- two\r\n'- three\""),
        ("a\t=1", "\"a\t'=1\""),
        ("a;b=1", "\"a;b=1\""),
        ("a, =1", "\"a, =1\""),
    ] {
        assert_eq!(cell(text), written);
    }
}

#[test]
fn nhan_dang_dinh_dang() {
    assert_eq!(Format::sniff(b"PK\x03\x04rest"), Format::Xlsx);
    assert_eq!(Format::sniff(b"name,qty"), Format::Csv);
    assert_eq!(Format::parse("xlsx"), Some(Format::Xlsx));
    assert_eq!(Format::parse("xls"), None);
}

const COLUMNS: [ImportColumn; 6] = [
    ImportColumn::text("name", "Name.").required().max_length(3),
    ImportColumn::new("qty", ColumnKind::Integer, "Qty."),
    ImportColumn::new("active", ColumnKind::Boolean, "Active."),
    ImportColumn::new("day", ColumnKind::Date, "Day."),
    ImportColumn::new("at", ColumnKind::Timestamp, "At."),
    ImportColumn::new("ref", ColumnKind::Uuid, "Ref."),
];

fn raw(values: [&str; 6]) -> Vec<Option<String>> {
    values.iter().map(|value| Some((*value).to_owned())).collect()
}

#[test]
fn kiem_kieu_cot_gom_moi_loi_cua_dong() {
    let good = ImportRow::checked(
        2,
        &COLUMNS,
        raw([
            " ab ",
            "-12",
            "Yes",
            "2026-12-10",
            "2026-12-10T08:30:00Z",
            "0190a5b0-0000-7000-8000-000000000001",
        ]),
    )
    .unwrap();
    assert_eq!(good.number(), 2);
    assert_eq!(good.text("name"), Some("ab"));
    assert_eq!(good.integer("qty"), Some(-12));
    assert_eq!(good.boolean("active"), Some(true));
    assert!(
        good.date("day").is_some() && good.timestamp("at").is_some() && good.uuid("ref").is_some()
    );

    let problems =
        ImportRow::checked(3, &COLUMNS, raw(["abcd", "1.5", "maybe", "10/12/2026", "today", "x"]))
            .unwrap_err();
    let codes: Vec<(&str, &str)> =
        problems.iter().map(|problem| (problem.field.as_str(), problem.code.as_str())).collect();
    assert_eq!(
        codes,
        [
            ("name", "length"),
            ("qty", "integer"),
            ("active", "boolean"),
            ("day", "date"),
            ("at", "timestamp"),
            ("ref", "uuid")
        ]
    );

    // Ô trống hay không có cột: không có giá trị; cột bắt buộc thì báo.
    let missing = ImportRow::checked(4, &COLUMNS, vec![Some("  ".to_owned()), None]).unwrap_err();
    assert_eq!(missing[0].code, "required");
    let empty =
        ImportRow::checked(5, &COLUMNS, vec![Some("a".to_owned()), Some(String::new())]).unwrap();
    assert_eq!(empty.integer("qty"), None);
}

// `cfg(test)` thừa (file đã là test) để bộ quét bản dịch của `xtask` bỏ qua mô tả permission giả.
#[cfg(test)]
#[test]
fn khai_importer_sai_bi_bao() {
    const WRITE: Permission = Permission::new("lab.write", "Write.");
    const OTHER: Permission = Permission::new("auth.write", "Write.");
    const TWICE: [ImportColumn; 2] =
        [ImportColumn::text("name", "Name."), ImportColumn::text("name", "Again.")];
    const BAD: [ImportColumn; 1] = [ImportColumn::text("Name", "")];
    let (_, problems) = ImportRegistry::build(vec![(
        "lab",
        vec![
            Importer::new("lab.items", "Items.", WRITE, &TWICE),
            Importer::new("lab.other", "Other.", OTHER, &BAD),
            Importer::new("other.items", "Items.", WRITE, &COLUMNS),
            Importer::new("lab.items", "Items.", WRITE, &COLUMNS),
        ],
    )]);
    let text = problems.join("\n");
    for expected in [
        "declares column `name` twice",
        "not of module `lab`",
        "column `Name`: use lowercase",
        "column `Name` without a description",
        "`other.items`",
        "importer `lab.items` is declared twice",
    ] {
        assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
    }
    let (registry, problems) = ImportRegistry::build(vec![(
        "lab",
        vec![Importer::new("lab.items", "Items.", WRITE, &COLUMNS)],
    )]);
    assert!(problems.is_empty(), "{problems:?}");
    // Chưa module nào đăng ký phần xử lý: không có trong danh sách sẵn sàng.
    assert!(registry.ready().unwrap().is_empty());
    assert!(registry.get("lab.items").unwrap().is_none());
}
