//! Test của `affected.rs`, tách ra cho file đỡ dài.

use super::*;
use crate::workspace::{Dep, DepKind, Package, Role};

#[test]
fn suat_postgres_theo_ti_le_nhung_khong_qua_it() {
    // Chương trình nhiều test lấy phần theo tỉ lệ.
    assert_eq!(postgres_threads(1000, 2000), 8);
    // Chương trình ít test mà nặng vẫn được vài suất, không chạy tuần tự.
    assert_eq!(postgres_threads(125, 2000), POSTGRES_MIN_THREADS);
    // Ít test hơn mức sàn: mỗi test một suất là đủ.
    assert_eq!(postgres_threads(2, 2000), 2);
    assert_eq!(postgres_threads(0, 2000), 1);
    // Không vượt trần, kể cả khi chỉ có một chương trình.
    assert_eq!(postgres_threads(500, 500), POSTGRES_CONCURRENT_TESTS);
}

#[test]
fn chi_crate_cong_cu_thi_dung_rieng() {
    let ws = workspace();
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(tools_only(&ws, &set(&["xtask"])), Some(vec!["xtask".to_owned()]));
    assert_eq!(tools_only(&ws, &set(&["xtask", "autoxide-notes"])), None);
    assert_eq!(tools_only(&ws, &set(&["autoxide-kernel"])), None);
    assert_eq!(tools_only(&ws, &set(&[])), None);
}

#[test]
fn shard_doc_dung_va_chia_deu_moi_test() {
    assert_eq!(Shard::parse("2/3"), Some(Shard { index: 2, count: 3 }));
    assert_eq!(Shard::parse("0/2"), None);
    assert_eq!(Shard::parse("3/2"), None);
    assert_eq!(Shard::parse("1/0"), None);
    assert_eq!(Shard::parse("x"), None);
    // Mỗi test thuộc đúng một phần.
    let shards =
        [Shard { index: 1, count: 3 }, Shard { index: 2, count: 3 }, Shard { index: 3, count: 3 }];
    for position in 0..10 {
        assert_eq!(shards.iter().filter(|shard| shard.holds(position)).count(), 1);
    }
    assert!(Shard::WHOLE.holds(7));
}

fn package(name: &str, dir: &str, deps: &[(&str, DepKind)]) -> Package {
    Package {
        name: name.to_owned(),
        license: None,
        dir: dir.to_owned(),
        role: Role::from_dir(dir),
        deps: deps
            .iter()
            .map(|(name, kind)| Dep {
                name: (*name).to_owned(),
                kind: *kind,
                optional: false,
                features: Vec::new(),
            })
            .collect(),
    }
}

/// kernel ← testkit (dev) ← notes, files ← autoxide; xtask đứng riêng.
fn workspace() -> Workspace {
    use DepKind::{Dev, Normal};
    Workspace {
        root: "/repo".into(),
        packages: vec![
            package("autoxide-kernel", "crates/kernel", &[("serde", Normal)]),
            package("autoxide-testkit", "crates/testkit", &[("autoxide-kernel", Normal)]),
            package(
                "autoxide-notes",
                "modules/notes",
                &[("autoxide-kernel", Normal), ("autoxide-testkit", Dev)],
            ),
            package("autoxide-files", "modules/files", &[("autoxide-kernel", Normal)]),
            package(
                "autoxide",
                "crates/app",
                &[("autoxide-notes", Normal), ("autoxide-files", Normal)],
            ),
            package("xtask", "xtask", &[("serde", Normal)]),
        ],
    }
}

fn crates(names: &[&str]) -> Affected {
    Affected::Crates(names.iter().map(|name| (*name).to_owned()).collect())
}

fn changed(files: &[&str]) -> Affected {
    let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
    affected(&workspace(), &files)
}

#[test]
fn filterset_cua_nextest_theo_lua_chon() {
    assert_eq!(filterset(&Affected::All), "all()");
    assert_eq!(filterset(&crates(&[])), "none()");
    assert_eq!(
        filterset(&crates(&["autoxide", "autoxide-notes"])),
        "package(=autoxide) | package(=autoxide-notes)"
    );
}

#[test]
fn sua_module_chay_module_va_binary() {
    assert_eq!(
        changed(&["modules/files/src/sessions.rs"]),
        crates(&["autoxide", "autoxide-files"])
    );
}

#[test]
fn sua_kernel_chay_moi_crate_dua_vao_no() {
    assert_eq!(
        changed(&["crates/kernel/src/lib.rs"]),
        crates(&[
            "autoxide",
            "autoxide-files",
            "autoxide-kernel",
            "autoxide-notes",
            "autoxide-testkit",
        ])
    );
}

