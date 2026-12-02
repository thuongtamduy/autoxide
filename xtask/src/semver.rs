//! `cargo xtask semver [--base <rev>] [--changed <rev>] [--deny] [--markdown]`: báo thay đổi phá vỡ của
//! hợp đồng Rust so với tag phát hành trước, bằng `cargo semver-checks` (đặc tả 31 A7, bước 70 P4).
//!
//! - Hợp đồng (`docs/COMPATIBILITY.md`): `autoxide-kernel`, `autoxide-testkit`, crate `autoxide` (thư viện,
//!   `autoxide::Autoxide`) và crate của mọi module hạng core / official — đọc từ bảng sinh tự động của
//!   `docs/MODULES.md`, nên module đổi hạng thì danh sách tự đổi theo. Module thử nghiệm không có cam kết.
//! - `--changed <rev>`: chỉ kiểm crate có file thuộc phần công khai đổi so với `<rev>` (job CI của pull
//!   request: kiểm hết ~30 crate mất gần một giờ, nên PR chỉ kiểm thứ nó chạm).
//!
//! - Còn `0.x`: chỉ báo cáo (thoát 0 dù có phá vỡ) — mọi bản minor của `0.x` được phép phá vỡ.
//!   Từ `1.0.0`, hay với `--deny`: có phá vỡ thì thoát 1.
//! - `--markdown`: in mục `### Breaking (Rust)` để chép vào `CHANGELOG.md` lúc phát hành: mỗi dòng nêu crate, luật,
//!   từng item bị đổi và chỗ cũ của nó.
//! - `--hints`: mỗi dòng thêm cách sửa (giữ tương thích thế nào, hay chờ bản major) và link mục tương ứng của
//!   Cargo SemVer guide — cho người sửa PR (job CI của pull request); bản chạy không `--markdown` luôn in cách sửa.
//! - Còn `0.x`, công cụ ép so như bản **patch** (`--release-type patch`): với `0.x`, bản minor được coi
//!   như major nên công cụ sẽ không báo gì; so như patch thì mọi thay đổi phá vỡ đều hiện. Từ `1.0` so
//!   như **minor**: chỉ phá vỡ bị báo; bản tăng major (`2.0.0` so với `v1.x`) chỉ báo cáo.
//! - Cần mạng và build bản cũ, lâu: chạy ở job CI `semver` (PR chạm phần công khai, PR phát hành) và lúc
//!   phát hành, không trong `./gate.sh`.
//! - Mọi lần gọi `cargo semver-checks` dùng chung một target dir (`target/semver-checks`, qua
//!   `CARGO_TARGET_DIR`): tự công cụ dựng mỗi crate trong một target dir riêng nên mỗi crate biên dịch lại toàn
//!   bộ phụ thuộc, hai lần (baseline và bản hiện tại). Rustdoc JSON vẫn do công cụ dựng như cũ (cùng project
//!   giả, cùng feature), chỉ phần biên dịch được dùng lại — kết quả không đổi. Thư mục bị xoá ở đầu mỗi lần
//!   chạy.
//! - Chạy với feature mặc định (`--default-features`): phần `unstable::` của kernel không tính.
//! - `--shard k/n`: chỉ crate thứ k, k+n, … của danh sách (sau `--changed`) — CI chia crate ra n máy.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::affected::Shard;

/// Crate nền luôn là hợp đồng, kèm đường dẫn của phần
/// công khai: sửa file ở đó thì job CI của pull request kiểm crate này.
const BASE_CRATES: [(&str, &[&str]); 3] = [
    ("autoxide-kernel", &["crates/kernel/"]),
    ("autoxide-testkit", &["crates/testkit/"]),
    // Phần công khai của crate `autoxide` chỉ có `Autoxide` ở `lib.rs`; phần còn lại là `mod` riêng.
    ("autoxide", &["crates/app/src/lib.rs"]),
];

/// Một crate thuộc hợp đồng và các tiền tố đường dẫn của phần công khai của nó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub krate: String,
    pub paths: Vec<String>,
}

