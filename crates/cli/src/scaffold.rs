//! Sinh workspace của một module ở repo riêng (`cargo autoxide new`) từ khuôn `examples/external-module` của core,
//! cùng các mảnh đổi tên mà `cargo xtask new-module` (module trong repo core) dùng chung.
//!
//! Đổi tên là thay đúng sáu dạng chữ của khuôn (`bookmarks`, `bookmark`, `Bookmarks`, `Bookmark`, `BOOKMARKS`,
//! `BOOKMARK`) trong một lượt quét — tên mới chứa chữ của khuôn cũng không bị thay lần hai.

use std::fs;
use std::path::{Path, PathBuf};

use crate::template::{Entry, Template};

/// Tên module và thực thể của khuôn `examples/external-module`.
pub const EXTERNAL_MODULE: &str = "bookmarks";
pub const EXTERNAL_ENTITY: &str = "bookmark";
/// Khuôn tối giản nằm chung workspace ví dụ nhưng không chép sang workspace sinh ra.
pub const MINIMAL_MODULE: &str = "hello";
/// Repo mà workspace sinh ra phụ thuộc vào bằng git tag.
pub const REPOSITORY: &str = "https://github.com/thuongtamduy/autoxide";

/// Tên không dùng được: tiền tố bảng hệ thống của database, crate sẵn có, từ khoá Rust.
const RESERVED: [&str; 12] = [
    "sqlite", "pg", "kernel", "testkit", "app", "xtask", "api", "crate", "self", "super", "mod",
    "type",
];

/// File lock của workspace.
const LOCK_FILE: &str = "Cargo.lock";

/// Nơi lấy `Cargo.lock` của một tag phát hành (GitHub raw).
pub fn lock_url(version: &str) -> String {
    let path = REPOSITORY.trim_start_matches("https://github.com/");
    format!("https://raw.githubusercontent.com/{path}/v{version}/{LOCK_FILE}")
}

/// `Cargo.lock` của core theo `core`: bản tag tải từ GitHub (lock của đúng tag, nên repo mới bắt đầu từ bộ phiên bản
/// thư viện mà bản phát hành đã được test), `--core-path` đọc lock của bản checkout. Tải bằng lệnh `curl`: CLI cố ý không
/// kéo thư viện HTTP (người lạ `cargo install` nó; `reqwest` + rustls nhân thời gian build lên nhiều lần cho một lần tải
/// duy nhất). Không tải được thì trả lỗi; người gọi cảnh báo bằng [`lock_warning`] và để cargo tự giải phiên bản.
pub fn core_lock(core: &CoreSource<'_>) -> Result<String, String> {
    match core {
        CoreSource::Path(dir) => fs::read_to_string(dir.join(LOCK_FILE))
            .map_err(|error| format!("cannot read {}: {error}", dir.join(LOCK_FILE).display())),
        CoreSource::Tag(version) => download("curl", &lock_url(version)),
    }
}

/// Tải `url` bằng chương trình `program` (`curl`; test thay bằng tên không có để thử nhánh máy thiếu curl).
fn download(program: &str, url: &str) -> Result<String, String> {
    let output = std::process::Command::new(program)
        .args(["--fail", "--silent", "--show-error", "--location", "--max-time", "30", url])
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                format!("`{program}` is not installed, so {url} could not be downloaded")
            }
            _ => format!("cannot run `{program}` to download {url}: {error}"),
        })?;
    if !output.status.success() {
        return Err(format!(
            "cannot download {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{url} is not text"))
}

/// Lời cảnh báo khi không lấy được lock của core (`error` từ [`core_lock`] / [`write_lock`]): hậu quả, và cách làm tay
/// (với bản tag: tải đúng `url` rồi `cargo update --workspace`).
pub fn lock_warning(error: &str, core: &CoreSource<'_>, target: &Path) -> String {
    let lock = target.join(LOCK_FILE);
    let fetch = match core {
        CoreSource::Tag(version) => {
            format!("download {} (any browser or HTTP tool)", lock_url(version))
        }
        CoreSource::Path(dir) => format!("copy {}", dir.join(LOCK_FILE).display()),
    };
    format!(
        "warning: {error}\n  \
         without it, the first build resolves every library to its newest version instead of the versions this \
         Autoxide release was tested with, and may fail to compile or behave differently.\n  \
         to fix it by hand: {fetch}, save it as {}, then run `cargo update --workspace` in {}.",
        lock.display(),
        target.display()
    )
}

