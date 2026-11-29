//! `cargo xtask doctor`: kiểm máy của người phát triển đã đủ đồ để làm việc với repo này chưa (bước 71, G6).
//!
//! Mỗi công cụ có ba mức: `required` (thiếu thì không build/gate được), `recommended` (chạy được nhưng chậm hay
//! thiếu một phần gate), `optional` (chỉ cần cho việc riêng). Mỗi dòng thiếu kèm MỘT lệnh cài. Lệnh chỉ đọc —
//! không cài gì, không ghi gì. Thêm hai dòng chỉ cảnh báo: PostgreSQL cho test (tuỳ chọn, theo `TEST_DATABASE_URL`) và
//! đĩa trống. Khác `autoxide doctor` (kiểm một bản cài đặt đang chạy): đây kiểm cái máy.

use std::path::Path;
use std::process::{Command, ExitCode};

/// Mức cần thiết của một công cụ.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Need {
    Required,
    Recommended,
    Optional,
}

struct Tool {
    program: &'static str,
    args: &'static [&'static str],
    need: Need,
    /// Dùng vào việc gì.
    why: &'static str,
    /// Cách cài, một lệnh hay một đường dẫn.
    install: &'static str,
}

const TOOLS: &[Tool] = &[
    Tool {
        program: "rustc",
        args: &["--version"],
        need: Need::Required,
        why: "builds everything",
        install: "install rustup (https://rustup.rs); the pinned toolchain in rust-toolchain.toml is fetched on first use",
    },
    Tool {
        program: "cargo",
        args: &["--version"],
        need: Need::Required,
        why: "builds and runs `cargo xtask`",
        install: "install rustup (https://rustup.rs)",
    },
    Tool {
        program: "git",
        args: &["--version"],
        need: Need::Required,
        why: "the gate compares against origin/main",
        install: "install git (https://git-scm.com)",
    },
    Tool {
        program: "cargo-nextest",
        args: &["nextest", "--version"],
        need: Need::Recommended,
        why: "runs the tests faster (the gate falls back to `cargo xtask` without it)",
        install: "cargo install cargo-nextest --locked",
    },
    Tool {
        program: "cargo-deny",
        args: &["deny", "--version"],
        need: Need::Recommended,
        why: "licence and advisory check of `./gate.sh`",
        install: "cargo install cargo-deny --locked",
    },
    Tool {
        program: "gitleaks",
        args: &["version"],
        need: Need::Recommended,
        why: "secret scan of `./gate.sh` (Docker can stand in for it)",
        install: "install gitleaks (https://github.com/gitleaks/gitleaks) or Docker",
    },
    Tool {
        program: "docker",
        args: &["--version"],
        need: Need::Optional,
        why: "the PostgreSQL half of the full gate, and `docker run` of the image",
        install: "install Docker (https://docs.docker.com/get-docker/) or point GATE_POSTGRES_URL at a PostgreSQL",
    },
    Tool {
        program: "node",
        args: &["--version"],
        need: Need::Optional,
        why: "builds and checks the TypeScript SDK (sdk/typescript)",
        install: "install Node.js LTS (https://nodejs.org)",
    },
];

/// Kết quả kiểm một công cụ.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    Version(String),
    Missing,
}

fn probe(tool: &Tool) -> Found {
    // `cargo-nextest` chạy qua `cargo nextest`: thử chương trình con của cargo, không tìm file trong PATH.
    let (program, args): (&str, &[&str]) = match tool.program.strip_prefix("cargo-") {
        Some(_) => ("cargo", tool.args),
        None => (tool.program, tool.args),
    };
    match Command::new(program).args(args).output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            Found::Version(text.lines().next().unwrap_or("").trim().to_owned())
        }
        _ => Found::Missing,
    }
}

/// Phiên bản Rust ghim trong `rust-toolchain.toml` (`channel = "…"`).
fn pinned_channel(toolchain_file: &str) -> Option<String> {
    toolchain_file.lines().find_map(|line| {
        let value = line.trim().strip_prefix("channel")?.trim_start().strip_prefix('=')?;
        Some(value.trim().trim_matches('"').to_owned())
    })
}

/// `rustc 1.100.0 (hash date)` → `1.100.0`.
fn rustc_version(line: &str) -> Option<&str> {
    line.split_whitespace().nth(1)
}