impl Contract {
    /// Có file nào trong `changed` thuộc phần công khai của crate này không.
    fn touched_by(&self, changed: &[&str]) -> bool {
        changed.iter().any(|file| {
            self.paths.iter().any(|path| {
                if path.ends_with('/') { file.starts_with(path.as_str()) } else { file == path }
            })
        })
    }
}

/// Tên module hạng `core` hay `official` trong bảng giữa `<!-- modules:begin -->` và
/// `<!-- modules:end -->` của `docs/MODULES.md` (bảng do `autoxide` sinh, test của app giữ nó khớp code).
pub fn stable_modules(modules_md: &str) -> Result<Vec<String>, String> {
    let begin = modules_md.find("<!-- modules:begin -->");
    let end = modules_md.find("<!-- modules:end -->");
    let (Some(begin), Some(end)) = (begin, end) else {
        return Err(
            "docs/MODULES.md has no `<!-- modules:begin -->` … `<!-- modules:end -->` table"
                .to_owned(),
        );
    };
    let mut names = Vec::new();
    for line in modules_md[begin..end].lines() {
        // `| `name` | tier | needs | what |`
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        let [_, name, tier, ..] = cells.as_slice() else { continue };
        let Some(name) = name.strip_prefix('`').and_then(|name| name.strip_suffix('`')) else {
            continue;
        };
        if matches!(*tier, "core" | "official") {
            names.push(name.to_owned());
        }
    }
    if names.is_empty() {
        return Err("docs/MODULES.md lists no core or official module".to_owned());
    }
    Ok(names)
}

/// Mọi crate thuộc hợp đồng Rust: ba crate nền và crate của module core / official.
pub fn contract(root: &Path) -> Result<Vec<Contract>, String> {
    let text = std::fs::read_to_string(root.join("docs/MODULES.md"))
        .map_err(|error| format!("cannot read docs/MODULES.md: {error}"))?;
    let mut crates: Vec<Contract> = BASE_CRATES
        .iter()
        .map(|(krate, paths)| Contract {
            krate: (*krate).to_owned(),
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        })
        .collect();
    for module in stable_modules(&text)? {
        let dir = format!("modules/{module}");
        if !root.join(&dir).join("Cargo.toml").is_file() {
            return Err(format!(
                "docs/MODULES.md lists module `{module}` but {dir}/Cargo.toml is missing"
            ));
        }
        crates.push(Contract {
            // Quy ước tên crate: `autoxide-<module>`, `_` thành `-` (vd `einvoice_sepay`).
            krate: format!("autoxide-{}", module.replace('_', "-")),
            // Module chỉ mở `pub mod api;` và `pub fn module(…)` ở `lib.rs`.
            paths: vec![
                format!("{dir}/src/lib.rs"),
                format!("{dir}/src/api.rs"),
                format!("{dir}/src/api/"),
            ],
        });
    }
    Ok(crates)
}

/// Phiên bản công cụ đã thử (ghi ở `STACK.md`).
pub const TOOL_VERSION: &str = "0.51.0";

/// Chế độ chạy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Chỉ báo cáo (còn `0.x`).
    Report,
    /// Có phá vỡ thì thất bại (từ `1.0`, hay `--deny`).
    Deny,
}

/// Số major của một phiên bản (`1.2.3`) hay tag (`v1.2.3`).
/// `version` của workspace từ `1.0.0` trở lên: các luật tương thích (migration-safety…) chặn thay vì chỉ cảnh báo.
pub fn is_stable(version: &str) -> bool {
    major(version).is_some_and(|major| major >= 1)
}

fn major(version: &str) -> Option<u64> {
    version.trim_start_matches('v').split('.').next().and_then(|major| major.parse::<u64>().ok())
}

/// `Deny` khi `version` của workspace ≥ `1.0.0` hay có `--deny`. Ngoại lệ: bản phát hành tăng major
/// (`base` là tag `v1.4.0`, workspace `2.0.0`) được phép phá vỡ — chỉ báo cáo, để ghi vào CHANGELOG.
pub fn mode(workspace_version: &str, base: &str, deny: bool) -> Mode {
    let current = major(workspace_version);
    let major_release =
        matches!((current, major(base)), (Some(current), Some(base)) if current > base);
    if deny || (current.is_some_and(|major| major >= 1) && !major_release) {
        Mode::Deny
    } else {
        Mode::Report
    }
}