/// Ghi `text` làm `Cargo.lock` của workspace ở `target`.
pub fn write_lock(target: &Path, text: &str) -> Result<(), String> {
    let path = target.join(LOCK_FILE);
    fs::write(&path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Một dạng chữ của khuôn và chữ thay nó.
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// Workspace sinh ra lấy core từ đâu.
pub enum CoreSource<'a> {
    /// Git tag `v<version>` của repo công khai (mặc định: người lạ dùng ngay).
    Tag(&'a str),
    /// Thư mục gốc của một bản checkout (`--core-path`): thử khung với code core đang sửa — gate sinh khung rồi
    /// build + test nó theo cách này.
    Path(&'a Path),
}

/// Luật đặt tên module, cộng: số ít khác số nhiều, không đụng module sẵn có (`existing`).
pub fn validate(module: &str, entity: &str, existing: &[String]) -> Result<(), String> {
    for (what, name) in [("module", module), ("entity", entity)] {
        let mut chars = name.chars();
        let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        if !starts_with_letter
            || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            || name.ends_with('_')
            || name.contains("__")
        {
            return Err(format!(
                "{what} name `{name}` must start with a lowercase letter and use only lowercase \
                 letters, digits and single `_` (e.g. `bookmarks`)"
            ));
        }
        if RESERVED.contains(&name) {
            return Err(format!("{what} name `{name}` is reserved; choose another"));
        }
    }
    if module == entity {
        return Err(format!(
            "the entity name must differ from the module name: the module is the collection \
             (`bookmarks`), the entity one record (`bookmark`); got `{module}` for both"
        ));
    }
    for other in existing {
        if other == module {
            return Err(format!(
                "module `{module}` already exists in the core (modules/{module}); choose another name"
            ));
        }
        // Tên module là tiền tố bảng: `a` và `a_b` sẽ giẫm bảng của nhau.
        if other.starts_with(&format!("{module}_")) || module.starts_with(&format!("{other}_")) {
            return Err(format!(
                "module `{module}` and the core module `{other}` would share a table prefix; \
                 choose a name that is not `{other}_…` or a prefix of it"
            ));
        }
    }
    Ok(())
}

/// Sinh vào `target` (chưa có) workspace của module `module` từ `template`: đổi tên, phụ thuộc core theo `core`.
/// Trả về các file đã ghi.
pub fn generate_external(
    template: &Template,
    target: &Path,
    module: &str,
    entity: &str,
    core: &CoreSource<'_>,
) -> Result<Vec<PathBuf>, String> {
    // Module chính thức chạy cùng binary: tên (tiền tố bảng) không được đụng chúng.
    validate(module, entity, &template.modules)?;
    if target.exists() {
        return Err(format!(
            "{} already exists; choose another folder (--dir) or remove it",
            target.display()
        ));
    }
    let renames = renames_from(EXTERNAL_MODULE, EXTERNAL_ENTITY, module, entity);
    let mut written = Vec::new();
    for entry in &template.entries {
        let destination = target.join(rename(entry.path(), &renames));
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        match entry {
            // Liên kết (`CLAUDE.md` → `AGENTS.md`) giữ là liên kết; nơi không có symlink thì chép nội dung đích.
            Entry::Link { target: link, .. } => {
                write_link(template, &destination, &rename(link, &renames), &renames)?;
            }
            Entry::File { path, text } => {
                let mut text = rename(text, &renames);
                // Lời hướng dẫn trong khuôn viết `vX.Y.Z`; repo sinh ra từ một bản phát hành ghi đúng tag của nó.
                if let CoreSource::Tag(version) = core {
                    text = text.replace("vX.Y.Z", &format!("v{version}"));
                }
                if path == "Cargo.toml" {
                    text = external_manifest(&text, core)?;
                }
                // Khuôn `hello` không được chép sang, nên `check.sh` không được `-p` tới nó (cargo báo "not a member").
                if path == "check.sh" {
                    text = text.replace(&format!(" -p acme-{MINIMAL_MODULE}"), "");
                }
                // Ví dụ trong repo core bỏ qua `Cargo.lock` (`check.sh` chép lock của core vào); repo của người dùng
                // phải commit lock của mình, nên bỏ các dòng đó.
                if path == ".gitignore" {
                    text = text
                        .lines()
                        .filter(|line| !line.contains("Cargo.lock"))
                        .map(|line| format!("{line}\n"))
                        .collect();
                }
                fs::write(&destination, text)
                    .map_err(|error| format!("cannot write {}: {error}", destination.display()))?;
                // `check.sh` chạy được ngay.
                #[cfg(unix)]
                if path.ends_with(".sh") {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&destination, fs::Permissions::from_mode(0o755));
                }
            }
        }
        written.push(destination);
    }
    Ok(written)
}

#[cfg(unix)]
fn write_link(
    _template: &Template,
    destination: &Path,
    link: &str,
    _renames: &[Rename],
) -> Result<(), String> {
    std::os::unix::fs::symlink(link, destination)
        .map_err(|error| format!("cannot link {}: {error}", destination.display()))
}

#[cfg(not(unix))]
fn write_link(
    template: &Template,
    destination: &Path,
    link: &str,
    renames: &[Rename],
) -> Result<(), String> {
    // Windows cần quyền riêng để tạo symlink: chép nội dung file đích (cùng thư mục).
    let text = template
        .entries
        .iter()
        .find_map(|entry| match entry {
            Entry::File { path, text } if rename(path, renames) == link => Some(text.as_str()),
            _ => None,
        })
        .ok_or_else(|| {
            format!("{}: link target {link} not in the template", destination.display())
        })?;
    fs::write(destination, rename(text, renames))
        .map_err(|error| format!("cannot write {}: {error}", destination.display()))
}

/// `Cargo.toml` của workspace sinh ra: ba crate của core theo `core` (git tag hay thư mục) thay cho đường dẫn trong
/// repo. Lỗi nếu khuôn không còn các dòng đường dẫn đó (khuôn đổi mà quên chỗ này).
pub fn external_manifest(text: &str, core: &CoreSource<'_>) -> Result<String, String> {
    // Khuôn `--minimal` là thành viên của workspace ví dụ nhưng không chép sang workspace sinh ra.
    let mut out = text.replace(&format!(", \"{MINIMAL_MODULE}\""), "");
    for (name, dir) in
        [("autoxide", "app"), ("autoxide-kernel", "kernel"), ("autoxide-testkit", "testkit")]
    {
        let path = format!("{name} = {{ path = \"../../crates/{dir}\" }}");
        if !out.contains(&path) {
            return Err(format!("examples/external-module/Cargo.toml: line `{path}` not found"));
        }
        let line = match core {
            CoreSource::Tag(version) => {
                format!("{name} = {{ git = \"{REPOSITORY}\", tag = \"v{version}\" }}")
            }
            CoreSource::Path(root) => {
                let crate_dir = root.join("crates").join(dir);
                // Chuỗi TOML: `\` của Windows phải viết thành `/`.
                let crate_dir = crate_dir.to_string_lossy().replace('\\', "/");
                format!("{name} = {{ path = \"{crate_dir}\" }}")
            }
        };
        out = out.replace(&path, &line);
    }
    Ok(out)
}

/// Sáu dạng chữ, dạng dài trước dạng ngắn (`Notes` trước `Note`), của khuôn `template_module` /
/// `template_entity` sang `module` / `entity`.
pub fn renames_from(
    template_module: &str,
    template_entity: &str,
    module: &str,
    entity: &str,
) -> Vec<Rename> {
    let forms = |name: &str| [pascal(name), name.to_ascii_uppercase(), name.to_owned()];
    let [module_pascal, module_upper, module_lower] = forms(module);
    let [entity_pascal, entity_upper, entity_lower] = forms(entity);
    let [template_pascal, template_upper, template_lower] = forms(template_module);
    let [one_pascal, one_upper, one_lower] = forms(template_entity);
    vec![
        Rename { from: template_pascal, to: module_pascal },
        Rename { from: one_pascal, to: entity_pascal },
        Rename { from: template_upper, to: module_upper },
        Rename { from: one_upper, to: entity_upper },
        Rename { from: template_lower, to: module_lower },
        Rename { from: one_lower, to: entity_lower },
    ]
}

/// `reading_lists` → `ReadingLists`.
pub fn pascal(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_ascii_uppercase().to_string() + chars.as_str()
            })
        })
        .collect()
}

