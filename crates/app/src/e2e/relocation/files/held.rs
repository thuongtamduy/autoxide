//! File phải giữ, file chỉ mượn và chứng cứ khi tách / gộp: dấu đi cùng bản ghi, người tải lên không mất file vì bản ghi của
//! nhánh đã mượn nó, chứng cứ (dòng và nội dung) đi cùng hồ sơ mà không kéo theo hay làm mất file gốc.

use autoxide_files::api::NewFile;
use autoxide_kernel::time::Duration;

use super::*;

/// Người viết bài, không có quyền gì ở `files`: gắn được file đang công khai, chỉ là mượn.
async fn borrow(site: &Site, id: Uuid, record: &RecordKey) {
    let tenant = site.tenant("a").await;
    let writer = Principal::new(Uuid::now_v7(), []).in_tenant(tenant.id());
    site.attachments().attach(&tenant, &writer, record, id).await.unwrap();
}

async fn evidence(site: &Site, slug: &str, case: &RecordKey, id: Uuid) -> Result<String, String> {
    let tenant = site.tenant(slug).await;
    match site.blog.files().open_evidence(&tenant, case, id).await {
        Ok(opened) => {
            let content: Vec<_> = opened.content.try_collect().await.unwrap();
            Ok(String::from_utf8(content.concat()).unwrap())
        }
        Err(error) => Err(error.code().to_owned()),
    }
}

/// Mã lỗi khi khách `slug` đưa file vào thùng rác; `None`: đã đưa được.
async fn delete(site: &Site, slug: &str, id: Uuid) -> Option<String> {
    let request = site.app.delete(&format!("/api/v1/files/{id}"));
    let answer = request.token("owner").header("autoxide-tenant", slug).send().await.unwrap();
    (answer.status_code() != 204).then(|| answer.json()["code"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn kept_borrowed_and_evidence_files_go_the_right_way() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let a = site.tenant("a").await;
        let files = site.blog.files();
        let actor = Actor::system();
        let kept = site.file("kept", &[going, staying]).await;
        for record in [going, staying] {
            let only = [kept];
            files.keep(&a, actor, record, Which::Only(&only)).await.unwrap();
        }
        // Của người tải lên, chỉ bài của nhánh mượn: khách nguồn không mất nó.
        let lent = site.file("lent", &[]).await;
        let address = site.publish(lent).await;
        borrow(&site, lent, going).await;
        // Chứng cứ cho hồ sơ của nhánh, lấy từ file của bài ở lại; và ngược lại, từ file rời đi cho hồ sơ ở lại.
        let seen = site.file("seen", &[staying]).await;
        let taken = site.file("taken", &[going]).await;
        files.hold_evidence(&a, actor, staying, Which::Only(&[seen]), going, None).await.unwrap();
        files.hold_evidence(&a, actor, going, Which::Only(&[taken]), staying, None).await.unwrap();

        site.split().await;
        assert_eq!(site.held("a-north", going).await, contents(&["kept", "lent", "taken"]));
        assert_eq!(site.held("a", staying).await, contents(&["kept", "seen"]));
        for slug in ["a", "a-north"] {
            assert!(site.public_at(slug, lent).await, "{slug}");
        }
        assert_eq!(site.open(&address).await, Ok("lent".to_owned()));
        let own = site.send(site.app.get(&format!("/api/v1/files/{lent}/content"))).await;
        assert_eq!(own.text(), "lent");
        assert_eq!(evidence(&site, "a-north", going, seen).await, Ok("seen".to_owned()));
        assert_eq!(evidence(&site, "a", staying, taken).await, Ok("taken".to_owned()));
        let gone = Err("files.file_not_found".to_owned());
        assert_eq!(evidence(&site, "a", going, seen).await, gone);
        assert_eq!(evidence(&site, "a-north", staying, taken).await, gone);
        // Mỗi bên còn dấu của bản ghi mình.
        assert_eq!(delete(&site, "a", kept).await.as_deref(), Some("files.file_kept"));
        let north = site.tenant("a-north").await;
        let again = files.keep(&north, actor, going, Which::Only(&[kept, lent])).await.unwrap();
        // Ở khách mới, `lent` không còn người tải lên: nó là của bài, giữ được.
        assert_eq!(again.kept, BTreeSet::from([kept, lent]).into_iter().collect::<Vec<_>>());

        // Gộp lại: khách nguồn đã bỏ dấu của mình, dấu của khách bị gộp còn hiệu lực; chứng cứ về cùng hồ sơ.
        files.unkeep(&a, actor, staying, Which::All).await.unwrap();
        site.merge().await;
        assert_eq!(delete(&site, "a", kept).await.as_deref(), Some("files.file_kept"));
        assert_eq!(evidence(&site, "a", going, seen).await, Ok("seen".to_owned()));
        assert_eq!(evidence(&site, "a", staying, taken).await, Ok("taken".to_owned()));
        assert_eq!(site.held("a", going).await, contents(&["kept", "lent", "taken"]));
        // `lent` lại chỉ là mượn, dù bài đã đánh dấu giữ nó ở khách mới: người tải lên rút lại và xoá được.
        let request = site.app.delete(&format!("/api/v1/files/{lent}/public"));
        assert_eq!(site.send(request).await.status_code(), 204);
        assert_eq!(site.held("a", going).await, contents(&["kept", "taken"]));
        assert_eq!(delete(&site, "a", lent).await, None);
    })
    .await
    .unwrap();
}

