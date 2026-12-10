//! Luật `host-tier`: hạng nội bộ của kernel (`autoxide_kernel::host::…`, feature `host`) chỉ `autoxide-host` dùng.
//!
//! Phần đó (backup, transfer, migration: khoá và rollback, phần đa khách chỉ binary dùng: placement, migration và nâng
//! cấp của chúng, dựng / đóng registry) không thuộc hợp đồng và đổi được ở bất kỳ bản nào. Trong workspace
//! cargo gộp feature (binary kéo `autoxide-host`, crate này bật `host`) nên module viết `autoxide_kernel::host::…` vẫn
//! biên dịch được — chỉ đọc chữ mới bắt được. Vì thế mọi thứ của hạng này là item gọi bằng đường (hàm tự do, kiểu),
//! không phải phương thức gắn vào kiểu ổn định. Binary đi qua `autoxide_host::…`. Testkit (feature `testing` của kernel
//! kéo theo `host`) dựng app có placement và mở cho test của module vài hàm bọc (`TestApp::set_placement_country`…);
//! test của kernel dùng thẳng. `cargo autoxide check` áp luật này cho module ngoài repo.

use std::fs;

use crate::boundaries::{Violation, rust_files};
use crate::workspace::{Role, Workspace};

/// Package mở được hạng nội bộ (feature `host`, hay `testing` kéo theo nó).
const GATED: [&str; 1] = ["autoxide-kernel"];

/// File riêng tư duy nhất của testkit được nhắc hạng nội bộ (khai `mod host_bridge;`, mọi mục `pub(crate)`).
const TESTKIT_BRIDGE: &str = "src/host_bridge.rs";

/// Mọi crate trừ kernel (nơi khai), `autoxide-host` (bên dùng duy nhất) và công cụ: không nhắc `autoxide_kernel::host`
/// trong mã (cả test), không bật feature `host` (hay `testing`) của kernel trong `Cargo.toml`. Testkit (bật `testing`
/// để dựng app có placement) chỉ nhắc ở [`TESTKIT_BRIDGE`], file đó không có mục `pub` ra ngoài crate và không được
/// khai `pub mod`.
pub fn check(workspace: &Workspace) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for package in &workspace.packages {
        if matches!(package.role, Role::Kernel | Role::Host | Role::Macros | Role::Tool | Role::Cli)
        {
            continue;
        }
        let dir = workspace.root.join(&package.dir);
        // Module ngoài repo (`cargo autoxide check`) có thể chưa có `Cargo.toml` trong thư mục tạm: bỏ qua phần đó.
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        let testkit = package.role == Role::Testkit;
        if testkit {
            violations.extend(bridge_problems(&dir, &package.dir)?);
        }
        // Testkit được bật `testing` (cũng là `host`) cho chính nó; mọi crate khác thì không.
        for index in enables_host(&manifest).into_iter().filter(|_| !testkit) {
            violations.push(Violation {
                rule: "host-tier",
                location: format!("{}/Cargo.toml:{}", package.dir, index + 1),
                message: "turns on the kernel feature `host` (the internal tier; `testing` implies it): only \
                          `autoxide-host` may"
                    .to_owned(),
            });
        }
        // Tên crate kernel trong mã: `autoxide_kernel`, hay tên đổi trong `Cargo.toml` (`k = { package = … }`).
        let mut crate_names = vec!["autoxide_kernel".to_owned()];
        crate_names.extend(renamed_kernel(&manifest));
        let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
        for sub in ["src", "tests", "benches", "examples"] {
            let base = dir.join(sub);
            if !base.is_dir() {
                continue;
            }
            for file in rust_files(&base)? {
                // `rust_files` trả đường dẫn dạng `src/…` dù thư mục gốc là gì.
                let relative = file.strip_prefix("src/").unwrap_or(&file).to_owned();
                files.push((format!("{sub}/{relative}"), base.join(&relative)));
            }
        }
        if dir.join("build.rs").is_file() {
            files.push(("build.rs".to_owned(), dir.join("build.rs")));
        }
        for (shown, path) in files {
            if testkit && shown == TESTKIT_BRIDGE {
                continue;
            }
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            for index in host_uses(&text, &crate_names) {
                violations.push(Violation {
                    rule: "host-tier",
                    location: format!("{}/{shown}:{}", package.dir, index + 1),
                    message: "`autoxide_kernel::host` is the kernel's internal tier, used only by \
                              `autoxide-host`: a module uses the stable path, the binary `autoxide_host::…`"
                        .to_owned(),
                });
            }
        }
    }
    Ok(violations)
}