/// Thay trong một lượt quét: chỗ đã thay không bị xét lại.
pub fn rename(text: &str, renames: &[Rename]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while !rest.is_empty() {
        for Rename { from, to } in renames {
            if let Some(after) = rest.strip_prefix(from.as_str()) {
                out.push_str(to);
                rest = after;
                continue 'scan;
            }
        }
        // Chép nguyên một ký tự (không cắt giữa ký tự UTF-8 nhiều byte).
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

/// Số ít đoán từ tên module: bỏ `s` cuối (`reading_lists` → `reading_list`). `None` khi không đoán được — người
/// dùng tự đặt `--entity`.
pub fn singular(module: &str) -> Option<String> {
    let stem = module.strip_suffix('s')?;
    let usable = !stem.is_empty() && !stem.ends_with(['s', '_']);
    usable.then(|| stem.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn existing() -> Vec<String> {
        ["notes", "auth", "files"].iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn ten_hop_le_va_khong_hop_le() {
        assert!(validate("bookmarks", "bookmark", &existing()).is_ok());
        assert!(validate("reading_lists", "reading_list", &existing()).is_ok());
        for (module, entity) in [
            ("Bookmarks", "bookmark"),
            ("1x", "x"),
            ("a-b", "ab"),
            ("a__b", "ab"),
            ("pg", "row"),
            ("files", "item"),
            ("auth_extra", "thing"),
            ("bookmarks", "bookmarks"),
            ("bookmarks", "type"),
        ] {
            assert!(validate(module, entity, &existing()).is_err(), "{module}/{entity}");
        }
    }

    #[test]
    fn doi_ten_mot_luot_khong_thay_lai() {
        let renames = renames_from("notes", "note", "notebooks", "notebook");
        assert_eq!(
            rename("NotesModule notes_note NOTE_CREATED NoteService", &renames),
            "NotebooksModule notebooks_notebook NOTEBOOK_CREATED NotebookService"
        );
        assert_eq!(pascal("reading_lists"), "ReadingLists");
    }

    #[test]
    fn so_it_doan_tu_ten_module() {
        assert_eq!(singular("bookmarks").as_deref(), Some("bookmark"));
        assert_eq!(singular("reading_lists").as_deref(), Some("reading_list"));
        assert_eq!(singular("glass"), None);
        assert_eq!(singular("inventory"), None);
        assert_eq!(singular("s"), None);
    }

    /// `--core-path`: ba crate của core trỏ vào thư mục của bản checkout, không còn git tag.
    #[test]
    fn core_path_tro_vao_ban_checkout() {
        let template = "autoxide = { path = \"../../crates/app\" }\n\
                        autoxide-kernel = { path = \"../../crates/kernel\" }\n\
                        autoxide-testkit = { path = \"../../crates/testkit\" }\n";
        let manifest =
            external_manifest(template, &CoreSource::Path(Path::new("/src/autoxide"))).unwrap();
        assert!(
            manifest.contains("autoxide = { path = \"/src/autoxide/crates/app\" }"),
            "{manifest}"
        );
        assert!(
            manifest.contains("autoxide-testkit = { path = \"/src/autoxide/crates/testkit\" }")
        );
        assert!(!manifest.contains("git ="), "{manifest}");
        assert!(external_manifest("[workspace]\n", &CoreSource::Tag("1.0.0")).is_err());
    }

    #[test]
    fn workspace_ngoai_khong_mang_khuon_toi_gian() {
        let text = "members = [\"bookmarks\", \"hello\", \"server\"]\n\
                    autoxide = { path = \"../../crates/app\" }\n\
                    autoxide-kernel = { path = \"../../crates/kernel\" }\n\
                    autoxide-testkit = { path = \"../../crates/testkit\" }\n";
        let out = external_manifest(text, &CoreSource::Tag("1.0.0")).unwrap();
        assert!(out.contains("members = [\"bookmarks\", \"server\"]"), "{out}");
    }

    #[test]
    fn lock_cua_tag_lay_tu_dung_tag() {
        assert_eq!(
            lock_url("1.2.3"),
            "https://raw.githubusercontent.com/thuongtamduy/autoxide/v1.2.3/Cargo.lock"
        );
    }

    #[test]
    fn lock_cua_core_path_doc_tu_checkout_va_ghi_vao_workspace() {
        let core =
            std::env::temp_dir().join(format!("autoxide-cli-lock-core-{}", std::process::id()));
        let target =
            std::env::temp_dir().join(format!("autoxide-cli-lock-new-{}", std::process::id()));
        for dir in [&core, &target] {
            let _ = fs::remove_dir_all(dir);
            fs::create_dir_all(dir).unwrap();
        }
        // Không có lock trong checkout: lỗi nói rõ, không ghi gì.
        assert!(core_lock(&CoreSource::Path(&core)).unwrap_err().contains("Cargo.lock"));
        fs::write(core.join("Cargo.lock"), "# lock of the core\n").unwrap();
        let text = core_lock(&CoreSource::Path(&core)).unwrap();
        write_lock(&target, &text).unwrap();
        assert_eq!(fs::read_to_string(target.join("Cargo.lock")).unwrap(), "# lock of the core\n");
        let _ = fs::remove_dir_all(&core);
        let _ = fs::remove_dir_all(&target);
    }

    /// Máy không có `curl`: lỗi nói rõ thiếu chương trình nào và URL nào; lời cảnh báo nêu hậu quả và cách làm tay.
    #[test]
    fn may_khong_co_curl_bao_ro_hau_qua_va_cach_lam_tay() {
        let url = lock_url("1.2.3");
        let error = download("autoxide-no-such-downloader", &url).unwrap_err();
        assert_eq!(
            error,
            format!(
                "`autoxide-no-such-downloader` is not installed, so {url} could not be downloaded"
            )
        );
        let target = Path::new("acme");
        let warning = lock_warning(&error, &CoreSource::Tag("1.2.3"), target);
        assert!(warning.starts_with(&format!("warning: {error}")), "{warning}");
        assert!(warning.contains("newest version"), "{warning}");
        assert!(warning.contains(&format!("download {url}")), "{warning}");
        assert!(
            warning.contains(&format!("save it as {}", target.join("Cargo.lock").display())),
            "{warning}"
        );
        assert!(warning.contains("cargo update --workspace"), "{warning}");
        // `--core-path`: chép lock của bản checkout.
        let warning = lock_warning("x", &CoreSource::Path(Path::new("core")), target);
        assert!(
            warning.contains(&format!("copy {}", Path::new("core").join("Cargo.lock").display())),
            "{warning}"
        );
    }

    /// Sinh thật từ khuôn NHÚNG trong binary: đổi hết tên, phụ thuộc core bằng git tag, không còn đường dẫn vào
    /// repo core; tên đụng module chính thức hay thư mục đã có bị từ chối.
    #[test]
    fn sinh_workspace_tu_khuon_nhung() {
        let template = Template::embedded().unwrap();
        let target = std::env::temp_dir().join(format!("autoxide-cli-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&target);
        let written = generate_external(
            &template,
            &target,
            "reading_lists",
            "reading_list",
            &CoreSource::Tag("1.2.3"),
        )
        .unwrap();

        let relative: Vec<String> = written
            .iter()
            .map(|path| path.strip_prefix(&target).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        for expected in [
            "Cargo.toml",
            "check.sh",
            "reading_lists/Cargo.toml",
            "reading_lists/src/lib.rs",
            "reading_lists/locales/vi.json",
            "reading_lists/src/migration/m0001_create_reading_list.rs",
            "server/src/main.rs",
            "README.md",
            "AGENTS.md",
            "CLAUDE.md",
            ".cursor/rules/module.mdc",
            ".github/workflows/ci.yml",
        ] {
            assert!(relative.contains(&expected.to_owned()), "{expected} missing: {relative:?}");
        }
        assert!(
            !relative
                .iter()
                .any(|path| { path.starts_with("target") || path.starts_with(MINIMAL_MODULE) })
        );
        let manifest = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(
            manifest.contains(
                "autoxide-kernel = { git = \"https://github.com/thuongtamduy/autoxide\", tag = \"v1.2.3\" }"
            ),
            "{manifest}"
        );
        assert!(!manifest.contains("path = \"../../crates"), "{manifest}");
        let check = fs::read_to_string(target.join("check.sh")).unwrap();
        assert!(!check.contains("acme-hello"), "{check}");
        let ignored = fs::read_to_string(target.join(".gitignore")).unwrap();
        assert!(!ignored.contains("Cargo.lock") && ignored.contains("/target/"), "{ignored}");
        let readme = fs::read_to_string(target.join("README.md")).unwrap();
        assert!(
            readme.contains("--tag v1.2.3 autoxide-cli") && !readme.contains("vX.Y.Z"),
            "{readme}"
        );
        #[cfg(unix)]
        assert_eq!(
            fs::read_link(target.join("CLAUDE.md")).unwrap(),
            Path::new("AGENTS.md"),
            "CLAUDE.md stays a link"
        );
        for path in &written {
            let text = fs::read_to_string(path).unwrap();
            assert!(
                !text.to_lowercase().contains("bookmark"),
                "`bookmark` left in {}",
                path.display()
            );
        }
        let again = generate_external(
            &template,
            &target,
            "reading_lists",
            "reading_list",
            &CoreSource::Tag("1.2.3"),
        );
        assert!(again.unwrap_err().contains("already exists"));
        let other = target.with_extension("other");
        let taken = generate_external(&template, &other, "auth", "user", &CoreSource::Tag("1.2.3"));
        assert!(taken.unwrap_err().contains("already exists in the core"));
        assert!(!other.exists());
        // Module sinh ra qua luật của `cargo autoxide check` ngay.
        let (module, violations) = crate::check::check(&target.join("reading_lists")).unwrap();
        assert_eq!(module, "reading_lists");
        assert!(violations.is_empty(), "{violations:?}");
        fs::remove_dir_all(&target).unwrap();
    }
}