/// Người tải lên rút file lại: trước lượt tách thì bản riêng tư không thành của bài ở khách mới; trong lúc tách thì lượt gộp
/// không lôi file ra khỏi thùng rác. Lệnh ẩn đích danh đi cùng nhánh không để lại file kẹt ở khách nguồn.
#[tokio::test]
async fn a_borrowed_file_its_uploader_took_back_stays_theirs() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, a) = (&site.going, site.tenant("a").await);
        let (before, during) = (site.file("before", &[]).await, site.file("during", &[]).await);
        let ordered = site.file("ordered", &[]).await;
        for id in [before, during, ordered] {
            site.publish(id).await;
            borrow(&site, id, going).await;
        }
        let only = [ordered];
        let files = site.blog.files();
        files.hide(&a, Actor::system(), going, Which::Only(&only)).await.unwrap();
        let request = site.app.delete(&format!("/api/v1/files/{before}/public"));
        assert_eq!(site.send(request).await.status_code(), 204);

        site.split().await;
        assert_eq!(site.held("a-north", going).await, contents(&["during", "ordered"]));
        // Bản chép của file đã rút lại: không ai ở khách mới đọc được, kể cả giữ làm chứng cứ.
        let north = site.tenant("a-north").await;
        let boss = Principal::with_all_permissions(Uuid::now_v7()).in_tenant(north.id());
        let library = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
        assert!(library.find(&north, &boss, before).await.is_err());
        let only = [before];
        let held =
            files.hold_evidence(&north, Actor::system(), going, Which::Only(&only), going, None);
        assert_eq!(held.await.unwrap().not_held, [before]);
        // Ở khách nguồn: lệnh ẩn đã đi, file thôi công khai hẳn nhưng người tải lên công khai lại được.
        assert!(!site.public_at("a", ordered).await);
        site.publish(ordered).await;

        assert_eq!(delete(&site, "a", during).await, None);
        site.merge().await;
        assert_eq!(site.held("a", going).await, contents(&[]));
        let request = site.app.get(&format!("/api/v1/files/{during}"));
        assert_eq!(site.send(request).await.status_code(), 404);
        assert_eq!(delete(&site, "a", before).await, None);
    })
    .await
    .unwrap();
}