/// Cầu của testkit (`TESTKIT_BRIDGE`) phải riêng tư: `lib.rs` không khai `pub mod host_bridge`, file không có mục
/// `pub` nào khác `pub(crate)` / `pub(super)` (hàm công khai của testkit không lộ được kiểu nội bộ qua đó).
fn bridge_problems(dir: &std::path::Path, shown: &str) -> Result<Vec<Violation>, String> {
    let mut found = Vec::new();
    let bridge = dir.join(TESTKIT_BRIDGE);
    if let Ok(text) = fs::read_to_string(&bridge) {
        for (index, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default().trim_start();
            if code.starts_with("pub ") || code.starts_with("pub(in") {
                found.push(Violation {
                    rule: "host-tier",
                    location: format!("{shown}/{TESTKIT_BRIDGE}:{}", index + 1),
                    message:
                        "the test kit's bridge to the kernel's internal tier stays private: use \
                              `pub(crate)`, never `pub`"
                            .to_owned(),
                });
            }
        }
    }
    let lib = dir.join("src/lib.rs");
    if let Ok(text) = fs::read_to_string(&lib) {
        for (index, line) in text.lines().enumerate() {
            let compact: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if compact.starts_with("pub") && compact.contains("mod host_bridge") {
                found.push(Violation {
                    rule: "host-tier",
                    location: format!("{shown}/src/lib.rs:{}", index + 1),
                    message: "`host_bridge` (the test kit's bridge to the kernel's internal tier) stays a \
                              private module"
                        .to_owned(),
                });
            }
        }
    }
    Ok(found)
}

