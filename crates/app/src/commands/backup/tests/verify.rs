//! `autoxide backup verify` và lần kiểm SHA-256 của restore: bản backup ghi mã băm của `database.sqlite` và từng file;
//! file lệch (cùng cỡ), thiếu, thừa đều bị báo, và restore từ chối trước khi chạm đích. Chạy trên SQLite và Postgres.
use super::*;
use serde_json::json;

fn manifest_of(directory: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(directory.join(MANIFEST)).unwrap()).unwrap()
}

fn write_manifest(directory: &Path, manifest: &Value) {
    std::fs::write(directory.join(MANIFEST), manifest.to_string()).unwrap();
}

/// Bản chép trọn của bản backup `backup`, tên `name` trong `scratch`.
fn copy_backup(scratch: &Scratch, backup: &Path, name: &str) -> PathBuf {
    let copy = scratch.0.join(name);
    std::fs::create_dir_all(&copy).unwrap();
    for file in [MANIFEST, "database.sqlite"] {
        std::fs::copy(backup.join(file), copy.join(file)).unwrap();
    }
    copy_tree(&backup.join(FILES_DIR), &copy.join(FILES_DIR));
    copy
}

#[tokio::test]
async fn backup_ghi_ma_bam_va_verify_bat_file_hong() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone()).await.unwrap();

        // Mã băm của mọi file trừ `backup.json`, đúng SHA-256 của nội dung.
        let manifest = manifest_of(&backup);
        let recorded = manifest["sha256"].as_object().unwrap();
        let mut listed: Vec<&str> = recorded.keys().map(String::as_str).collect();
        listed.sort_unstable();
        assert_eq!(listed, ["database.sqlite", "files/files/a", "files/files/b/c"]);
        let file = tokio::fs::File::open(backup.join("files/files/a")).await.unwrap();
        assert_eq!(
            recorded["files/files/a"],
            autoxide_host::backup::sha256_of(file).await.unwrap().as_str()
        );
        let report = run_verify(backup.clone()).await.unwrap();
        assert!(report.contains("is intact: 3 files match their SHA-256"), "{report}");

        let target_is_empty = async || {
            let target = settings(test.url(), &scratch.0.join("files-t"));
            let database = Database::connect(&target.config.database).await.unwrap();
            let states = target.modules.migrator().unwrap().status(&database).await.unwrap();
            database.close().await.unwrap();
            states.iter().all(|state| !state.applied)
        };

        // Hỏng một byte, cùng cỡ: số file và tổng byte vẫn khớp, chỉ mã băm bắt được.
        let flipped = copy_backup(&scratch, &backup, "flipped");
        std::fs::write(flipped.join("files/files/a"), "First file").unwrap();
        let refused = run_verify(flipped.clone()).await.unwrap_err();
        assert!(refused.contains("`files/files/a` does not match its SHA-256"), "{refused}");
        let refused = run_restore(settings(test.url(), &scratch.0.join("files-t")), flipped)
            .await
            .unwrap_err();
        assert!(refused.contains("does not match its SHA-256"), "{refused}");
        assert!(target_is_empty().await, "refused before touching the target");

        // `database.sqlite` hỏng cũng bị bắt.
        let damaged = copy_backup(&scratch, &backup, "damaged");
        let mut bytes = std::fs::read(damaged.join("database.sqlite")).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(damaged.join("database.sqlite"), bytes).unwrap();
        let refused = run_verify(damaged).await.unwrap_err();
        assert!(refused.contains("`database.sqlite` does not match its SHA-256"), "{refused}");

        // Manifest nêu file không có, hay file có mà manifest không nêu.
        let missing = copy_backup(&scratch, &backup, "missing");
        let mut manifest = manifest_of(&missing);
        manifest["sha256"]["files/files/z"] = json!("00");
        write_manifest(&missing, &manifest);
        let refused = run_verify(missing).await.unwrap_err();
        assert!(
            refused.contains("`files/files/z` is listed in backup.json but missing"),
            "{refused}"
        );
        let unlisted = copy_backup(&scratch, &backup, "unlisted");
        let mut manifest = manifest_of(&unlisted);
        manifest["sha256"].as_object_mut().unwrap().remove("files/files/b/c");
        write_manifest(&unlisted, &manifest);
        let refused = run_verify(unlisted).await.unwrap_err();
        assert!(
            refused.contains("`files/files/b/c` is in the backup but has no checksum"),
            "{refused}"
        );

        // `sha256` sai kiểu (manifest hỏng): báo hỏng, không coi là bản cũ không có mã băm.
        let odd = copy_backup(&scratch, &backup, "odd");
        let mut manifest = manifest_of(&odd);
        manifest["sha256"] = json!("none");
        write_manifest(&odd, &manifest);
        let refused = run_verify(odd).await.unwrap_err();
        assert!(refused.contains("is not a map of file checksums"), "{refused}");

        // Bản backup làm trước khi có mã băm: kiểm được số file, nói rõ nội dung chưa được kiểm.
        let older = copy_backup(&scratch, &backup, "older");
        let mut manifest = manifest_of(&older);
        manifest.as_object_mut().unwrap().remove("sha256");
        write_manifest(&older, &manifest);
        let report = run_verify(older).await.unwrap();
        assert!(report.contains("2 files found as listed"), "{report}");
        assert!(report.contains("records no checksums"), "{report}");

        // Bản 0.9 làm bằng `backup --all`: nói rõ database riêng của khách trong đó chưa được kiểm.
        let with_placements = copy_backup(&scratch, &backup, "placements");
        let mut manifest = manifest_of(&with_placements);
        manifest["placements"] = json!(["eu-1"]);
        write_manifest(&with_placements, &manifest);
        let report = run_verify(with_placements).await.unwrap();
        assert!(report.contains("were NOT checked (`eu-1`)"), "{report}");

        // Thiếu `database.sqlite`, hay không phải bản backup.
        let gone = copy_backup(&scratch, &backup, "gone");
        std::fs::remove_file(gone.join("database.sqlite")).unwrap();
        let refused = run_verify(gone).await.unwrap_err();
        assert!(refused.contains("cannot read database.sqlite of the backup"), "{refused}");
        let refused = run_verify(scratch.0.join("files-a")).await.unwrap_err();
        assert!(refused.contains("is not a backup made by `autoxide backup`"), "{refused}");
    })
    .await
    .unwrap();
}

