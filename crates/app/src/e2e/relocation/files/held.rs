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
    })
    .await
    .unwrap();
}