/// Gộp khách cũ vào khách mới ngay sau khi tách: bản chép lượt tách tự bỏ vào thùng rác không thắng bản của người tải lên.
/// File còn sống (có hay không có bản ghi giữ) vẫn là của họ, đúng tên; file họ đã xoá thì nằm trong thùng rác với tên thật.
#[tokio::test]
async fn a_withdrawn_copy_gives_way_to_the_uploaders_file() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let loose = site.file("loose", &[]).await;
        let used = site.file("used", &[&site.staying]).await;
        let binned = site.file("binned", &[]).await;
        for id in [loose, used, binned] {
            site.publish(id).await;
            borrow(&site, id, &site.going).await;
            let request = site.app.delete(&format!("/api/v1/files/{id}/public"));
            assert_eq!(site.send(request).await.status_code(), 204);
        }
        settle(&site.app).await;
        let service = site.app.api::<TenantRelocations>().unwrap();
        let apart = site.splitting().keep_parent(false);
        quiet(&site.app, &["a"]).await;
        let started = service.start(Actor::system(), &apart, None, false).await.unwrap();
        settle(&site.app).await;
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        assert_eq!(delete(&site, "a", binned).await, None);
        settle(&site.app).await;

        let root = site.tenant("a").await.id();
        quiet_merge(&site.app, "a", "a-north", OrgId::from_uuid(site.north)).await;
        site.app.registry().invalidate(root);
        let north = site.tenant("a-north").await;
        // Người tải lên, chỉ có `files.upload`: thấy file của chính mình, không thấy của ai khác.
        let uploader = Principal::new(OWNER, ["files.upload".to_owned()]).in_tenant(north.id());
        let library = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
        let name = async |id: Uuid| library.find(&north, &uploader, id).await.map(|file| file.name);
        assert_eq!(name(loose).await.unwrap(), "loose.txt");
        assert_eq!(name(used).await.unwrap(), "used.txt");
        assert!(name(binned).await.is_err());
        assert_eq!(site.held("a-north", &site.staying).await, contents(&["used"]));
        assert_eq!(site.held("a-north", &site.going).await, contents(&[]));
        for id in [loose, used, binned] {
            assert!(!site.public_at("a-north", id).await);
        }
        let names: Vec<Option<String>> =
            one_row::values(north.database(), "files_file", "name", north.id().as_uuid()).await;
        assert!(names.contains(&Some("binned.txt".to_owned())), "{names:?}");
        assert!(!names.contains(&Some("withdrawn".to_owned())), "{names:?}");
    })
    .await
    .unwrap();
}

/// Giao lại các event đang chờ của database vào lúc `at`.
async fn redeliver(tenant: &TenantContext, at: Timestamp) {
    let update = Query::update()
        .table(Alias::new("kernel_event_deliveries"))
        .value(Alias::new("next_attempt_at"), at)
        .and_where(Expr::col(Alias::new("delivered_at")).is_null())
        .to_owned();
    tenant.database().write().execute(&update).await.unwrap();
}