pub fn run() -> ExitCode {
    let mut failed = false;
    println!("xtask doctor: checking this machine for working on Autoxide\n");
    for tool in TOOLS {
        match probe(tool) {
            Found::Version(version) => println!("  ok       {:<14} {version}", tool.program),
            Found::Missing => {
                let label = match tool.need {
                    Need::Required => "MISSING ",
                    Need::Recommended => "missing ",
                    Need::Optional => "optional",
                };
                println!("  {label} {:<14} {}", tool.program, tool.why);
                println!("           fix: {}", tool.install);
                failed |= tool.need == Need::Required;
            }
        }
    }
    if let Some(problem) = toolchain_problem() {
        println!("  MISSING  toolchain      {problem}");
        failed = true;
    }
    // Hai dòng dưới chỉ cảnh báo, không làm lệnh thất bại: thiếu Postgres thì test vẫn chạy trên SQLite, ít đĩa thì
    // build nhỏ vẫn chạy.
    check_postgres();
    check_disk();
    println!();
    if failed {
        println!("Install the tools marked MISSING, then run `cargo xtask doctor` again.");
        ExitCode::FAILURE
    } else if let gate_missing @ [_, ..] = gate_missing().as_slice() {
        // `./gate.sh` kiểm các công cụ này ngay đầu và dừng nếu thiếu: không nói "sẵn sàng" khi gate chưa chạy được.
        println!(
            "You can build and run the tests, but `./gate.sh` cannot run yet: it needs {}.",
            gate_missing.join(" and ")
        );
        println!("Try `cargo run -p autoxide -- demo`.");
        ExitCode::SUCCESS
    } else {
        println!(
            "Ready: `./gate.sh --quick` and `cargo test` can run. Try `cargo run -p autoxide -- demo`."
        );
        ExitCode::SUCCESS
    }
}

/// Công cụ mà `gate.sh` bắt buộc (gate.sh, khối `need`): `cargo-deny`, và `gitleaks` hoặc `docker`.
fn gate_missing() -> Vec<&'static str> {
    let found = |program: &str| {
        TOOLS
            .iter()
            .find(|tool| tool.program == program)
            .is_some_and(|tool| probe(tool) != Found::Missing)
    };
    let mut missing = Vec::new();
    if !found("cargo-deny") {
        missing.push("cargo-deny");
    }
    if !found("gitleaks") && !found("docker") {
        missing.push("gitleaks (or Docker)");
    }
    missing
}

/// `None` khi `rustc` đang dùng đúng bản ghim (hay không đọc được để so).
fn toolchain_problem() -> Option<String> {
    let pinned = pinned_channel(&std::fs::read_to_string(Path::new("rust-toolchain.toml")).ok()?)?;
    let Found::Version(line) = probe(&TOOLS[0]) else { return None };
    let current = rustc_version(&line)?;
    (current != pinned).then(|| {
        format!("rustc is {current} but rust-toolchain.toml pins {pinned}; run `rustup toolchain install {pinned}`")
    })
}

/// Đĩa trống tối thiểu nên có ở thư mục repo: một lượt build debug cả workspace cùng test chiếm chừng này (thư mục
/// `target/`). Thiếu thì chỉ cảnh báo — build nhỏ (một crate) vẫn chạy.
const FREE_DISK_GIB: u64 = 20;

/// Biến chỉ tới một PostgreSQL có sẵn cho test (`TEST_DATABASE_URL`, như testkit) hay cho gate (`GATE_POSTGRES_URL`).
const POSTGRES_VARIABLES: [&str; 2] = ["TEST_DATABASE_URL", "GATE_POSTGRES_URL"];

/// In dòng kiểm PostgreSQL (tuỳ chọn): có URL thì thử mở kết nối TCP tới máy chủ trong URL (không đăng nhập — chỉ
/// biết máy chủ có nghe không); không có thì nói cách có.
fn check_postgres() {
    let configured = POSTGRES_VARIABLES.iter().find_map(|name| {
        let value = std::env::var(name).ok()?;
        value.starts_with("postgres").then_some((*name, value))
    });
    let Some((name, url)) = configured else {
        println!(
            "  optional postgres       tests run on SQLite only (Postgres is optional for local tests)"
        );
        println!(
            "           fix: start one (`docker run -d -e POSTGRES_PASSWORD=autoxide -p 5432:5432 postgres:16-alpine`) \
             and set TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres"
        );
        return;
    };
    let Some((host, port)) = postgres_address(&url) else {
        println!(
            "  missing  postgres       {name} is not a postgres://user:password@host:port/database URL"
        );
        println!(
            "           fix: write it as postgres://postgres:autoxide@127.0.0.1:5432/postgres"
        );
        return;
    };
    if reachable(&host, port) {
        println!("  ok       postgres       {host}:{port} answers ({name})");
    } else {
        println!("  missing  postgres       nothing answers at {host}:{port} ({name})");
        println!("           fix: start PostgreSQL there, or unset {name} to test on SQLite only");
    }
}