/// Loại bản phát hành đưa cho công cụ. Còn `0.x`: `patch`, để mọi thay đổi phá vỡ đều hiện (với `0.x`
/// công cụ coi bản minor như major nên sẽ im lặng). Từ `1.0`: `minor` — thêm mới (kể cả `#[deprecated]`)
/// là hợp lệ, chỉ phá vỡ mới bị báo.
pub fn release_type(workspace_version: &str) -> &'static str {
    if major(workspace_version).is_some_and(|major| major >= 1) { "minor" } else { "patch" }
}

/// Một thay đổi phá vỡ công cụ tìm thấy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub krate: String,
    /// Mã của luật, vd `function_missing`.
    pub lint: String,
    /// Câu ngắn của luật, vd `pub fn removed or renamed`.
    pub title: String,
    /// Từng chỗ vi phạm, vd `function autoxide_kernel::x, previously in file …`.
    pub places: Vec<String>,
    /// Link `ref:` của luật (mục của Cargo SemVer guide hay tài liệu của luật), nếu công cụ in.
    pub reference: Option<String>,
}

/// Đọc kết quả của `cargo semver-checks` cho một crate: mỗi khối `--- failure <lint>: <title> ---`
/// kèm các dòng dưới `Failed in:`.
pub fn parse(krate: &str, output: &str) -> Vec<Failure> {
    let mut failures = Vec::new();
    let mut in_places = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) =
            trimmed.strip_prefix("--- failure ").and_then(|rest| rest.strip_suffix(" ---"))
        {
            let (lint, title) = rest.split_once(": ").unwrap_or((rest, ""));
            failures.push(Failure {
                krate: krate.to_owned(),
                lint: lint.to_owned(),
                title: title.to_owned(),
                places: Vec::new(),
                reference: None,
            });
            in_places = false;
        } else if let Some(link) = trimmed.strip_prefix("ref: ") {
            if let Some(failure) = failures.last_mut() {
                failure.reference = Some(link.trim().to_owned());
            }
        } else if trimmed == "Failed in:" {
            in_places = true;
        } else if in_places {
            if trimmed.is_empty() {
                in_places = false;
            } else if let Some(failure) = failures.last_mut() {
                failure.places.push(relative(trimmed));
            }
        }
    }
    failures
}

/// stdout (các khối `--- failure …`) rồi stderr (dòng tiến độ `Cloning`, `Built [ … ]`), cách nhau một dòng trống: khối
/// lỗi cuối cùng của stdout không có dòng trống sau `Failed in:` nên thiếu dòng này thì `parse` nhận nhầm dòng tiến độ
/// của stderr làm chỗ vi phạm (và chúng lọt vào mục CHANGELOG).
fn combined(stdout: &[u8], stderr: &[u8]) -> String {
    format!("{}\n{}", String::from_utf8_lossy(stdout), String::from_utf8_lossy(stderr))
}

/// Bỏ phần đường dẫn trên máy build (`…/target/semver-checks/git-v0_13_0/<hash>/crates/…`) trong
/// `previously in file …` / `in file …`: repo công khai, CHANGELOG không ghi đường dẫn riêng.
fn relative(place: &str) -> String {
    let Some((head, marker, path)) = ["previously in file ", " in file "]
        .into_iter()
        .find_map(|marker| place.split_once(marker).map(|(head, path)| (head, marker, path)))
    else {
        return place.to_owned();
    };
    let start = ["/crates/", "/modules/"].iter().filter_map(|marker| path.find(marker)).min();
    match start {
        Some(start) => format!("{head}{marker}{}", &path[start + 1..]),
        None => place.to_owned(),
    }
}