/// Số dòng (từ 0) nhắc tới hạng nội bộ qua tên crate kernel (`names`, cùng các bí danh khai trong file:
/// `use autoxide_kernel as k;`, `extern crate autoxide_kernel as k;`): `<tên>::host`, nhóm `<tên>::{…, host, …}` (cả
/// nhóm nhiều dòng); sau `use <tên>::*;` thì cả `host::…` đứng riêng. Bỏ chú thích `//`.
fn host_uses(text: &str, names: &[String]) -> Vec<usize> {
    let lines: Vec<&str> =
        text.lines().map(|line| line.split("//").next().unwrap_or_default()).collect();
    let mut names = names.to_vec();
    let mut glob = false;
    let mut in_group = false; // trong `use <tên>::{` nhiều dòng: `self as k` ở dòng sau cũng là bí danh
    for code in &lines {
        let compact: String = code.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut heads = Vec::new();
        for name in &names {
            heads.push(format!("use {name} as "));
            heads.push(format!("crate {name} as "));
            heads.push(format!("use ::{name} as "));
            heads.push(format!("{name}::{{self as "));
            glob |= compact.contains(&format!("{name}::*"));
        }
        let opens = names.iter().any(|name| compact.contains(&format!("{name}::{{")));
        if in_group || opens {
            heads.push("{self as ".to_owned());
            heads.push(", self as ".to_owned());
            if in_group {
                heads.push("self as ".to_owned());
            }
        }
        for head in heads {
            for (at, _) in compact.match_indices(&head) {
                let alias: String = compact[at + head.len()..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !alias.is_empty() && !names.contains(&alias) {
                    names.push(alias);
                }
            }
        }
        in_group = (in_group || opens) && !compact.contains(';');
    }
    let mut found = Vec::new();
    let mut in_group = false; // đang trong `use <tên>::{` trải nhiều dòng
    for (index, code) in lines.iter().enumerate() {
        let mut hit = names.iter().any(|name| {
            let path = format!("{name}::host");
            // Ranh giới phải: `autoxide_kernel::hostname` không phải mô-đun `host`.
            path_positions(code, &path)
                .iter()
                .any(|at| !code[at + path.len()..].starts_with(is_ident))
        });
        let opener = names.iter().find_map(|name| {
            let head = format!("{name}::{{");
            path_positions(code, &head).first().map(|at| at + head.len())
        });
        if let Some(rest) = opener {
            in_group = true;
            hit |= names_host(&code[rest..]);
        } else if in_group {
            hit |= names_host(code);
        }
        if in_group && code.contains(';') {
            in_group = false;
        }
        // Sau glob, `host::…` là đường nội bộ (không có mô-đun `host` nào khác ở gốc kernel).
        hit |= glob && path_at(code, "host::");
        if hit {
            found.push(index);
        }
    }
    found
}

/// `code` có `path` bắt đầu ở ranh giới đường dẫn (xem [`path_positions`]).
fn path_at(code: &str, path: &str) -> bool {
    !path_positions(code, path).is_empty()
}

/// Vị trí `path` bắt đầu ở ranh giới đường dẫn: trước nó không phải chữ, số, `_` hay `<tên>::` (để `x::host::` không
/// khớp `host::`, `my_autoxide_kernel::host` không khớp `autoxide_kernel::host`); `::autoxide_kernel::host` vẫn khớp.
fn path_positions(code: &str, path: &str) -> Vec<usize> {
    code.match_indices(path)
        .filter(|(at, _)| {
            let before = &code[..*at];
            match before.strip_suffix("::") {
                Some(outer) => !outer.ends_with(is_ident),
                None => !before.ends_with(is_ident),
            }
        })
        .map(|(at, _)| at)
        .collect()
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Từ `host` đứng riêng ở cấp đầu của nhóm `use` (`host`, `host::…`, `host as h`), không phải `x::host_of_url`.
fn names_host(code: &str) -> bool {
    code.match_indices("host").any(|(at, word)| {
        let before = code[..at].trim_end().chars().next_back();
        let after = code[at + word.len()..].chars().next();
        // Cấp đầu: đứng sau `{`, `,` hay đầu dòng — `tenancy::host` là đường khác.
        matches!(before, None | Some('{' | ',')) && !after.is_some_and(is_ident)
    })
}

/// Một mục của `Cargo.toml`: dòng đầu (từ 0), bảng đang đứng, phần chữ (gộp các dòng tới khi ngoặc đóng hết).
struct Entry {
    line: usize,
    table: String,
    text: String,
}

/// Các mục `khoá = giá trị` của manifest; giá trị nhiều dòng (mảng, bảng inline) gộp làm một. Bỏ chú thích `#`.
fn entries(manifest: &str) -> Vec<Entry> {
    let mut found: Vec<Entry> = Vec::new();
    let mut table = String::new();
    let mut depth = 0_i32;
    for (index, line) in manifest.lines().enumerate() {
        let (code, delta) = toml_code(line);
        let code = code.trim();
        if depth > 0 {
            if let Some(last) = found.last_mut() {
                last.text.push(' ');
                last.text.push_str(code);
            }
        } else if code.starts_with('[') {
            // Tên bảng có thể viết trong ngoặc kép: `[dependencies."autoxide-kernel"]`.
            table = code
                .trim_matches(|c| c == '[' || c == ']')
                .chars()
                .filter(|c| *c != '"' && *c != '\'')
                .collect::<String>()
                .trim()
                .to_owned();
            continue;
        } else if code.is_empty() {
            continue;
        } else {
            found.push(Entry { line: index, table: table.clone(), text: code.to_owned() });
        }
        depth = (depth + delta).max(0);
    }
    found
}

/// Phần mã của một dòng TOML (bỏ chú thích `#` nằm ngoài chuỗi) và số ngoặc `[`/`{` mở trừ đóng ngoài chuỗi — để
/// `description = "a [b] # c"` không làm lệch các mục sau. Chuỗi nhiều dòng (`"""`) không xét: manifest phụ thuộc
/// không dùng.
fn toml_code(line: &str) -> (String, i32) {
    let mut code = String::new();
    let mut delta = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in line.chars() {
        match quote {
            Some(open) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' && open == '"' {
                    escaped = true;
                } else if c == open {
                    quote = None;
                }
            }
            None => match c {
                '#' => break,
                '"' | '\'' => quote = Some(c),
                '[' | '{' => delta += 1,
                ']' | '}' => delta -= 1,
                _ => {}
            },
        }
        code.push(c);
    }
    (code, delta)
}

/// Khoá của mục `khoá = …` (bỏ ngoặc kép): `"autoxide-kernel"` → `autoxide-kernel`.
fn entry_key(compact: &str) -> String {
    compact
        .split('=')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| *c != '"' && *c != '\'')
        .collect()
}

/// Phần đứng sau `dependencies.` của tên bảng (`dependencies.autoxide-kernel`, `target.x.dev-dependencies.k`).
fn dependency_table(table: &str) -> Option<&str> {
    ["dependencies.", "dev-dependencies.", "build-dependencies."]
        .iter()
        .find_map(|head| table.find(head).map(|at| &table[at + head.len()..]))
}

/// Bảng phụ thuộc (`[dependencies]`, `[target.x.dev-dependencies]`…).
fn is_dependency_list(table: &str) -> bool {
    table.ends_with("dependencies")
}