/// Máy và cổng trong một URL PostgreSQL: `postgres://u:p@host:5433/db` → `("host", 5433)`; không ghi cổng thì 5432;
/// IPv6 viết trong ngoặc vuông.
fn postgres_address(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("postgresql://").or_else(|| url.strip_prefix("postgres://"))?;
    let authority = rest.split(['/', '?']).next()?;
    let address = authority.rsplit('@').next()?;
    let (host, port) = match address.strip_prefix('[') {
        Some(ipv6) => {
            let (host, after) = ipv6.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match address.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        },
    };
    if host.is_empty() {
        return None;
    }
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => 5432,
    };
    Some((host.to_owned(), port))
}

fn reachable(host: &str, port: u16) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let Ok(addresses) = (host, port).to_socket_addrs() else { return false };
    addresses.into_iter().any(|address| {
        TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2)).is_ok()
    })
}

/// In dòng kiểm đĩa trống ở thư mục hiện tại (qua `df -Pk`, có trên Linux và macOS; không có `df` thì bỏ qua).
fn check_disk() {
    let Ok(output) = Command::new("df").args(["-Pk", "."]).output() else { return };
    let Some(free) = free_kib(&String::from_utf8_lossy(&output.stdout)) else { return };
    let gib = free / (1024 * 1024);
    if gib >= FREE_DISK_GIB {
        println!("  ok       disk           {gib} GiB free");
    } else {
        println!(
            "  missing  disk           {gib} GiB free; a full build with tests needs about {FREE_DISK_GIB} GiB"
        );
        println!("           fix: free space (`cargo clean` drops old build output in target/)");
    }
}

/// Số KiB còn trống từ kết quả `df -Pk`: cột thứ tư của dòng thứ hai.
fn free_kib(df: &str) -> Option<u64> {
    df.lines().nth(1)?.split_whitespace().nth(3)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_phien_ban_ghim() {
        let file = "[toolchain]\nchannel = \"1.100.0\"\ncomponents = [\"rustfmt\"]\n";
        assert_eq!(pinned_channel(file).as_deref(), Some("1.100.0"));
        assert_eq!(pinned_channel("[toolchain]\n"), None);
    }

    #[test]
    fn doc_phien_ban_rustc() {
        assert_eq!(rustc_version("rustc 1.100.0 (abc 2026-11-01)"), Some("1.100.0"));
    }

    #[test]
    fn moi_cong_cu_co_cach_cai() {
        for tool in TOOLS {
            assert!(!tool.install.is_empty() && !tool.why.is_empty(), "{}", tool.program);
        }
    }

    #[test]
    fn doc_dia_chi_postgres() {
        let address = postgres_address;
        assert_eq!(
            address("postgres://postgres:autoxide@127.0.0.1:5432/postgres"),
            Some(("127.0.0.1".to_owned(), 5432))
        );
        assert_eq!(
            address("postgresql://u@db.example/x?sslmode=require"),
            Some(("db.example".to_owned(), 5432))
        );
        assert_eq!(address("postgres://u:p@[::1]:6543/db"), Some(("::1".to_owned(), 6543)));
        // Mật khẩu có `@` hay `:`: lấy phần sau `@` cuối cùng.
        assert_eq!(address("postgres://u:p@ss:w@host:5433/db"), Some(("host".to_owned(), 5433)));
        assert_eq!(address("sqlite://data.db"), None);
        assert_eq!(address("postgres://u@:5432/db"), None);
        assert_eq!(address("postgres://u@host:port/db"), None);
    }

    #[test]
    fn doc_dia_trong_tu_df() {
        let df = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n\
                  /dev/sda1        100000000  40000000  60000000      40% /\n";
        assert_eq!(free_kib(df), Some(60_000_000));
        assert_eq!(free_kib(""), None);
    }

    #[test]
    fn cong_khong_ai_nghe_thi_khong_toi_duoc() {
        // Cổng 1 trên máy này không có ai nghe.
        assert!(!reachable("127.0.0.1", 1));
    }
}