/// Tách một chỗ vi phạm thành item và file chứa nó: `IfMatch::from_value, previously in file a.rs:91` →
/// (`IfMatch::from_value`, `a.rs:91`). Dạng lạ thì cả dòng là item.
pub fn item_and_file(place: &str) -> (&str, Option<&str>) {
    for marker in [", previously in file ", " in file "] {
        if let Some((item, file)) = place.split_once(marker) {
            return (item.trim(), Some(file.trim()));
        }
    }
    (place.trim(), None)
}

/// Cách sửa một thay đổi phá vỡ, theo mã luật của `cargo semver-checks` (tiếng Anh: hiện trong tóm tắt của job CI).
/// Luật mới chưa biết thì câu chung; link `ref:` của công cụ đi kèm.
pub fn fix_hint(lint: &str) -> &'static str {
    if lint.ends_with("_missing") || lint.ends_with("_removed") && !lint.contains("impl") {
        // Mất tên cũ: giữ đường cũ chạy được.
        return "The item is gone under its old path. If it was renamed or moved, keep the old path working \
                (`pub use new::Name as OldName;`, or a thin wrapper marked `#[deprecated(note = \"use … instead\")]`) \
                until the next major version; a real removal waits for a major release.";
    }
    if lint.contains("impl_removed") {
        return "A trait the type implemented is gone (often `Send`/`Sync`/`Unpin` lost through a new private field): \
                restore it (wrap the field, e.g. in `Arc<Mutex<…>>`, or implement the trait again), or wait for a \
                major release.";
    }
    if lint.contains("variant_added") || lint.contains("field_added") {
        return "Code that matches or builds this type exhaustively stops compiling. Mark types meant to grow \
                `#[non_exhaustive]` when they are introduced (gate `exhaustive`); for this one, ship the addition \
                in a major release or add a new type next to it.";
    }
    if lint.starts_with("trait_") && lint.ends_with("_added") {
        return "Every existing implementation of the trait stops compiling. Give the new item a default (a \
                provided method body, a default associated type or const), or seal the trait, or wait for a major \
                release.";
    }
    if lint.contains("parameter_count_changed")
        || lint.contains("generic")
        || lint.contains("requires")
        || lint.contains("_changed")
    {
        return "The signature changed. Add a new item with the new signature (e.g. `foo_with(…)`) and keep the \
                old one calling it, marked `#[deprecated(note = \"use foo_with instead\")]`, until the next \
                major version.";
    }
    if lint.contains("_now_") || lint.contains("_marked_") {
        return "The item became more restrictive (hidden, `unsafe`, `#[must_use]`, `#[non_exhaustive]`, private…): \
                undo the restriction, or ship it in a major release.";
    }
    "Restore the previous shape of the item, or ship the change in a major release; the reference link \
     explains the rule."
}

