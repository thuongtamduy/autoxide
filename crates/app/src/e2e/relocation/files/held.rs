//! File phải giữ, file chỉ mượn và chứng cứ khi tách / gộp: dấu đi cùng bản ghi, người tải lên không mất file vì bản ghi của
//! nhánh đã mượn nó, chứng cứ (dòng và nội dung) đi cùng hồ sơ mà không kéo theo hay làm mất file gốc.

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