#[test]
fn dev_dependency_cung_keo_theo() {
    assert_eq!(
        changed(&["crates/testkit/src/app.rs"]),
        crates(&["autoxide", "autoxide-notes", "autoxide-testkit"])
    );
}

#[test]
fn chi_sua_tai_lieu_thi_khong_chay_gi() {
    assert_eq!(changed(&["docs/DEPLOY.md", "README.md", ".claude/skills/x/SKILL.md"]), crates(&[]));
    assert_eq!(changed(&[]), crates(&[]));
}

#[test]
fn file_dung_chung_thi_chay_het() {
    for file in ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo/config.toml"] {
        assert_eq!(changed(&["docs/DEPLOY.md", file]), Affected::All, "{file}");
    }
    // Manifest của một crate không phải file dùng chung.
    assert_eq!(changed(&["xtask/Cargo.toml"]), crates(&["xtask"]));
}

#[test]
fn huong_dan_va_vi_du_chay_test_doc_chung() {
    // Hướng dẫn chạy như test (`e2e::guides`): sửa hướng dẫn thì chạy test của `autoxide`.
    assert_eq!(changed(&["docs/guides/module-recipes.md"]), crates(&["autoxide"]));
    assert_eq!(changed(&["docs/guides/files/photo.png"]), crates(&["autoxide"]));
    assert_eq!(changed(&["examples/external-module/AGENTS.md"]), crates(&["xtask"]));
}

#[test]
fn duong_dan_nhung_va_chuan_hoa() {
    let text = r#"const A: &str = include_str!("../../../../docs/MODULES.md");
        const B: &[u8] = include_bytes!("../locales/x.bin"); fn c() { include_str!("y.txt"); }"#;
    let mut paths = included_paths(text);
    paths.sort();
    assert_eq!(paths, ["../../../../docs/MODULES.md", "../locales/x.bin", "y.txt"]);
    let dir = Path::new("crates/app/src/e2e");
    assert_eq!(
        normalize(&dir.join("../../../../docs/MODULES.md")).as_deref(),
        Some("docs/MODULES.md")
    );
    assert_eq!(normalize(&dir.join("./a/../b.rs")).as_deref(), Some("crates/app/src/e2e/b.rs"));
    assert_eq!(normalize(Path::new("../outside")), None);
}

/// Dò trên một repo thật: file nhúng ngoài crate kéo crate đó, file nhúng trong crate thì không
/// cần (đã thuộc crate).
#[test]
fn file_nhung_ngoai_crate_keo_crate_nhung_no() {
    let repo = TempRepo::new("include");
    repo.write(
        "crates/app/src/e2e/modules.rs",
        "const M: &str = include_str!(\"../../../../docs/MODULES.md\");\n",
    );
    repo.write("crates/app/src/lib.rs", "const V: &str = include_str!(\"../locales/vi.json\");\n");
    repo.write("docs/MODULES.md", "x");
    let mut workspace = workspace();
    workspace.root = repo.0.clone();
    assert_eq!(
        included_files(&workspace),
        vec![("docs/MODULES.md".to_owned(), "autoxide".to_owned())]
    );
    let files = vec!["docs/MODULES.md".to_owned()];
    assert_eq!(affected(&workspace, &files), crates(&["autoxide"]));
}

#[test]
fn file_sinh_tu_code_chay_test_cua_binary() {
    // `api_diff` của xtask cũng so hợp đồng đã commit; test của kernel đọc nó (trường bí mật của thân request,
    // `ops/approvals/secret_fields.rs`) nên kernel và crate kéo kernel theo cũng chạy.
    assert_eq!(
        changed(&["docs/openapi.json"]),
        crates(&[
            "autoxide",
            "autoxide-files",
            "autoxide-kernel",
            "autoxide-notes",
            "autoxide-testkit",
            "xtask"
        ])
    );
    assert_eq!(changed(&[".env.example"]), crates(&["autoxide"]));
    // Từng sót khi danh sách còn viết tay: test của `autoxide` đọc hai thư mục này lúc chạy.
    assert_eq!(changed(&["docs/quality/agent-eval.schema.json"]), crates(&["autoxide"]));
    assert_eq!(
        changed(&["xtask/migration-schema/notes.sqlite.txt"]),
        crates(&["autoxide", "xtask"])
    );
}

