// Test đơn vị của phần thuần (ô theo kiểu, chặn công thức đi về đủ cặp, khoá file, khai báo); phần chạm database ở
// `tests/integration/exports.rs`, trên cả SQLite và Postgres.

use uuid::Uuid;

use super::{ExportColumn, ExportRegistry, ExportRow, Exporter, files};
use crate::access::Permission;
use crate::imports::ColumnKind;
use crate::ops::imports::csv::{cell, unguarded};
use crate::time::{Date, Timestamp};

const COLUMNS: [ExportColumn; 6] = [
    ExportColumn::text("name", "Name."),
    ExportColumn::new("qty", ColumnKind::Integer, "Qty."),
    ExportColumn::new("active", ColumnKind::Boolean, "Active."),
    ExportColumn::new("day", ColumnKind::Date, "Day."),
    ExportColumn::new("at", ColumnKind::Timestamp, "At."),
    ExportColumn::new("ref", ColumnKind::Uuid, "Ref."),
];

#[test]
fn dong_csv_theo_kieu_cot() {
    let row = ExportRow::new()
        .with("ref", Uuid::from_u128(1))
        .with("name", "=1,2")
        .with("qty", -3)
        .with("active", Some(true))
        .with("day", "2026-12-24".parse::<Date>().unwrap())
        .with("at", Timestamp::parse_rfc3339("2026-12-24T08:30:00Z").unwrap());
    assert_eq!(
        row.line(&COLUMNS).unwrap(),
        "\"'=1,2\",-3,true,2026-12-24,2026-12-24T08:30:00.000000Z,00000000-0000-0000-0000-000000000001\r\n"
    );
    assert_eq!(ExportRow::new().with("name", None::<String>).line(&COLUMNS).unwrap(), ",,,,,\r\n");
}

#[test]
fn cot_khong_khai_hay_sai_kieu_la_loi_cua_module() {
    for row in [ExportRow::new().with("nmae", "x"), ExportRow::new().with("qty", "3")] {
        assert_eq!(row.line(&COLUMNS).unwrap_err().code(), "internal_error");
    }
}

#[test]
fn them_va_go_dau_chan_cong_thuc_la_hai_phep_nguoc_nhau() {
    for text in [
        "plain",
        "",
        "'",
        "''",
        "'quoted'",
        "=1",
        "'=1",
        "''=1",
        " =1",
        "' =1",
        "+84901",
        "-1",
        "@x",
        "\tx",
        "\u{200b}=1",
        "'\u{feff}-x",
        "it's =1",
        "＝1",
        "'＋1",
        "' '=1",
    ] {
        let written = cell(text);
        assert_eq!(unguarded(&written), text, "{text:?} → {written:?}");
    }
    assert_eq!(cell("'=1"), "''=1");
    assert_eq!(unguarded("'0901"), "'0901", "only a formula is unguarded");
}

#[test]
fn khoa_file_doc_lai_duoc() {
    let (id, attempt) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(files::parse(&files::key(id, attempt)), Some((id, attempt)));
    for other in ["row-exports/x.csv", "exports/a/b.csv", "row-exports/a/b.csv"] {
        assert_eq!(files::parse(other), None, "{other}");
    }
}

// `cfg(test)` thừa (file đã là test) để bộ quét bản dịch của `xtask` bỏ qua mô tả permission giả.
#[cfg(test)]
#[test]
fn khai_exporter_sai_bi_bao() {
    const READ: Permission = Permission::new("lab.read", "Read.");
    const OTHER: Permission = Permission::new("auth.read", "Read.");
    let (_, problems) = ExportRegistry::build(vec![(
        "lab",
        vec![
            Exporter::new("lab.items", "", READ, &COLUMNS),
            Exporter::new("lab.none", "None.", OTHER, &[]),
            Exporter::new("other.items", "Items.", READ, &COLUMNS),
        ],
    )]);
    let text = problems.join("\n");
    for expected in [
        "`lab.items` has no description",
        "not of module `lab`",
        "declares no column",
        "`other.items`",
    ] {
        assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
    }
}