/// Khách nhận còn đang xoá dữ liệu của một tài khoản vừa xoá (nơi lưu hỏng giữa chừng): lượt gộp không bắt đầu, các khách phục vụ lại.
/// Gộp lúc đó thì việc xoá áp lên dữ liệu vừa sang: bài của nhánh mất bản chép nó được giao. Xoá xong thì gộp được, bài còn file.
#[tokio::test]
async fn a_merge_waits_until_the_receiving_tenant_has_erased_an_account() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let lan = super::super::access::account(&site.app, "a", "lan").await;
        let a = site.tenant("a").await;
        let boss = Principal::with_all_permissions(OWNER).in_tenant(a.id());
        let mut stored = Vec::new();
        for name in ["lent", "loose"] {
            let new = NewFile::new(name, "l.txt", "text/plain", name.to_owned()).uploaded_by(lan);
            let files = site.blog.files();
            let file = files.store(&a, Actor::system(), &site.staying, new).await.unwrap();
            stored.push(file.id);
        }
        let (lent, loose) = (stored[0], stored[1]);
        site.publish(lent).await;
        borrow(&site, lent, &site.going).await;
        for id in [lent, loose] {
            site.attachments().detach(&a, &boss, &site.staying, id).await.unwrap();
        }
        site.split().await;
        assert_eq!(site.held("a-north", &site.going).await, contents(&["lent"]));

        // Ở chỗ nội dung là một thư mục: nơi lưu không xoá được nó.
        let root = a.id().as_uuid();
        let folder = format!("files/tenants/{root}/files/{loose}");
        let blocked = site.dir.join(folder);
        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir(&blocked).unwrap();
        let request = site.app.delete(&format!("/api/v1/auth/users/{lan}"));
        assert_eq!(site.send(request).await.status_code(), 204);
        settle(&site.app).await;
        std::fs::remove_dir(&blocked).unwrap();
        redeliver(&a, Timestamp::now() + Duration::from_hours(1)).await;
        let merging = async || site.app.merge_tenant("a-north", "a", OrgId::from_uuid(root)).await;
        let refused = merging().await.map(drop).unwrap_err().to_string();
        assert!(refused.contains("tenancy.relocation_drain_timeout"), "{refused}");
        assert_eq!(site.held("a-north", &site.going).await, contents(&["lent"]));

        redeliver(&a, Timestamp::now()).await;
        settle(&site.app).await;
        assert!(!site.stored(root).await.iter().any(|key| key.contains(&loose.to_string())));
        site.merge().await;
        assert_eq!(site.held("a", &site.going).await, contents(&["lent"]));
    })
    .await
    .unwrap();
}

/// Tách hai lần: ảnh bài mượn thành của bài ở khách mới, nên lần sau nó đi hẳn cùng bài và địa chỉ khách ở giữa cấp vẫn mở.
#[tokio::test]
async fn a_borrowed_file_moves_on_with_its_record() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let unit = unit(&site.app, site.north, "Shop").await;
        let small = post(&site.tenant("a").await, unit).await;
        let file = site.file("lent", &[]).await;
        let first = site.publish(file).await;
        borrow(&site, file, &small).await;
        site.split().await;
        let library = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
        let north = site.tenant("a-north").await;
        let second = library.public_files(&north, &[file]).await.unwrap()[&file].url.clone();
        site.split_off("a-north", unit, "a-shop", "third").await;
        assert_eq!(site.held("a-shop", &small).await, contents(&["lent"]));
        assert!(!site.public_at("a-north", file).await);
        for address in [first, second] {
            assert_eq!(site.open(&address).await, Ok("lent".to_owned()));
        }
        assert!(site.public_at("a", file).await && site.public_at("a-shop", file).await);
    })
    .await
    .unwrap();
}

/// Ở khách mới, người xem được bản chép gắn lại và giữ nó: có hiệu lực ở đó, nhưng không thành quyền trên file gốc. Gộp về thì
/// người tải lên vẫn rút lại, xoá được; ai xem được file gốc gắn lại ở đó thì mới là gắn thật.
#[tokio::test]
async fn attaching_the_copy_again_gives_no_right_on_the_original() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let going = &site.going;
        let (lent, again) = (site.file("lent", &[]).await, site.file("again", &[]).await);
        for id in [lent, again] {
            site.publish(id).await;
            borrow(&site, id, going).await;
        }
        site.split().await;
        for id in [lent, again] {
            site.attach("a-north", id, &[going]).await;
        }
        let north = site.tenant("a-north").await;
        let files = site.blog.files();
        let kept = files.keep(&north, Actor::system(), going, Which::All).await.unwrap();
        assert_eq!(kept.kept.len(), 2);

        site.merge().await;
        let a = site.tenant("a").await;
        let kept = files.keep(&a, Actor::system(), going, Which::All).await.unwrap();
        assert_eq!((kept.kept.len(), kept.borrowed.len()), (0, 2));
        let request = site.app.delete(&format!("/api/v1/files/{lent}/public"));
        assert_eq!(site.send(request).await.status_code(), 204);
        assert_eq!(site.held("a", going).await, contents(&["again"]));
        assert_eq!(delete(&site, "a", lent).await, None);

        site.attach("a", again, &[going]).await;
        let kept = files.keep(&a, Actor::system(), going, Which::Only(&[again])).await.unwrap();
        assert_eq!(kept.kept, [again]);
        assert_eq!(delete(&site, "a", again).await.as_deref(), Some("files.file_kept"));
    })
    .await
    .unwrap();
}

