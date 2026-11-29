//! Bài diễn tập khôi phục chỉ chạy ở pull request chạm sao lưu / khôi phục (D-20261128-drills-on-main). Tách khỏi
//! `affected.rs` cho file đỡ dài.

/// Bài diễn tập khôi phục (`e2e::restore_drill…`: migrate mọi module, backup, restore — vài phút trên PostgreSQL) chỉ
/// chạy ở pull request khi nó chạm đường sao lưu / khôi phục hay migration; push `main` (gate không `--pr`, filterset
/// `all()`) và gate đầy đủ trước phát hành luôn chạy chúng trên cả hai database (D-20261128-drills-on-main).
const DRILL_TESTS: &str = "test(/(^|::)restore_drill/)";

/// Đường dẫn mà đổi thì pull request vẫn chạy bài diễn tập (cộng mọi thay đổi làm filterset thành `all()`).
const DRILL_PATHS: &[&str] = &[
    "crates/app/src/commands/backup",
    "crates/app/src/runtime.rs",
    "crates/app/src/e2e/media.rs",
    "crates/app/src/e2e/restore_drill",
    "crates/kernel/src/data/backup",
    "crates/kernel/src/data/transfer",
    "crates/kernel/src/data/tenancy",
    "crates/kernel/src/contracts/storage",
    "crates/testkit/src/storage.rs",
    "modules/files/src",
    "xtask/src/affected",
];

pub(super) fn without_drills(filterset: String, changed: &[String]) -> String {
    let touches = |file: &String| {
        DRILL_PATHS.iter().any(|path| file.starts_with(path)) || file.contains("migration")
    };
    // `all()`: PR đổi thứ chạm mọi crate (Cargo.lock, Cargo.toml, toolchain) — nâng thư viện dễ làm hỏng sao lưu /
    // khôi phục, nên giữ bài diễn tập.
    if filterset == "none()" || filterset == "all()" || changed.iter().any(touches) {
        return filterset;
    }
    format!("({filterset}) - {DRILL_TESTS}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_bo_dien_tap_tru_khi_cham_sao_luu() {
        let changed =
            |files: &[&str]| files.iter().map(|file| (*file).to_owned()).collect::<Vec<_>>();
        let filter = "package(=autoxide)".to_owned();
        assert_eq!(
            without_drills(filter.clone(), &changed(&["modules/notes/src/lib.rs"])),
            "(package(=autoxide)) - test(/(^|::)restore_drill/)"
        );
        for touched in [
            "crates/app/src/commands/backup_placements.rs",
            "crates/kernel/src/data/backup/copy.rs",
            "modules/notes/src/migrations/m0002.rs",
        ] {
            assert_eq!(without_drills(filter.clone(), &changed(&[touched])), filter, "{touched}");
        }
        assert_eq!(without_drills("none()".to_owned(), &changed(&["README.md"])), "none()");
        assert_eq!(without_drills("all()".to_owned(), &changed(&["Cargo.lock"])), "all()");
        for touched in [
            "crates/app/src/runtime.rs",
            "crates/app/src/e2e/media.rs",
            "crates/testkit/src/storage.rs",
        ] {
            assert_eq!(without_drills(filter.clone(), &changed(&[touched])), filter, "{touched}");
        }
    }
}
