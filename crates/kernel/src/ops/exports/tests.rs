// Test đơn vị của phần thuần (ô theo kiểu, chặn công thức đi về đủ cặp, khoá file, khai báo); phần chạm database ở
// `tests/integration/exports.rs`, trên cả SQLite và Postgres.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ExportColumn, ExportFilter, ExportFilters, ExportRegistry, ExportRow, Exporter, files,
};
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
    // Mọi chuỗi tới 5 ký tự ghép từ các ký tự có vai trò: đọc lại (gỡ ngoặc kép như bộ đọc CSV) ra đúng nó, kể cả khi nhập cắt khoảng
    // trắng hai đầu; và cắt file ở dấu nào thì không ô nào mở đầu bằng công thức.
    let alphabet = ['a', '\'', '"', ' ', ';', '\t', '\n', '\r', '='];
    let mut texts = vec![String::new()];
    let mut from = 0;
    for _ in 0..5 {
        let to = texts.len();
        for index in from..to {
            for letter in alphabet {
                texts.push(format!("{}{letter}", texts[index]));
            }
        }
        from = to;
    }
    let more = [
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
    ];
    texts.extend(more.map(str::to_owned));
    for text in &texts {
        let written = cell(text);
        let read = match written.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
            Some(quoted) if text.contains([';', '"', '\t', '\n', '\r']) => {
                quoted.replace("\"\"", "\"")
            }
            _ => written.clone(),
        };
        assert_eq!(&unguarded(&read), text, "{text:?} → {written:?}");
        assert_eq!(unguarded(read.trim_start()).trim(), text.trim(), "{text:?} → {written:?}");
        for part in written.split([';', '\t', '\n', '\r']) {
            let part = part.trim_start_matches([' ', '"']);
            assert!(!part.starts_with('='), "{text:?} → {written:?}");
        }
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

const FILTERS: [ExportFilter; 6] = [
    ExportFilter::text("q", "Q.").max_length(5),
    ExportFilter::uuid("org_id", "Units.").many(),
    ExportFilter::choice("status", &["draft", "active"], "Status."),
    ExportFilter::date("from", "From."),
    ExportFilter::date("to", "To.").not_before("from"),
    ExportFilter::boolean("late", "Late."),
];

// `cfg(test)` thừa: như `khai_exporter_sai_bi_bao`.
#[cfg(test)]
const FILTERED: Exporter =
    Exporter::new("lab.items", "Items.", Permission::new("lab.read", "Read."), &COLUMNS)
        .filters(&FILTERS);

fn read(given: Value) -> Result<ExportFilters, Vec<(String, String)>> {
    let given: BTreeMap<String, Value> = serde_json::from_value(given).unwrap();
    ExportFilters::read(&FILTERED, &given).map_err(|error| {
        assert_eq!(error.code(), "validation_failed");
        error.fields().iter().map(|field| (field.field.clone(), field.code.clone())).collect()
    })
}

#[test]
fn bo_loc_dung_kieu_doc_duoc_va_di_ve_nguyen_ven() {
    let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let given = json!({
        "q": "  Áo ấm ", "org_id": [a, b.to_string().to_uppercase(), a], "status": "active",
        "from": "2026-12-01", "to": "2026-12-01", "late": false,
    });
    let filters = read(given).unwrap();
    assert_eq!(filters.text("q").unwrap(), Some("Áo ấm"));
    assert_eq!(filters.uuids("org_id").unwrap(), Some(vec![a, b]));
    assert_eq!(filters.text("status").unwrap(), Some("active"));
    assert_eq!(filters.date("to").unwrap(), Some("2026-12-01".parse::<Date>().unwrap()));
    assert_eq!(filters.boolean("late").unwrap(), Some(false));
    let kept = serde_json::to_value(filters.to_json()).unwrap();
    assert_eq!(kept["org_id"], json!([a, b]));
    assert_eq!(
        read(kept.clone()).unwrap().to_json(),
        filters.to_json(),
        "bản lưu đọc lại ra đúng bộ lọc cũ"
    );
    assert!(!format!("{filters:?}").contains("Áo"), "`Debug` không lộ giá trị");

    let two = read(json!({"q": "a", "late": true})).unwrap();
    two.text("q").unwrap();
    assert_eq!(two.unread(), Some("late"));
    two.clone().boolean("late").unwrap();
    assert_eq!(two.unread(), None);

    let none = read(json!({})).unwrap();
    assert!(none.is_empty() && none.uuids("org_id").unwrap().is_none());
}