/// Tách `North` thành khách đứng riêng: gộp chiều nào cũng được.
async fn split_apart(site: &Site) {
    settle(&site.app).await;
    let service = site.app.api::<TenantRelocations>().unwrap();
    let apart = site.splitting().keep_parent(false);
    quiet(&site.app, &["a"]).await;
    let started = service.start(Actor::system(), &apart, None, false).await.unwrap();
    settle(&site.app).await;
    assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
}

/// Gộp khách cũ `a` vào khách mới `a-north`; trả khách nhận.
async fn merge_into_north(site: &Site) -> TenantContext {
    settle(&site.app).await;
    let root = site.tenant("a").await.id();
    quiet_merge(&site.app, "a", "a-north", OrgId::from_uuid(site.north)).await;
    site.app.registry().invalidate(root);
    site.tenant("a-north").await
}

/// Tên file `id` mà người tải lên (chỉ có `files.upload`) thấy ở khách `tenant`; `None`: không thấy.
async fn seen_by_uploader(site: &Site, tenant: &TenantContext, id: Uuid) -> Option<String> {
    let uploader = Principal::new(OWNER, ["files.upload".to_owned()]).in_tenant(tenant.id());
    let library = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
    library.find(tenant, &uploader, id).await.ok().map(|file| file.name)
}

/// Gộp khách cũ vào khách mới: bản chép ở khách mới không chủ vì đã giao cho bản ghi thì về lại với người tải lên. Bản ghi
/// của khách mới vẫn dùng được ảnh, kể cả khi ở đó nó đã thôi công khai; nó lại chỉ là mượn, nên người tải lên xoá được.
#[tokio::test]
async fn a_handed_copy_goes_back_to_its_uploader() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let open = site.file("open", &[]).await;
        let closed = site.file("closed", &[]).await;
        let both = site.file("both", &[going, staying]).await;
        let veiled = site.file("veiled", &[]).await;
        for id in [open, closed, veiled] {
            site.publish(id).await;
            borrow(&site, id, going).await;
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        // Người quản lý ở khách mới thôi công khai một ảnh: bài ở đó vẫn đọc được, vì được giao bản chép.
        set_time(&north, closed, "published_at", None).await;
        let files = site.blog.files();
        files.keep(&north, Actor::system(), going, Which::Only(&[open, closed])).await.unwrap();
        files.hide(&north, Actor::system(), going, Which::Only(&[veiled])).await.unwrap();

        let north = merge_into_north(&site).await;
        for (id, name) in
            [(open, "open.txt"), (closed, "closed.txt"), (both, "both.txt"), (veiled, "veiled.txt")]
        {
            assert_eq!(seen_by_uploader(&site, &north, id).await.as_deref(), Some(name));
        }
        let everything = contents(&["both", "closed", "open", "veiled"]);
        assert_eq!(site.held("a-north", going).await, everything);
        assert_eq!(site.held("a-north", staying).await, contents(&["both"]));
        // Lệnh ẩn đặt ở khách mới còn hiệu lực; gộp không mở gì, bản ghi thôi ẩn thì ảnh hiện lại.
        assert!(site.public_at("a-north", open).await);
        assert!(
            !site.public_at("a-north", closed).await && !site.public_at("a-north", veiled).await
        );
        files.show(&north, Actor::system(), going, Which::All).await.unwrap();
        assert!(site.public_at("a-north", veiled).await);
        assert_eq!(site.held("a-north", going).await, everything);
        // Dấu "phải giữ" đặt trên bản chép không còn chặn người tải lên; bài lại chỉ mượn ảnh.
        let kept: Vec<Option<bool>> =
            one_row::values(north.database(), "files_attachments", "kept", north.id().as_uuid())
                .await;
        assert!(kept.iter().all(Option::is_none), "{kept:?}");
        let only = [open, closed, veiled];
        let again = files.keep(&north, Actor::system(), going, Which::Only(&only)).await.unwrap();
        assert_eq!((again.kept, again.borrowed.len()), (vec![], 3));
        // Người tải lên gắn thật file của mình thì bài giữ được nó.
        site.attach("a-north", closed, &[going]).await;
        let again =
            files.keep(&north, Actor::system(), going, Which::Only(&[closed])).await.unwrap();
        assert_eq!(again.kept, [closed]);
    })
    .await
    .unwrap();
}