/// Bản backup hỏng mà vẫn đủ số file: tên file kho không nhận, file bị cắt ngắn (tổng byte lệch `file_bytes`),
/// database thiếu dòng (lệch `rows` của manifest) — từ chối khi đích còn nguyên. Không
/// bao giờ báo "Restored" với dữ liệu hỏng.
#[tokio::test]
async fn ban_backup_hong_bi_tu_choi_khong_bao_restored() {
    TestDatabase::run(async |test| {
        let scratch = Scratch::new();
        let source = format!("sqlite://{}?mode=rwc", scratch.0.join("source.sqlite").display());
        seed(&source, &scratch.0.join("files-a")).await;
        let backup = scratch.0.join("backup");
        run_backup(settings(&source, &scratch.0.join("files-a")), backup.clone()).await.unwrap();
        let copy_of = |name: &str| {
            let copy = scratch.0.join(name);
            for file in [MANIFEST, "database.sqlite"] {
                std::fs::create_dir_all(&copy).unwrap();
                std::fs::copy(backup.join(file), copy.join(file)).unwrap();
            }
            copy_tree(&backup.join(FILES_DIR), &copy.join(FILES_DIR));
            copy
        };
        let target_is_empty = async || {
            let target = settings(test.url(), &scratch.0.join("files-t"));
            let database = Database::connect(&target.config.database).await.unwrap();
            let states = target.modules.migrator().unwrap().status(&database).await.unwrap();
            database.close().await.unwrap();
            states.iter().all(|state| !state.applied)
        };
        let restore = async |directory: PathBuf| {
            run_restore(settings(test.url(), &scratch.0.join("files-t")), directory)
                .await
                .unwrap_err()
        };

        // Tên file mà kho không nhận làm khoá (cùng số file: thay tên một file).
        let renamed = copy_of("renamed");
        std::fs::rename(renamed.join("files/files/a"), renamed.join("files/files/a b")).unwrap();
        let refused = restore(renamed).await;
        assert!(refused.contains("has no file or directory with that name"), "{refused}");
        assert!(target_is_empty().await, "refused before touching the target");

        // File bị cắt ngắn: cùng số file, khác tổng byte.
        let cut = copy_of("cut");
        std::fs::write(cut.join("files/files/a"), "f").unwrap();
        let refused = restore(cut).await;
        assert!(refused.contains("bytes of files"), "{refused}");
        assert!(target_is_empty().await, "refused before touching the target");

        // Database thiếu dòng: xoá một dòng của bảng có dữ liệu. Bản backup ghi mã băm thì lệch SHA-256 báo trước (bài
        // `verify`); ở đây bỏ mã băm như bản backup làm trước khi có, để thử lần kiểm số dòng.
        let short = copy_of("short");
        forget_checksums(&short);
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(short.join(MANIFEST)).unwrap()).unwrap();
        let table = manifest["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|table| table["rows"].as_u64().unwrap_or_default() > 0)
            .unwrap()["table"]
            .as_str()
            .unwrap()
            .to_owned();
        let short_url = format!("sqlite://{}?mode=rw", short.join("database.sqlite").display());
        sql(
            &short_url,
            &[format!("DELETE FROM {table} WHERE rowid = (SELECT MIN(rowid) FROM {table})")
                .as_str()],
        )
        .await;
        // Kiểm trên bản sao, trước khi chạm đích.
        let failed = restore(short).await;
        assert!(failed.contains(&format!("rows in `{table}`")), "{failed}");
        assert!(failed.contains("incomplete or damaged"), "{failed}");
        assert!(target_is_empty().await, "refused before touching the target");
    })
    .await
    .unwrap();
}