/// Mục `package = "<crate>"` trỏ tới kernel (phụ thuộc đổi tên).
fn names_gated_package(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    GATED.iter().any(|name| compact.contains(&format!("package=\"{name}\"")))
}

/// Mục có bật feature `host`: `"host"`, hay `"testing"` (kéo theo `host`), trong mảng `features`.
fn lists_host(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    compact.find("features=[").is_some_and(|at| {
        let array = &compact[at..];
        let array = &array[..array.find(']').unwrap_or(array.len())];
        array.contains("\"host\"") || array.contains("\"testing\"")
    })
}

/// Số dòng (từ 0) của `Cargo.toml` bật feature `host` của `autoxide-kernel`: trong mục phụ thuộc (inline, bảng
/// `[dependencies.<crate>]`, đổi tên bằng `package = …`, mảng nhiều dòng), hay chuyển tiếp `"autoxide-kernel/host"` ở
/// `[features]`.
fn enables_host(manifest: &str) -> Vec<usize> {
    let entries = entries(manifest);
    let mut found = Vec::new();
    // Bảng `[dependencies.<x>]` trỏ tới kernel: theo tên bảng, hay mục `package` bên trong.
    let gated_tables: Vec<&str> = entries
        .iter()
        .filter_map(|entry| {
            let name = dependency_table(&entry.table)?;
            let gated = GATED.contains(&name)
                || (entry.text.starts_with("package") && names_gated_package(&entry.text));
            gated.then_some(entry.table.as_str())
        })
        .collect();
    for entry in &entries {
        let compact: String = entry.text.chars().filter(|c| !c.is_whitespace()).collect();
        let passthrough = GATED.iter().any(|name| {
            compact.contains(&format!("\"{name}/host\""))
                || compact.contains(&format!("\"{name}/testing\""))
        });
        let key = entry_key(&compact);
        let inline_gated = is_dependency_list(&entry.table)
            && (GATED.iter().any(|name| key == *name || key.starts_with(&format!("{name}.")))
                || names_gated_package(&entry.text));
        let in_gated_table = gated_tables.contains(&entry.table.as_str());
        let enables = passthrough || ((inline_gated || in_gated_table) && lists_host(&entry.text));
        if enables {
            found.push(entry.line);
        }
    }
    found
}