/// Bản ghi được giao bản chép bị xoá ở khách mới trước khi gộp, nên bản chép nằm trong thùng rác: file gốc của người tải lên
/// không theo nó. Lượt dọn thùng rác sau đó không đụng tới file; file họ đã tự xoá thì giữ đúng lúc họ xoá.
#[tokio::test]
async fn a_copy_binned_with_its_record_gives_way_to_the_uploaders_file() {
    TestDatabase::run(async |test| {
        test.clock().set(Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap());
        let day = autoxide_kernel::time::Duration::from_hours(24);
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let alone = site.file("alone", &[]).await;
        let used = site.file("used", &[staying]).await;
        let binned = site.file("binned", &[]).await;
        for id in [alone, used, binned] {
            site.publish(id).await;
            borrow(&site, id, going).await;
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        let files = site.blog.files();
        files.withdraw(&north, Actor::system(), going, Which::All).await.unwrap();
        for id in [alone, used, binned] {
            assert!(site.binned_at("a-north", id).await.is_some(), "{id}");
        }
        test.clock().advance(day);
        assert_eq!(delete(&site, "a", binned).await, None);
        let theirs = site.binned_at("a", binned).await;
        assert!(theirs.is_some());

        let north = merge_into_north(&site).await;
        assert_eq!(seen_by_uploader(&site, &north, alone).await.as_deref(), Some("alone.txt"));
        assert_eq!(seen_by_uploader(&site, &north, used).await.as_deref(), Some("used.txt"));
        assert_eq!(seen_by_uploader(&site, &north, binned).await, None);
        assert_eq!(site.binned_at("a-north", binned).await, theirs);
        for id in [alone, used] {
            assert_eq!(site.binned_at("a-north", id).await, None);
            assert!(!site.public_at("a-north", id).await);
        }
        // Lượt dọn thùng rác chạy thật, quá hạn giữ: nội dung file gốc còn, file họ đã xoá thì hết.
        for days in [31, 1, 1] {
            test.clock().advance(autoxide_kernel::time::Duration::from_hours(24 * days));
            settle(&site.app).await;
        }
        assert_eq!(site.held("a-north", staying).await, contents(&["used"]));
        assert_eq!(seen_by_uploader(&site, &north, alone).await.as_deref(), Some("alone.txt"));
        let stored = site.stored(site.north).await;
        assert!(stored.contains(&format!("files/{alone}")), "{stored:?}");
        assert!(!stored.contains(&format!("files/{binned}")), "{stored:?}");
    })
    .await
    .unwrap();
}

/// Bản chép còn sống về lại với người tải lên: bản ghi mượn đang ẩn không giữ lại ảnh vẫn mở ở khách cũ; ảnh người tải lên đã
/// bỏ ở khách cũ thì bài của khách mới vẫn dùng được; bản ghi hai khách cùng có, đã gắn thật ở khách cũ, thì giữ được file.
#[tokio::test]
async fn what_a_handed_copy_keeps_when_its_uploader_is_back() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, a) = (&site.going, site.tenant("a").await);
        let hiding = post(&a, site.north).await;
        let root = a.id().as_uuid();
        let topic = Uuid::now_v7();
        let row = vec![("tenant_id", root.into()), ("id", topic.into()), ("org_id", root.into())];
        one_row::insert(a.database(), "blog_topic", row).await;
        let about = vec![
            ("tenant_id", root.into()),
            ("id", Uuid::now_v7().into()),
            ("org_id", site.north.into()),
            ("topic_id", topic.into()),
        ];
        one_row::insert(a.database(), "blog_post", about).await;
        let topic = RecordKey::new("blog.topic", topic).unwrap();
        let covered = site.file("covered", &[]).await;
        let dropped = site.file("dropped", &[]).await;
        let shared = site.file("shared", &[]).await;
        for (id, record) in [(covered, &hiding), (dropped, going), (shared, &topic)] {
            site.publish(id).await;
            borrow(&site, id, record).await;
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        let files = site.blog.files();
        files.hide(&north, Actor::system(), &hiding, Which::All).await.unwrap();
        assert!(!site.public_at("a-north", covered).await && site.public_at("a", covered).await);
        assert_eq!(delete(&site, "a", dropped).await, None);
        site.attach("a", shared, &[&topic]).await;

        let north = merge_into_north(&site).await;
        for (id, name) in
            [(covered, "covered.txt"), (dropped, "dropped.txt"), (shared, "shared.txt")]
        {
            assert_eq!(seen_by_uploader(&site, &north, id).await.as_deref(), Some(name));
        }
        assert!(site.public_at("a-north", covered).await);
        assert_eq!(site.held("a-north", going).await, contents(&["dropped"]));
        let all = files.keep(&north, Actor::system(), &topic, Which::All).await.unwrap();
        assert_eq!((all.kept, all.borrowed), (vec![shared], vec![]));
        let all = files.keep(&north, Actor::system(), going, Which::All).await.unwrap();
        assert_eq!((all.kept, all.borrowed), (vec![], vec![dropped]));
    })
    .await
    .unwrap();
}

