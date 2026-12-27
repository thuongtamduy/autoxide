//! Kết quả quét virus khi tách / gộp: một bên biết nhiễm thì mọi bản bị chặn, chứng cứ chờ quét theo file vừa sang, và lượt dọn không động
//! vào khách đang dời.

use autoxide_kernel::time::Duration;

use super::held::{evidence, merge_into_north, split_apart};
use super::*;

/// Khách `tenant`: mọi dòng của `table` mang kết quả quét `infected`.
async fn mark_infected(tenant: &TenantContext, table: &str) {
    let update = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("scan_status"), "infected")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    tenant.database().write().execute(&update).await.unwrap();
}

/// File gốc của khách `tenant` bị xoá hẳn, chỉ còn bản giữ.
async fn lose_files(tenant: &TenantContext) {
    for table in ["files_attachments", "files_file"] {
        let delete = Query::delete()
            .from_table(Alias::new(table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .to_owned();
        tenant.database().write().execute(&delete).await.unwrap();
    }
}

/// Một bên đã biết file nhiễm virus: gộp xong thì mọi bản giữ của file đó bị chặn, dù bên nào biết, dù file gốc còn hay mất, và cả khi hai
/// bên có cùng một dòng chứng cứ (hồ sơ dùng chung, chép lúc tách).
#[tokio::test]
async fn a_virus_known_on_one_side_closes_every_copy_after_a_merge() {
    // Bên nào biết, và bên nào còn file gốc.
    for (at_branch, a_has_file, branch_has_file) in [
        (true, false, false),
        (true, false, true),
        (true, true, false),
        (false, false, false),
        (false, false, true),
    ] {
        TestDatabase::run(async |test| {
            let site = Site::new(test).await;
            let a = site.tenant("a").await;
            let topic = Uuid::now_v7();
            let root = a.id().as_uuid();
            let row =
                vec![("tenant_id", root.into()), ("id", topic.into()), ("org_id", root.into())];
            one_row::insert(a.database(), "blog_topic", row).await;
            let point = Query::update()
                .table(Alias::new("blog_post"))
                .value(Alias::new("topic_id"), topic)
                .and_where(Expr::col(Alias::new("tenant_id")).eq(root))
                .to_owned();
            a.database().write().execute(&point).await.unwrap();
            let topic = RecordKey::new("blog.topic", topic).unwrap();
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            let cases = [&site.staying, &site.going, &topic];
            for case in cases {
                let files = site.blog.files();
                let which = Which::Only(&[file]);
                files
                    .hold_evidence(&a, Actor::system(), &site.staying, which, case, None)
                    .await
                    .unwrap();
            }
            site.split().await;
            let north = site.tenant("a-north").await;
            // File gốc còn lại thì chưa ai báo nhiễm, trừ khi chính bên biết còn giữ nó.
            if !a_has_file {
                lose_files(&a).await;
            }
            if !branch_has_file {
                lose_files(&north).await;
            } else if at_branch {
                mark_infected(&north, "files_file").await;
            }
            mark_infected(if at_branch { &north } else { &a }, "files_evidence").await;
            let clean = if at_branch { ("a", &site.staying) } else { ("a-north", &site.going) };
            assert_eq!(evidence(&site, clean.0, clean.1, file).await, Ok("proof".to_owned()));
            site.merge().await;
            for case in cases {
                let opened = evidence(&site, "a", case, file).await;
                let context = format!("{case}, {at_branch}, {a_has_file}, {branch_has_file}");
                assert_eq!(opened, Err("files.infected".to_owned()), "{context}");
            }
            if a_has_file || branch_has_file {
                let content = site.app.get(&format!("/api/v1/files/{file}/content"));
                let answer = site.send(content).await;
                assert_eq!(answer.json()["code"], "files.infected", "{at_branch}");
            }
        })
        .await
        .unwrap();
    }
}

/// Khách nhận chỉ còn bản giữ của file, đã biết nhiễm; nhánh còn file, đang công khai, và không giữ chứng cứ nào: file sang thì bị cách
/// ly. Lý do và lúc quét của nó là của một lần quét sạch hay hỏng, nên không thành lý do cách ly.
#[tokio::test]
async fn a_virus_known_only_by_evidence_closes_the_file_that_comes() {
    for (status, reason) in [("clean", None), ("scan_failed", Some("the scanner refused it"))] {
        TestDatabase::run(async |test| {
            let site = Site::new(test).await;
            let a = site.tenant("a").await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            let other = site.file("other", &[&site.going]).await;
            for id in [file, other] {
                site.publish(id).await;
            }
            let (files, which) = (site.blog.files(), Which::Only(&[file]));
            let case = &site.staying;
            files.hold_evidence(&a, Actor::system(), case, which, case, None).await.unwrap();
            site.split().await;
            assert!(site.public_at("a-north", file).await);
            let north = site.tenant("a-north").await;
            let row = Query::update()
                .table(Alias::new("files_file"))
                .value(Alias::new("scan_status"), status)
                .value(Alias::new("scan_threat"), reason)
                .value(Alias::new("scanned_at"), Timestamp::now())
                .and_where(Expr::col(Alias::new("id")).eq(file))
                .to_owned();
            north.database().write().execute(&row).await.unwrap();
            lose_files(&a).await;
            mark_infected(&a, "files_evidence").await;
            site.merge().await;
            assert_eq!(evidence(&site, "a", case, file).await, Err("files.infected".to_owned()));
            assert!(!site.public_at("a", file).await && site.public_at("a", other).await);
            for (id, code) in [(file, json!("files.infected")), (other, Value::Null)] {
                let answer = site.send(site.app.get(&format!("/api/v1/files/{id}/content"))).await;
                let found = if answer.status_code() == 200 {
                    Value::Null
                } else {
                    answer.json()["code"].clone()
                };
                assert_eq!(found, code);
            }
            let shown = site.send(site.app.get(&format!("/api/v1/files/{file}"))).await;
            let shown = &shown.json()["data"];
            let threat = "found in a copy of this file held as evidence";
            assert_eq!(
                (&shown["scan_threat"], &shown["scanned_at"]),
                (&json!(threat), &Value::Null)
            );
        })
        .await
        .unwrap();
    }
}

/// Khách nhận giữ chứng cứ còn chờ quét riêng (file gốc ở khách kia); file sang thì chứng cứ mang kết quả của file, không chờ mãi một
/// lượt quét sẽ bỏ qua nó. File còn chờ quét thì chứng cứ chờ cùng.
#[tokio::test]
async fn waiting_evidence_follows_the_file_that_comes() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (a, case) = (site.tenant("a").await, &site.going);
        let mut proofs = Vec::new();
        for (status, answer) in [
            ("clean", Ok("clean".to_owned())),
            ("scan_failed", Err("files.scan_failed".to_owned())),
            ("infected", Err("files.infected".to_owned())),
            ("pending_scan", Err("files.scan_pending".to_owned())),
        ] {
            let file = site.file(status, &[&site.staying]).await;
            let (files, which) = (site.blog.files(), Which::Only(&[file]));
            let held = files.hold_evidence(&a, Actor::system(), &site.staying, which, case, None);
            assert_eq!(held.await.unwrap().held, [file]);
            proofs.push((file, status, answer));
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        let waiting = Query::update()
            .table(Alias::new("files_evidence"))
            .value(Alias::new("scan_status"), "pending_scan")
            .and_where(Expr::col(Alias::new("tenant_id")).eq(north.id().as_uuid()))
            .to_owned();
        north.database().write().execute(&waiting).await.unwrap();
        for (file, status, _) in &proofs {
            let row = Query::update()
                .table(Alias::new("files_file"))
                .value(Alias::new("scan_status"), *status)
                .and_where(Expr::col(Alias::new("id")).eq(*file))
                .to_owned();
            a.database().write().execute(&row).await.unwrap();
            let opened = evidence(&site, "a-north", case, *file).await;
            assert_eq!(opened, Err("files.scan_pending".to_owned()), "{status}, before");
        }
        merge_into_north(&site).await;
        for (file, status, answer) in proofs {
            assert_eq!(evidence(&site, "a-north", case, file).await, answer, "{status}");
        }
    })
    .await
    .unwrap();
}