#[test]
fn doc_bo_loc_khong_khai_hay_sai_kieu_la_loi_cua_module() {
    let filters = read(json!({"q": "a"})).unwrap();
    for wrong in [
        filters.text("typo").map(|_| ()),
        filters.uuid("q").map(|_| ()),
        filters.uuid("org_id").map(|_| ()),
        filters.texts("q").map(|_| ()),
    ] {
        assert_eq!(wrong.unwrap_err().code(), "internal_error");
    }
}

#[test]
fn bo_loc_sai_bao_het_mot_lan_khong_chep_gia_tri() {
    let found = |given: Value| {
        let mut found = read(given).unwrap_err();
        found.sort();
        found
    };
    let pair = |field: &str, code: &str| (format!("filters.{field}"), code.to_owned());
    let given = json!({
        "q": "bí mật", "org_id": ["x", Uuid::nil(), 3], "status": "Draft", "from": "2026-13-01",
        "late": "true", "nope": 1,
    });
    assert_eq!(
        found(given.clone()),
        [
            pair("from", "date"),
            pair("late", "boolean"),
            pair("nope", "unknown_filter"),
            pair("org_id[0]", "uuid"),
            pair("org_id[2]", "string"),
            pair("q", "length"),
            pair("status", "one_of"),
        ]
    );
    let given: BTreeMap<String, Value> = serde_json::from_value(given).unwrap();
    let error = ExportFilters::read(&FILTERED, &given).unwrap_err();
    assert!(error.fields().iter().all(|field| !field.message.contains("bí mật")));

    // Ô bỏ trống không có nghĩa "không lọc"; một giá trị trần không thay được danh sách.
    let many: Vec<Uuid> = (0..101).map(Uuid::from_u128).collect();
    for (given, field, code) in [
        (json!({"q": "  "}), "q", "required"),
        (json!({"q": "\u{301}"}), "q", "required"),
        (json!({"status": null}), "status", "required"),
        (json!({"late": null}), "late", "boolean"),
        (json!({"org_id": []}), "org_id", "list"),
        (json!({"org_id": null}), "org_id", "list"),
        (json!({"org_id": many}), "org_id", "list"),
        (json!({"org_id": Uuid::nil()}), "org_id", "list"),
        (json!({"status": ["draft"]}), "status", "string"),
        (json!({"from": "2026-12-02", "to": "2026-12-01"}), "to", "range"),
    ] {
        assert_eq!(found(given.clone()), [pair(field, code)], "{given}");
    }
}

#[cfg(test)]
#[test]
fn khai_bo_loc_sai_bi_bao() {
    const WRONG: [ExportFilter; 8] = [
        ExportFilter::text("Name", "N."),
        ExportFilter::text("blank", ""),
        ExportFilter::text("blank", "Again."),
        ExportFilter::choice("status", &["a", "a"], "S."),
        ExportFilter::boolean("late", "L.").many(),
        ExportFilter::uuid("id", "I.").max_length(3),
        ExportFilter::date("to", "T.").not_before("late"),
        ExportFilter::choice("none", &[], "N."),
    ];
    let problems = super::filter::problems("lab.items", &WRONG).join("\n");
    for expected in [
        "`Name` with a wrong name",
        "`blank` without a description",
        "`blank` declared twice",
        "`status` whose choices",
        "`none` whose choices",
        "`late` taking many",
        "`id` with a wrong `max_length`",
        "`to` with a wrong `not_before`",
    ] {
        assert!(problems.contains(expected), "missing `{expected}` in:\n{problems}");
    }
    let (_, problems) = ExportRegistry::build(vec![("lab", vec![FILTERED])]);
    assert_eq!(problems, Vec::<String>::new());
}
