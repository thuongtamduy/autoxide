//! Bước `database_version` của `autoxide doctor`: bản database đang chạy có nằm trong danh sách được hỗ trợ không
//! (danh sách công khai ở docs/COMPATIBILITY.md, mục
//! "Supported platforms"). Ngoài danh sách thì chỉ CẢNH BÁO: máy chủ vẫn chạy, người vận hành biết mình đang ở ngoài
//! phần CI đã kiểm. Trên SQLite còn kiểm bản SQLite đi kèm có build với QPSG không.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::doctor::{Finding, Status};

/// Bản lớn PostgreSQL được hỗ trợ và ngày hãng ngừng vá (EOL, theo
/// <https://www.postgresql.org/support/versioning/>). Sửa cùng `docs/COMPATIBILITY.md` và bản PostgreSQL của CI
/// (`.github/workflows/gate.yml`).
const POSTGRES_MAJOR: u32 = 19;
const POSTGRES_END_OF_LIFE: (i16, i8, i8) = (2031, 11, 13);

/// Bản SQLite thấp nhất được hỗ trợ. Binary nhúng sẵn SQLite (feature `bundled` của sqlx) nên chỉ
/// bản dựng lại với SQLite của hệ điều hành mới có thể thấp hơn.
const SQLITE_MINIMUM: (u32, u32, u32) = (3, 45, 0);

/// Hỏi bản của database rồi so với danh sách. Không hỏi được thì cảnh báo (bước `database` đã xác nhận kết nối).
pub(super) async fn probe(database: &Database) -> Finding {
    match (database.backend(), database.server_version().await) {
        (_, Err(error)) => {
            Finding::warning(format!("could not read the database version: {error}"))
        }
        (DatabaseBackend::Postgres, Ok(number)) => match number.trim().parse::<u32>() {
            Ok(number) => judge_postgres(number, Date::today_utc()),
            Err(_) => {
                Finding::warning(format!("unrecognised PostgreSQL version number {number:?}"))
            }
        },
        (DatabaseBackend::Sqlite, Ok(version)) => {
            let finding = judge_sqlite(&version);
            if finding.status != Status::Ok {
                return finding;
            }
            // QPSG: `.cargo/config.toml` của repo bật nó; binary build ngoài repo (workspace
            // riêng, `cargo install`) có thể thiếu.
            match database.sqlite_compile_option("ENABLE_QPSG").await {
                Ok(Some(false)) => qpsg_missing(&version),
                Ok(_) => finding,
                Err(error) => Finding::warning(format!(
                    "could not read how SQLite {version} was built: {error}"
                )),
            }
        }
    }
}

/// Thiếu QPSG: vẫn đúng, chỉ chậm (SQLite biên dịch lại câu `cột = ?` và `LIMIT ?` ở mọi lần chạy, ~gấp đôi CPU mỗi
/// request) — nên chỉ CẢNH BÁO.
fn qpsg_missing(version: &str) -> Finding {
    Finding::warning(format!(
        "SQLite {version} was built without SQLITE_ENABLE_QPSG: it re-compiles most statements on every run, \
         which costs about twice the CPU per request."
    ))
    .with_hint(
        "Build with LIBSQLITE3_FLAGS=\"-DSQLITE_ENABLE_QPSG\" (the repository's .cargo/config.toml sets it; copy that \
         file into a workspace of your own). See \"Build the binary\" in docs/DEPLOY.md.",
    )
}

fn compatibility_hint() -> &'static str {
    "See \"Supported platforms\" in docs/COMPATIBILITY.md for the versions the CI tests."
}

/// `server_version_num` là `<major>` × 10000 + `<minor>` từ PostgreSQL 10 (vd `190004` = 19.4).
fn judge_postgres(server_version_num: u32, today: Date) -> Finding {
    let major = server_version_num / 10_000;
    let minor = server_version_num % 10_000;
    let shown = format!("PostgreSQL {major}.{minor}");
    if major != POSTGRES_MAJOR {
        let reason = if major < POSTGRES_MAJOR { "older than" } else { "newer than" };
        return Finding::warning(format!(
            "{shown} is {reason} the supported PostgreSQL major ({POSTGRES_MAJOR}); it is not tested by the CI."
        ))
        .with_hint(compatibility_hint());
    }
    let (year, month, day) = POSTGRES_END_OF_LIFE;
    match Date::new(year, month, day) {
        Some(end_of_life) if today >= end_of_life => Finding::warning(format!(
            "{shown}: the PostgreSQL project stopped fixing this major version on \
             {year:04}-{month:02}-{day:02}."
        ))
        .with_hint(compatibility_hint()),
        _ => Finding::ok(format!("{shown} is a supported version.")),
    }
}

fn judge_sqlite(version: &str) -> Finding {
    let mut parts = version.trim().split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    let found = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    let (major, minor, patch) = SQLITE_MINIMUM;
    if found >= SQLITE_MINIMUM {
        Finding::ok(format!("SQLite {version} is a supported version."))
    } else {
        Finding::warning(format!(
            "SQLite {version} is older than the lowest supported version {major}.{minor}.{patch}."
        ))
        .with_hint(
            "The default build bundles a recent SQLite; a build linked to the system SQLite needs a \
             newer one. See \"Supported platforms\" in docs/COMPATIBILITY.md.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    #[test]
    fn postgres_duoc_ho_tro_va_con_duoc_va() {
        let finding = judge_postgres(190_004, day(2026, 11, 28));
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
        assert!(finding.message.contains("PostgreSQL 19.4"), "{}", finding.message);
    }

    #[test]
    fn postgres_cu_moi_hay_het_han_thi_canh_bao() {
        for old in [160_004, 180_001] {
            let old = judge_postgres(old, day(2026, 11, 28));
            assert_eq!(old.status, Status::Warning);
            assert!(old.message.contains("older than"), "{}", old.message);
        }
        let new = judge_postgres(200_000, day(2026, 11, 28));
        assert_eq!(new.status, Status::Warning);
        assert!(new.message.contains("newer than"), "{}", new.message);
        let ended = judge_postgres(190_010, day(2031, 11, 13));
        assert_eq!(ended.status, Status::Warning);
        assert!(ended.message.contains("2031-11-13"), "{}", ended.message);
        assert!(ended.hint.is_some());
    }

    #[test]
    fn sqlite_so_theo_tung_phan_cua_ban() {
        assert_eq!(judge_sqlite("3.45.0").status, Status::Ok);
        assert_eq!(judge_sqlite("3.50.4").status, Status::Ok);
        // So số chứ không so chuỗi: "3.9" < "3.45".
        assert_eq!(judge_sqlite("3.9.2").status, Status::Warning);
        assert_eq!(judge_sqlite("3.44.2").status, Status::Warning);
    }

    #[test]
    fn sqlite_thieu_qpsg_thi_canh_bao_kem_cach_sua() {
        let finding = qpsg_missing("3.54.1");
        assert_eq!(finding.status, Status::Warning);
        assert!(finding.message.contains("SQLITE_ENABLE_QPSG"), "{}", finding.message);
        assert!(finding.hint.as_deref().unwrap_or("").contains("LIBSQLITE3_FLAGS"));
    }
}