/// Mục `### Breaking (Rust)` cho `CHANGELOG.md` (tiếng Anh); rỗng khi không có gì. Mỗi dòng: crate, câu của luật,
/// mã luật, rồi từng item bị đổi (`` `IfMatch::from_value` (was in `crates/kernel/src/version.rs:91`) ``).
/// `hints`: thêm `Fix:` (cách sửa, [`fix_hint`]) và link của luật — cho người sửa PR, không chép vào CHANGELOG.
pub fn markdown(failures: &[Failure], hints: bool) -> String {
    if failures.is_empty() {
        return String::new();
    }
    let mut text = String::from("### Breaking (Rust)\n\n");
    for failure in failures {
        let places = if failure.places.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                failure
                    .places
                    .iter()
                    .map(|place| match item_and_file(place) {
                        (item, Some(file)) => format!("`{item}` (was in `{file}`)"),
                        (item, None) => format!("`{item}`"),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let fix = if hints {
            let link = failure
                .reference
                .as_ref()
                .map(|link| format!(" ([rule]({link}))"))
                .unwrap_or_default();
            format!(" **Fix:** {}{link}", fix_hint(&failure.lint))
        } else {
            String::new()
        };
        text.push_str(&format!(
            "- `{}` — {} (`{}`){places}.{fix}\n",
            failure.krate, failure.title, failure.lint
        ));
    }
    text
}

/// Thông báo khi chưa cài công cụ.
pub fn missing_tool() -> String {
    format!(
        "cargo-semver-checks is not installed; install it with `cargo install cargo-semver-checks \
         --version {TOOL_VERSION} --locked` (it needs the network and takes a few minutes)"
    )
}

/// Lệnh `cargo xtask semver`. Trả `Ok(true)` khi đạt.
pub fn run(
    root: &Path,
    base: Option<&str>,
    changed_since: Option<&str>,
    deny: bool,
    as_markdown: bool,
    hints: bool,
    shard: Shard,
) -> Result<bool, String> {
    let mut crates = contract(root)?;
    if let Some(since) = changed_since {
        let diff =
            crate::api_diff::git(root, &["diff", "--name-only", &format!("{since}...HEAD")])?;
        let changed: Vec<&str> = diff.lines().collect();
        crates.retain(|contract| contract.touched_by(&changed));
        if crates.is_empty() {
            eprintln!("semver: no public Rust API changed since {since}; nothing to check");
            return Ok(true);
        }
    }
    let crates = in_shard(crates.into_iter().map(|contract| contract.krate).collect(), shard);
    if crates.is_empty() {
        eprintln!(
            "semver: no contract crate in shard {}/{}; nothing to check",
            shard.index, shard.count
        );
        return Ok(true);
    }
    let installed = Command::new("cargo")
        .args(["semver-checks", "--version"])
        .current_dir(root)
        .output()
        .is_ok_and(|output| output.status.success());
    if !installed {
        return Err(missing_tool());
    }
    let base = match base {
        Some(base) => base.to_owned(),
        None => match crate::api_diff::last_release_tag(root)? {
            Some(tag) => tag,
            None => {
                eprintln!("semver: no release tag found; nothing to compare");
                return Ok(true);
            }
        },
    };
    let version = workspace_version(root)?;
    let mode = mode(&version, &base, deny);
    let target_dir = shared_target_dir(root);
    fresh_target_dir(&target_dir)?;
    let mut failures = Vec::new();
    for krate in &crates {
        let started = std::time::Instant::now();
        let output = Command::new("cargo")
            .args([
                "semver-checks",
                "check-release",
                "-p",
                krate,
                "--baseline-rev",
                &base,
                "--release-type",
                release_type(&version),
                // Chỉ feature mặc định: phần sau feature `unstable` (và các feature chỉ cho
                // test như `testing`) không phải hợp đồng SemVer. Không có cờ này công cụ bật mọi feature trừ vài tên
                // quen (`unstable`, `nightly`…), nên `testing` của kernel sẽ bị tính.
                "--default-features",
            ])
            .current_dir(root)
            .env("CARGO_TARGET_DIR", &target_dir)
            .output()
            .map_err(|error| format!("cannot run cargo semver-checks: {error}"))?;
        // stderr: CI đọc thời gian từng crate để chia shard (stdout của `--markdown` chỉ chứa mục CHANGELOG).
        eprintln!("semver: {krate} checked in {}s", started.elapsed().as_secs());
        let text = combined(&output.stdout, &output.stderr);
        let found = parse(krate, &text);
        if !output.status.success() && found.is_empty() {
            return Err(format!("cargo semver-checks failed for {krate}:\n{text}"));
        }
        failures.extend(found);
    }
    // `--markdown`: stdout chỉ chứa mục cho CHANGELOG (rỗng khi không có gì) — CI xét file rỗng hay không;
    // dòng thông tin đi stderr.
    if as_markdown {
        print!("{}", markdown(&failures, hints));
    } else {
        for failure in &failures {
            println!("warning: {} {}: {}", failure.krate, failure.lint, failure.title);
            for place in &failure.places {
                println!("  changed: {place}");
            }
            println!("  fix: {}", fix_hint(&failure.lint));
            if let Some(link) = &failure.reference {
                println!("  rule: {link}");
            }
        }
        println!(
            "semver: {} breaking change(s) to {} since {base}{}",
            failures.len(),
            crates.join(", "),
            if mode == Mode::Report { " (reported only while the version is 0.x)" } else { "" }
        );
    }
    Ok(failures.is_empty() || mode == Mode::Report)
}

/// Crate thứ k, k+n, … (đếm từ 1) của danh sách: phần của shard `k/n`. n phần cộng lại đúng bằng cả danh sách.
pub fn in_shard(crates: Vec<String>, shard: Shard) -> Vec<String> {
    crates
        .into_iter()
        .enumerate()
        .filter(|(position, _)| position % shard.count == shard.index - 1)
        .map(|(_, krate)| krate)
        .collect()
}

/// Target dir chung cho mọi lần gọi công cụ: `target/semver-checks` (như trước, `rm -rf` một chỗ là dọn hết).
///
/// Không có nó, `cargo semver-checks` dựng mỗi crate trong project giả riêng với target dir riêng
/// (`target/semver-checks/local-<crate>-…/target`), nên ~28 crate × 2 bản biên dịch lại toàn bộ phụ thuộc từ đầu.
/// Với `CARGO_TARGET_DIR`, `cargo metadata` của project giả trả về thư mục chung và cargo dùng lại mọi bản biên dịch
/// có cùng phiên bản và feature. Bản baseline và bản hiện tại của cùng một crate là hai package khác nhau (đường
/// dẫn khác) nên không lẫn bản biên dịch; chỉ file `doc/<crate>.json` là trùng tên — xem `fresh_target_dir`.
fn shared_target_dir(root: &Path) -> PathBuf {
    root.join("target").join("semver-checks")
}

/// Bắt đầu mỗi lần chạy với target dir chung trống.
///
/// Hai bản (baseline, hiện tại) của cùng crate ghi cùng một file `doc/<crate>.json`. Trong một lần chạy, mỗi bản
/// được dựng đúng một lần và công cụ đọc file ngay sau khi dựng nên không lẫn; nhưng nếu giữ thư mục sang lần chạy
/// sau, cargo có thể coi bản hiện tại là "fresh", không dựng lại, và công cụ đọc nhầm JSON của baseline.
fn fresh_target_dir(target_dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(target_dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot remove {}: {error}", target_dir.display())),
    }
}

/// `version` của `[workspace.package]` trong `Cargo.toml` gốc.
pub fn workspace_version(root: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|error| format!("cannot read Cargo.toml: {error}"))?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[workspace.package]";
        } else if in_package
            && let Some(value) =
                line.strip_prefix("version").map(str::trim).and_then(|rest| rest.strip_prefix('='))
        {
            return Ok(value.trim().trim_matches('"').to_owned());
        }
    }
    Err("Cargo.toml has no [workspace.package] version".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "
     Parsing autoxide-kernel v0.13.0 (current)
    Checking autoxide-kernel v0.13.0 -> v0.13.0 (patch change)
     Checked [   0.1s] 150 checks: 149 pass, 1 fail, 0 warn, 0 skip

--- failure inherent_method_missing: pub method removed or renamed ---

Description:
A publicly-visible method or associated fn is no longer available under its prior name.
        ref: https://doc.rust-lang.org/cargo/reference/semver.html#item-remove

Failed in:
  IfMatch::from_value, previously in file /build/target/semver-checks/git-v0_13_0/00ac47eb/crates/kernel/src/version.rs:91

     Summary semver requires new major version: 1 major and 0 minor checks failed
";

    const MODULES_MD: &str = "intro `x` | y |
<!-- modules:begin -->
| Module | Tier | Needs | What it does |
| --- | --- | --- | --- |
| `mail` | core | — | Mail. |
| `catalog` | official | — | Products. |
| `einvoice_sepay` | experimental | — | E-invoices. |
<!-- modules:end -->
| `after` | official | — | Outside the table. |
";

    #[test]
    fn semver_chi_lay_module_core_va_official() {
        assert_eq!(stable_modules(MODULES_MD).unwrap(), ["mail", "catalog"]);
        assert!(stable_modules("no table").is_err());
    }

    #[test]
    fn semver_hop_dong_tu_repo_co_ca_crate_nen_va_module_chinh_thuc() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let crates: Vec<String> =
            contract(root).unwrap().into_iter().map(|contract| contract.krate).collect();
        for krate in
            ["autoxide-kernel", "autoxide-testkit", "autoxide", "autoxide-auth", "autoxide-content"]
        {
            assert!(crates.iter().any(|name| name == krate), "{krate} missing from {crates:?}");
        }
        // Module thử nghiệm và module mẫu không có cam kết.
        for krate in ["autoxide-bookings", "autoxide-notes", "autoxide-sepay", "autoxide-catalog"] {
            assert!(!crates.iter().any(|name| name == krate), "{krate} must not be in {crates:?}");
        }
    }

    #[test]
    fn semver_chi_kiem_crate_bi_cham_phan_cong_khai() {
        let contract = Contract {
            krate: "autoxide-catalog".to_owned(),
            paths: vec![
                "modules/catalog/src/lib.rs".to_owned(),
                "modules/catalog/src/api.rs".to_owned(),
                "modules/catalog/src/api/".to_owned(),
            ],
        };
        assert!(contract.touched_by(&["modules/catalog/src/api/products.rs"]));
        assert!(contract.touched_by(&["docs/x.md", "modules/catalog/src/lib.rs"]));
        assert!(!contract.touched_by(&["modules/catalog/src/products.rs"]));
        assert!(!contract.touched_by(&["modules/catalog/src/api.rs.bak"]));
    }

    #[test]
    fn semver_shard_chia_deu_khong_bo_crate_nao() {
        let crates: Vec<String> = (1..=7).map(|n| format!("c{n}")).collect();
        let parts: Vec<Vec<String>> =
            (1..=3).map(|index| in_shard(crates.clone(), Shard { index, count: 3 })).collect();
        assert_eq!(parts[0], ["c1", "c4", "c7"]);
        assert_eq!(parts[1], ["c2", "c5"]);
        assert_eq!(parts[2], ["c3", "c6"]);
        let mut all: Vec<String> = parts.concat();
        all.sort();
        assert_eq!(all, crates);
        assert_eq!(in_shard(crates.clone(), Shard::WHOLE), crates);
        assert!(in_shard(vec!["c1".to_owned()], Shard { index: 2, count: 2 }).is_empty());
    }

    #[test]
    fn semver_khi_0x_chi_bao_cao() {
        assert_eq!(mode("0.13.0", "v0.12.0", false), Mode::Report);
        assert_eq!(release_type("0.13.0"), "patch");
    }

    #[test]
    fn semver_tu_1_0_thi_chan() {
        assert_eq!(mode("1.0.0", "v0.19.0", false), Mode::Report, "1.0 itself may break 0.x");
        assert_eq!(mode("1.1.0", "v1.0.0", false), Mode::Deny);
        assert_eq!(mode("2.3.4", "v2.3.0", false), Mode::Deny);
        // Pull request: base là SHA, không phải tag.
        assert_eq!(mode("1.1.0", "0123abcd", false), Mode::Deny);
        assert_eq!(release_type("1.1.0"), "minor");
    }

    #[test]
    fn semver_ban_tang_major_chi_bao_cao() {
        assert_eq!(mode("2.0.0", "v1.4.2", false), Mode::Report);
    }

    #[test]
    fn semver_co_deny_thi_chan() {
        assert_eq!(mode("0.13.0", "v0.12.0", true), Mode::Deny);
    }

    #[test]
    fn semver_thieu_cong_cu_bao_lenh_cai() {
        let message = missing_tool();
        assert!(message.contains("cargo install cargo-semver-checks --version"), "{message}");
        assert!(message.contains(TOOL_VERSION));
    }

    #[test]
    fn semver_doc_ket_qua_cong_cu() {
        let failures = parse("autoxide-kernel", OUTPUT);
        assert_eq!(
            failures,
            [Failure {
                krate: "autoxide-kernel".to_owned(),
                lint: "inherent_method_missing".to_owned(),
                title: "pub method removed or renamed".to_owned(),
                // Đường dẫn trên máy build bị cắt về đường dẫn trong repo.
                places: vec![
                    "IfMatch::from_value, previously in file crates/kernel/src/version.rs:91"
                        .to_owned()
                ],
                reference: Some(
                    "https://doc.rust-lang.org/cargo/reference/semver.html#item-remove".to_owned()
                ),
            }]
        );
        assert!(parse("autoxide-kernel", "     Summary no semver update required").is_empty());
    }

    #[test]
    fn semver_khong_lay_dong_tien_do_cua_stderr_lam_cho_vi_pham() {
        let stdout = "--- failure enum_missing: pub enum removed or renamed ---\n\nFailed in:\n  enum x::Y, \
                      previously in file /b/target/semver-checks/git-v0_14_0/0a/crates/kernel/src/y.rs:3\n";
        let stderr = "     Cloning v0.14.0\n       Built [  13.189s] (baseline)\n";
        let failures = parse("autoxide-kernel", &combined(stdout.as_bytes(), stderr.as_bytes()));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].places, ["enum x::Y, previously in file crates/kernel/src/y.rs:3"]);
    }

    #[test]
    fn semver_markdown_dung_dang_changelog() {
        assert_eq!(markdown(&[], false), "");
        let text = markdown(&parse("autoxide-kernel", OUTPUT), false);
        assert_eq!(
            text,
            "### Breaking (Rust)\n\n- `autoxide-kernel` — pub method removed or renamed \
             (`inherent_method_missing`): `IfMatch::from_value` (was in \
             `crates/kernel/src/version.rs:91`).\n"
        );
    }

    /// Bản cho người sửa PR: cùng dòng (CI gộp các dòng `- …` của mọi phần), thêm cách sửa và link của luật.
    #[test]
    fn semver_markdown_cho_pr_co_cach_sua() {
        let text = markdown(&parse("autoxide-kernel", OUTPUT), true);
        let line = text.lines().find(|line| line.starts_with("- ")).unwrap();
        assert!(
            line.contains("`IfMatch::from_value` (was in `crates/kernel/src/version.rs:91`)"),
            "{line}"
        );
        assert!(line.contains("**Fix:** The item is gone under its old path"), "{line}");
        assert!(line.contains("`pub use new::Name as OldName;`"), "{line}");
        assert!(
            line.ends_with(
                "([rule](https://doc.rust-lang.org/cargo/reference/semver.html#item-remove))"
            ),
            "{line}"
        );
        assert_eq!(text.lines().filter(|line| line.starts_with("- ")).count(), 1);
    }

    #[test]
    fn semver_tach_item_va_file() {
        assert_eq!(
            item_and_file(
                "IfMatch::from_value, previously in file crates/kernel/src/version.rs:91"
            ),
            ("IfMatch::from_value", Some("crates/kernel/src/version.rs:91"))
        );
        assert_eq!(
            item_and_file("variant Kind::Other in file crates/kernel/src/k.rs:7"),
            ("variant Kind::Other", Some("crates/kernel/src/k.rs:7"))
        );
        assert_eq!(item_and_file("Kind::Other"), ("Kind::Other", None));
        // Đường dẫn máy build của dạng `in file` cũng bị cắt.
        assert_eq!(
            relative(
                "struct X in file /b/target/semver-checks/git-v0_14_0/0a/modules/tax/src/api.rs:3"
            ),
            "struct X in file modules/tax/src/api.rs:3"
        );
    }

    /// Mỗi nhóm luật hay gặp có cách sửa riêng; luật lạ có câu chung.
    #[test]
    fn semver_cach_sua_theo_nhom_luat() {
        let cases = [
            ("function_missing", "gone under its old path"),
            ("enum_variant_added", "#[non_exhaustive]"),
            ("struct_pub_field_added", "#[non_exhaustive]"),
            ("trait_method_added", "default"),
            ("function_parameter_count_changed", "new signature"),
            ("method_requires_different_generic_type_params", "new signature"),
            ("auto_trait_impl_removed", "`Send`/`Sync`"),
            ("struct_now_doc_hidden", "more restrictive"),
            ("enum_marked_non_exhaustive", "more restrictive"),
            ("some_future_lint", "Restore the previous shape"),
        ];
        for (lint, expected) in cases {
            assert!(fix_hint(lint).contains(expected), "{lint}: {}", fix_hint(lint));
        }
    }
}