/// Hai bản ghi cùng dùng bản chép: một bên ẩn đích danh thì bên kia vẫn đọc được sau khi gộp. Bài ẩn cả bản ghi không giữ lại
/// file mà người tải lên đã thôi công khai, và file không mở ra khi bài hiện lại. Bản ghi chỉ thành được giao bản chép vì bản
/// ghi khác bị xoá thì gộp xong vẫn là mượn.
#[tokio::test]
async fn records_read_on_but_do_not_hold_the_uploaders_file() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying, a) = (&site.going, &site.staying, site.tenant("a").await);
        let (second, third) = (post(&a, site.north).await, post(&a, site.north).await);
        let named = site.file("named", &[]).await;
        let closed = site.file("closed", &[]).await;
        let passed = site.file("passed", &[going, staying]).await;
        for (id, records) in
            [(named, vec![going, &second]), (closed, vec![&third]), (passed, vec![&second])]
        {
            site.publish(id).await;
            for record in records {
                borrow(&site, id, record).await;
            }
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        let (files, system) = (site.blog.files(), Actor::system());
        files.hide(&north, system, going, Which::Only(&[named])).await.unwrap();
        files.hide(&north, system, &third, Which::All).await.unwrap();
        files.withdraw(&north, system, going, Which::Only(&[passed])).await.unwrap();
        let request = site.app.delete(&format!("/api/v1/files/{closed}/public"));
        assert_eq!(site.send(request).await.status_code(), 204);

        let north = merge_into_north(&site).await;
        assert_eq!(site.held("a-north", &second).await, contents(&["named", "passed"]));
        assert_eq!(site.held("a-north", &third).await, contents(&["closed"]));
        let all = files.keep(&north, system, &second, Which::All).await.unwrap();
        assert_eq!((all.kept, all.borrowed.len()), (vec![], 2));
        files.show(&north, system, &third, Which::All).await.unwrap();
        assert!(!site.public_at("a-north", closed).await);
        // Không còn lệnh giữ lại nào trên file của họ.
        let held: Vec<Option<Timestamp>> =
            one_row::values(north.database(), "files_file", "withheld_at", north.id().as_uuid())
                .await;
        assert_eq!(held.iter().flatten().count(), 1, "{held:?}");
    })
    .await
    .unwrap();
}