/// Lượt dọn mỗi giờ chạy lúc khách đang được tách: không xoá chứng cứ quá hạn, không đánh dấu file chờ quét quá lâu, không xếp job quét
/// chứng cứ, không xoá lượt tải lên đã xong từ lâu, vì dòng thêm hay bớt làm số dòng hai bên lệch nhau. Xong lượt tách thì mọi việc được làm.
#[tokio::test]
async fn the_sweeps_leave_a_tenant_being_split_alone() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (a, case) = (site.tenant("a").await, &site.staying);
        let (stuck, lone) = (site.file("stuck", &[case]).await, site.file("lone", &[case]).await);
        let files = site.blog.files();
        let until = Some(Timestamp::now() + Duration::from_hours(3));
        for (file, until) in [(stuck, until), (lone, None)] {
            let which = Which::Only(&[file]);
            files.hold_evidence(&a, Actor::system(), case, which, case, until).await.unwrap();
        }
        // File chờ quét từ rất lâu (mã lần quét nhỏ nhất), và chứng cứ chờ quét mà file gốc đã mất.
        let old = Query::update()
            .table(Alias::new("files_file"))
            .value(Alias::new("scan_status"), "pending_scan")
            .value(Alias::new("scan_id"), Uuid::from_u128(1))
            .and_where(Expr::col(Alias::new("id")).eq(stuck))
            .to_owned();
        let waiting = Query::update()
            .table(Alias::new("files_evidence"))
            .value(Alias::new("scan_status"), "pending_scan")
            .value(Alias::new("created_at"), Timestamp::now() - Duration::from_hours(48))
            .and_where(Expr::col(Alias::new("file_id")).eq(lone))
            .to_owned();
        let ended = Query::update()
            .table(Alias::new("files_uploads"))
            .value(Alias::new("expires_at"), Timestamp::now() - Duration::from_hours(24 * 30))
            .to_owned();
        for update in [old, waiting, ended] {
            a.database().write().execute(&update).await.unwrap();
        }
        for (table, column) in [("files_attachments", "file_id"), ("files_file", "id")] {
            let lost = Query::delete()
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new(column)).eq(lone))
                .to_owned();
            a.database().write().execute(&lost).await.unwrap();
        }
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        let run = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        settle(&site.app).await;
        while service.step(run.id, "first").await.unwrap().state != "verified" {}

        // Trạng thái của file, chứng cứ còn lại, số job quét, số lượt tải lên của khách nguồn.
        let seen = async || {
            let (database, root) = (a.database(), a.id().as_uuid());
            let status = one_row::values::<String>(database, "files_file", "scan_status", root);
            let mut held =
                one_row::values::<Uuid>(database, "files_evidence", "file_id", root).await;
            held.sort();
            let jobs = one_row::values::<String>(database, "files_jobs", "kind", root).await;
            let scans = jobs.iter().filter(|kind| *kind == "files.scan_file").count();
            let uploads = one_row::values::<Uuid>(database, "files_uploads", "id", root).await;
            (status.await, held, scans, uploads.len())
        };
        let before = seen().await;
        let mut both = vec![stuck, lone];
        both.sort();
        assert_eq!(before, (vec!["pending_scan".to_owned()], both, 0, 2));
        test.clock().advance(Duration::from_hours(5));
        settle(&site.app).await;
        assert_eq!(seen().await, before);

        assert_eq!(service.run(run.id, "first").await.unwrap().state, "done");
        site.app.registry().invalidate(a.id());
        test.clock().advance(Duration::from_hours(2));
        settle(&site.app).await;
        assert_eq!(seen().await, (vec!["scan_failed".to_owned()], vec![lone], 1, 0));
    })
    .await
    .unwrap();
}