/// Repo git tạm có một commit; tự xoá khi ra khỏi scope.
struct TempRepo(PathBuf);

impl TempRepo {
    fn new(name: &str) -> Self {
        let nanos =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(dir.join("modules/notes")).unwrap();
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.join("modules/notes/a.rs"), "a").unwrap();
        std::fs::write(dir.join("modules/notes/b.rs"), "b").unwrap();
        let repo = TempRepo(dir);
        repo.git(&["init", "--quiet"]);
        repo.git(&["add", "--all"]);
        repo.git(&["commit", "--quiet", "--message", "init"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let mut all = vec!["-c", "user.name=test", "-c", "user.email=test@example.invalid"];
        all.extend_from_slice(args);
        git(&self.0, &all).unwrap()
    }

    fn write(&self, file: &str, content: &str) {
        std::fs::create_dir_all(self.0.join(file).parent().unwrap()).unwrap();
        std::fs::write(self.0.join(file), content).unwrap();
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn so_voi_lan_xanh_gan_nhat_chi_lay_file_doi_sau_do() {
    let repo = TempRepo::new("green");
    // Chưa có mốc xanh: so với nhánh được nêu, như cách cũ.
    repo.write("modules/notes/a.rs", "a2");
    let tree = snapshot_tree(&repo.0).unwrap();
    let (_, files) = changed_since(&repo.0, Some("HEAD"), &tree).unwrap();
    assert_eq!(files, vec!["modules/notes/a.rs".to_owned()]);

    // Ghi mốc xanh tại cây đó; sau đó sửa b, thêm c, xoá a, thêm file bị .gitignore.
    repo.git(&["update-ref", GREEN_REF, &tree]);
    repo.write("modules/notes/b.rs", "b2");
    repo.write("modules/notes/c.rs", "c");
    repo.write("target/debug/x", "ignored");
    std::fs::remove_file(repo.0.join("modules/notes/a.rs")).unwrap();
    let tree = snapshot_tree(&repo.0).unwrap();
    let (base, mut files) = changed_since(&repo.0, None, &tree).unwrap();
    files.sort();
    assert_eq!(base, "the last green run");
    assert_eq!(files, ["modules/notes/a.rs", "modules/notes/b.rs", "modules/notes/c.rs"]);

    // Cây không đổi thì không có file nào; phần đã `git add` của người dùng giữ nguyên.
    repo.git(&["update-ref", GREEN_REF, &tree]);
    let (_, files) = changed_since(&repo.0, None, &snapshot_tree(&repo.0).unwrap()).unwrap();
    assert!(files.is_empty(), "{files:?}");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
}

/// `crates/kernel/CHANGELOG.md` là symlink tới `CHANGELOG.md` gốc mà kernel nhúng: đổi file gốc phải chạy test của
/// kernel (trước đây `test-filter` bỏ sót). Symlink nằm ngoài crate thì không kéo gì (ví dụ cũ: `AGENTS.md` → `CLAUDE.md`; nay chỉ còn là kịch bản kiểm).
#[cfg(unix)]
#[test]
fn symlink_trong_crate_keo_file_no_tro_toi() {
    let repo = TempRepo::new("symlink");
    repo.write("CHANGELOG.md", "# Changelog");
    repo.write("CLAUDE.md", "rules");
    repo.write("docs/shared/x.json", "{}");
    std::os::unix::fs::symlink("../../CHANGELOG.md", repo.0.join("modules/notes/CHANGELOG.md"))
        .unwrap();
    std::os::unix::fs::symlink("../../docs/shared", repo.0.join("modules/notes/shared")).unwrap();
    std::os::unix::fs::symlink("CLAUDE.md", repo.0.join("AGENTS.md")).unwrap();
    repo.git(&["add", "--all"]);
    let mut workspace = workspace();
    workspace.root = repo.0.clone();
    let changed = |files: &[&str]| {
        affected(&workspace, &files.iter().map(|file| (*file).to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(changed(&["CHANGELOG.md"]), crates(&["autoxide", "autoxide-notes"]));
    assert_eq!(changed(&["docs/shared/x.json"]), crates(&["autoxide", "autoxide-notes"]));
    assert_eq!(changed(&["CLAUDE.md"]), crates(&[]));
    assert_eq!(changed(&["docs/shared-other.json"]), crates(&[]));
}

#[test]
fn thu_muc_trung_tien_to_khong_bi_nham() {
    // `modules/notes-extra` không thuộc `modules/notes`.
    assert_eq!(changed(&["modules/notes-extra/README.md"]), crates(&[]));
}