/// Đặt `deleted_at` hay `published_at` của file `id` ở khách `tenant`, như người quản lý ở đó làm.
async fn set_time(tenant: &TenantContext, id: Uuid, column: &str, at: Option<Timestamp>) {
    let update = Query::update()
        .table(Alias::new("files_file"))
        .value(Alias::new(column), at)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    tenant.database().write().execute(&update).await.unwrap();
}

/// Bản ghi đọc tiếp file riêng tư sau khi gộp vẫn đọc được qua một lượt tách và gộp nữa. File người tải lên đã xoá thì không
/// thành của bản ghi khi tách tiếp. Dấu "phải giữ" của bản ghi đã gắn thật ở khách cũ còn nguyên.
#[tokio::test]
async fn reading_on_lasts_through_another_split_and_merge() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying, a) = (&site.going, &site.staying, site.tenant("a").await);
        let shop = unit(&site.app, site.north, "Shop").await;
        let small = post(&a, shop).await;
        let root = a.id().as_uuid();
        let topic = Uuid::now_v7();
        let row = vec![("tenant_id", root.into()), ("id", topic.into()), ("org_id", root.into())];
        one_row::insert(a.database(), "blog_topic", row).await;
        let about = vec![
            ("tenant_id", root.into()),
            ("id", Uuid::now_v7().into()),
            ("org_id", site.north.into()),
            ("topic_id", topic.into()),
        ];
        one_row::insert(a.database(), "blog_post", about).await;
        let topic = RecordKey::new("blog.topic", topic).unwrap();
        let read = site.file("read", &[]).await;
        let dropped = site.file("dropped", &[]).await;
        let kept = site.file("kept", &[going, staying]).await;
        for (id, records) in
            [(read, vec![going, &small]), (dropped, vec![&small]), (kept, vec![&topic])]
        {
            site.publish(id).await;
            for record in records {
                borrow(&site, id, record).await;
            }
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        for id in [read, dropped] {
            set_time(&north, id, "published_at", None).await;
        }
        let (files, system) = (site.blog.files(), Actor::system());
        site.attach("a", kept, &[&topic]).await;
        files.keep(&a, system, &topic, Which::Only(&[kept])).await.unwrap();

        let north = merge_into_north(&site).await;
        assert_eq!(site.held("a-north", &small).await, contents(&["dropped", "read"]));
        let marks: Vec<Option<bool>> =
            one_row::values(north.database(), "files_attachments", "kept", north.id().as_uuid())
                .await;
        assert_eq!(marks.iter().filter(|mark| **mark == Some(true)).count(), 1, "{marks:?}");
        set_time(&north, dropped, "deleted_at", Some(Timestamp::now())).await;

        site.split_off("a-north", shop, "a-shop", "third").await;
        assert_eq!(site.held("a-shop", &small).await, contents(&["read"]));
        let branch = site.tenant("a-shop").await;
        let names: Vec<Option<String>> =
            one_row::values(branch.database(), "files_file", "name", shop).await;
        assert!(!names.contains(&Some("dropped.txt".to_owned())), "{names:?}");
        quiet_merge(&site.app, "a-shop", "a-north", OrgId::from_uuid(site.north)).await;
        assert_eq!(site.held("a-north", going).await, contents(&["kept", "read"]));
        assert_eq!(seen_by_uploader(&site, &north, read).await.as_deref(), Some("read.txt"));
    })
    .await
    .unwrap();
}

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

/// Khách nhận chỉ còn bản giữ của file, đã biết nhiễm; nhánh còn file, đang công khai, và không giữ chứng cứ nào: file sang thì bị cách ly.
#[tokio::test]
async fn a_virus_known_only_by_evidence_closes_the_file_that_comes() {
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
        let threat = "found in a copy of this file held as evidence";
        assert_eq!(shown.json()["data"]["scan_threat"], threat);
    })
    .await
    .unwrap();
}