/// Tên mà mã dùng cho kernel khi `Cargo.toml` đổi tên phụ thuộc (`k = { package = "autoxide-kernel" }`, bảng
/// `[dependencies.k]` có `package = "autoxide-kernel"`), dạng `snake_case`.
fn renamed_kernel(manifest: &str) -> Vec<String> {
    let mut names = Vec::new();
    for entry in entries(manifest) {
        let compact: String = entry.text.chars().filter(|c| !c.is_whitespace()).collect();
        if !compact.contains("package=\"autoxide-kernel\"") {
            continue;
        }
        let name = if is_dependency_list(&entry.table) {
            entry_key(&compact)
        } else if let Some(name) = dependency_table(&entry.table) {
            name.to_owned()
        } else {
            continue;
        };
        names.push(name.replace('-', "_"));
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel() -> Vec<String> {
        vec!["autoxide_kernel".to_owned()]
    }

    #[test]
    fn bat_duong_noi_bo_ca_dang_ngoac() {
        let text = "use autoxide_kernel::host::backup;\n\
                    use autoxide_kernel::{error::Error, host as h};\n\
                    use autoxide_kernel::{\n    db,\n    host::transfer,\n};\n\
                    use autoxide_kernel::tenancy::domains::host_of_url;\n\
                    use autoxide_kernel::{tenancy::host};\n\
                    // autoxide_kernel::host trong chú thích\n\
                    use autoxide_host::backup;\n\
                    let x = ::autoxide_kernel::host::transfer::copy_modules;\n\
                    use my_autoxide_kernel::host;\n";
        assert_eq!(host_uses(text, &kernel()), [0, 1, 4, 10]);
    }

    #[test]
    fn bat_bi_danh_va_glob() {
        let alias = "use autoxide_kernel as k;\nfn f() { k::host::backup::read_file(p); }\n";
        assert_eq!(host_uses(alias, &kernel()), [1]);
        let external = "extern crate autoxide_kernel as kern;\nuse kern::{db, host};\n";
        assert_eq!(host_uses(external, &kernel()), [1]);
        let glob =
            "use autoxide_kernel::*;\nlet t = host::transfer::copy_modules;\nlet u = x::host::y;\n";
        assert_eq!(host_uses(glob, &kernel()), [1]);
        let grouped = "use autoxide_kernel::{self as k, db};\nlet a = k::host::backup::read_file;\n\
                       use autoxide_kernel::{\n    error,\n    self as kk,\n};\nlet b = kk::host::transfer::X;\n";
        assert_eq!(host_uses(grouped, &kernel()), [1, 6]);
        // Ranh giới phải: không phải mô-đun `host`.
        assert!(host_uses("use autoxide_kernel::hostname::X;\n", &kernel()).is_empty());
        // Tên đổi trong Cargo.toml.
        let renamed = "use kern::host::backup;\n";
        assert_eq!(host_uses(renamed, &["autoxide_kernel".to_owned(), "kern".to_owned()]), [0]);
    }

    #[test]
    fn bat_feature_host_cua_kernel() {
        let manifest = "[dependencies]\nautoxide-kernel = { workspace = true, features = [\"host\"] }\n\
                        [dev-dependencies]\nautoxide-testkit.workspace = true\n\
                        autoxide-host.workspace = true\n[features]\nhost = [\"autoxide-kernel/host\"]\n";
        assert_eq!(enables_host(manifest), [1, 6]);
        let default = "[features]\ndefault = [\"autoxide-kernel/host\"]\n";
        assert_eq!(enables_host(default), [1]);
        // `testing` kéo theo `host`: bật nó cũng là bật hạng nội bộ.
        let testing = "[dev-dependencies]\nk = { package = \"autoxide-kernel\", features = [\"testing\"] }\n\
                       [features]\nx = [\"autoxide-kernel/testing\"]\n";
        assert_eq!(enables_host(testing), [1, 3]);
    }

    #[test]
    fn cau_cua_testkit_phai_rieng_tu() {
        let dir = std::env::temp_dir().join(format!("host-tier-bridge-{}", std::process::id()));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join(TESTKIT_BRIDGE),
            "// pub chú thích\npub(crate) use autoxide_kernel::host::tenancy::Placements;\n\
             pub use autoxide_kernel::host::tenancy::NewPlacement;\n",
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "mod app;\npub mod host_bridge;\n").unwrap();
        let found = bridge_problems(&dir, "crates/testkit").unwrap();
        let locations: Vec<&str> = found.iter().map(|v| v.location.as_str()).collect();
        assert_eq!(
            locations,
            ["crates/testkit/src/host_bridge.rs:3", "crates/testkit/src/lib.rs:2"]
        );
        fs::write(dir.join("src/lib.rs"), "mod host_bridge;\n").unwrap();
        fs::write(dir.join(TESTKIT_BRIDGE), "pub(crate) use autoxide_kernel::host::tenancy::X;\n")
            .unwrap();
        assert!(bridge_problems(&dir, "crates/testkit").unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bat_bang_mang_nhieu_dong_va_doi_ten() {
        let table = "[dependencies.autoxide-kernel]\nworkspace = true\nfeatures = [\n    \"unstable\",\n    \"host\",\n]\n";
        assert_eq!(enables_host(table), [2]);
        let inline = "[dependencies]\nautoxide-kernel = { workspace = true, features = [\n  \"host\",\n] }\n";
        assert_eq!(enables_host(inline), [1]);
        let renamed = "[dependencies]\nk = { package = \"autoxide-kernel\", version = \"0\", features = [\"host\"] }\n";
        assert_eq!(enables_host(renamed), [1]);
        assert_eq!(renamed_kernel(renamed), ["k"]);
        let renamed_table = "[target.'cfg(unix)'.dependencies.kern]\npackage = \"autoxide-kernel\"\nfeatures = [\"host\"]\n";
        assert_eq!(enables_host(renamed_table), [2]);
        assert_eq!(renamed_kernel(renamed_table), ["kern"]);
        // Chuỗi có ngoặc / `#` không làm lệch; khoá trong ngoặc kép vẫn bắt.
        let strings = "[package]\ndescription = \"a [b] {c # d\"\n[dependencies]\n\
                       \"autoxide-kernel\" = { workspace = true, features = [\"host\"] }\n\
                       [dependencies.\"autoxide-kernel\"]\nfeatures = [\"host\"]\n";
        assert_eq!(enables_host(strings), [3, 5]);
        // Không bật `host`: không báo.
        let fine = "[dependencies]\nautoxide-kernel = { workspace = true, features = [\"unstable\"] }\n\
                    [features]\nhost = []\n";
        assert!(enables_host(fine).is_empty());
    }
}
