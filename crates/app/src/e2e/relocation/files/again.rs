//! File qua nhiều lượt tách / gộp, và nội dung ở nơi lưu trong lúc một lượt đang chạy.

use super::*;

/// Bài `Shop` dưới `North`: nhánh con để tách tiếp từ khách mới.
async fn shop(site: &Site) -> (Uuid, RecordKey) {
    let unit = unit(&site.app, site.north, "Shop").await;
    (unit, post(&site.tenant("a").await, unit).await)
}

/// Bản chép của bản chép: khách nào từng giữ bản của mình thì địa chỉ nó cấp không bao giờ mở bản của khách khác.
#[tokio::test]
async fn an_address_never_opens_a_copy_of_a_copy() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (unit, small) = shop(&site).await;
        let file = site.file("chain", &[&site.staying, &site.going, &small]).await;
        let address = site.publish(file).await;
        site.split().await;
        let north = {
            let files = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
            let north = site.tenant("a-north").await;
            files.public_files(&north, &[file]).await.unwrap()[&file].url.clone()
        };
        site.split_off("a-north", unit, "a-shop", "third").await;
        for slug in ["a", "a-north", "a-shop"] {
            assert!(site.public_at(slug, file).await, "{slug}");
        }
        site.destroy(file).await;
        assert_eq!(site.open(&address).await, Err(404));
        assert_eq!(site.open(&north).await, Ok("chain".to_owned()));
        assert!(site.public_at("a-shop", file).await);
        assert_eq!(site.held("a-shop", &small).await, contents(&["chain"]));
    })
    .await
    .unwrap();
}

/// Khách cấp địa chỉ đã xoá bản của mình, rồi nhận lại file khi gộp ngược: từ đó địa chỉ theo file như file chưa từng chép.
#[tokio::test]
async fn an_address_follows_a_file_that_came_back() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (unit, small) = shop(&site).await;
        let file = site.file("back", &[&site.staying, &small]).await;
        let address = site.publish(file).await;
        site.split().await;
        site.destroy(file).await;
        assert_eq!(site.open(&address).await, Err(404));
        site.merge().await;
        assert_eq!(site.open(&address).await, Ok("back".to_owned()));
        site.split_off("a", unit, "a-shop", "third").await;
        assert_eq!(site.held("a-shop", &small).await, contents(&["back"]));
        assert_eq!(site.open(&address).await, Ok("back".to_owned()));
    })
    .await
    .unwrap();
}

/// Gộp khách cấp địa chỉ VÀO khách đang giữ bản chép: hai bản thành một, địa chỉ đang mở vẫn mở, địa chỉ đã thôi công khai
/// không sống lại.
#[tokio::test]
async fn an_address_follows_its_tenant_into_the_one_with_the_copy() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let open = site.file("open", &[&site.staying, &site.going]).await;
        let closed = site.file("closed", &[&site.staying, &site.going]).await;
        let (open_at, closed_at) = (site.publish(open).await, site.publish(closed).await);
        settle(&site.app).await;
        // Khách mới đứng riêng, không nằm dưới khách cũ: gộp chiều nào cũng được.
        let service = site.app.api::<TenantRelocations>().unwrap();
        let apart = site.splitting().keep_parent(false);
        quiet(&site.app, &["a"]).await;
        let started = service.start(Actor::system(), &apart, None, false).await.unwrap();
        settle(&site.app).await;
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        let request = site.app.delete(&format!("/api/v1/files/{closed}/public"));
        assert_eq!(site.send(request).await.status_code(), 204);
        settle(&site.app).await;
        let root = site.tenant("a").await.id();
        quiet_merge(&site.app, "a", "a-north", OrgId::from_uuid(site.north)).await;
        site.app.registry().invalidate(root);
        for (id, address, answer) in
            [(open, &open_at, Ok("open".to_owned())), (closed, &closed_at, Err(404))]
        {
            assert!(site.public_at("a-north", id).await);
            assert_eq!(site.open(address).await, answer);
        }
    })
    .await
    .unwrap();
}

/// Bản ghi dùng chung được chép cùng file của nó: lịch sử của file và bản ghi đó (nói cả về nhánh ở lại) không sang; lệnh
/// ẩn ở khách mới còn hiệu lực sau khi gộp, dù liên kết của khách nhận giữ nguyên dòng.
#[tokio::test]
async fn a_shared_record_and_its_file_keep_their_restrictions() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let a = site.tenant("a").await;
        let root = a.id().as_uuid();
        let topic = Uuid::now_v7();
        let row = vec![("tenant_id", root.into()), ("id", topic.into()), ("org_id", root.into())];
        one_row::insert(a.database(), "blog_topic", row).await;
        let post = vec![
            ("tenant_id", root.into()),
            ("id", Uuid::now_v7().into()),
            ("org_id", site.north.into()),
            ("topic_id", topic.into()),
        ];
        one_row::insert(a.database(), "blog_post", post).await;
        let topic = RecordKey::new("blog.topic", topic).unwrap();
        let file = site.file("shared", &[&topic]).await;
        let own = site.file("own", &[&site.going]).await;
        let address = site.publish(file).await;
        site.split().await;
        let north = site.tenant("a-north").await;
        for slug in ["a", "a-north"] {
            assert_eq!(site.held(slug, &topic).await, contents(&["shared"]), "{slug}");
        }
        let told: Vec<Option<String>> =
            one_row::values(north.database(), "audit_entry", "subject", site.north).await;
        let about = |id: Uuid| {
            told.iter().flatten().filter(|subject| subject.contains(&id.to_string())).count()
        };
        assert_eq!(about(file), 0, "{told:?}");
        assert!(about(own) > 0, "{told:?}");

        let files = site.blog.files();
        files.hide(&north, Actor::system(), &topic, Which::Only(&[file])).await.unwrap();
        settle(&site.app).await;
        site.merge().await;
        assert_eq!(site.open(&address).await, Err(404));
        assert!(!site.public_at("a", file).await);
        let a = site.tenant("a").await;
        files.show(&a, Actor::system(), &topic, Which::All).await.unwrap();
        assert_eq!(site.open(&address).await, Ok("shared".to_owned()));
    })
    .await
    .unwrap();
}

/// Nội dung mất khỏi đích giữa lúc chép và lúc kiểm: chép lại, không dọn nguồn. Việc dọn nội dung mồ côi không đụng khách
/// đang dựng (nội dung tới trước dòng).
#[tokio::test]
async fn the_source_is_cleaned_only_when_every_file_arrived() {
    TestDatabase::run(async |test| {
        // Mai, 8 giờ UTC, không phải một ngày viết cứng: kho file ghi tuổi nội dung theo giờ thật của máy.
        let tomorrow = Date::today_utc().succ().unwrap().start_of_day_utc();
        test.clock().set(tomorrow + autoxide_kernel::time::Duration::from_hours(8));
        let site = Site::new(test).await;
        let own = site.file("own", &[&site.going]).await;
        settle(&site.app).await;
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        let started = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        settle(&site.app).await;
        while service.step(started.id, "first").await.unwrap().state != "copied" {}
        without_job(&site.app).await;
        let store = site.app.api::<dyn Storage>().unwrap();
        let early = format!("tenants/{}/files/{}", site.north, Uuid::now_v7());
        let content = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"early"))]);
        store.put(&early, Box::pin(content)).await.unwrap();
        let day = autoxide_kernel::time::Duration::from_hours(25);
        // Nội dung đã cũ hơn một ngày (đồng hồ đi trước giờ thật ít nhất 8 giờ), lượt thì chưa: sau một ngày job của lượt tự chạy tiếp nó.
        test.clock().advance(autoxide_kernel::time::Duration::from_hours(20));
        settle(&site.app).await;
        assert!(store.get(&early).await.unwrap().is_some(), "the new tenant is being filled");

        store.delete(&format!("tenants/{}/files/{own}", site.north)).await.unwrap();
        let refused = service.step(started.id, "first").await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_files_missing");
        assert_eq!(service.get(started.id).await.unwrap().state, "frozen");
        assert_eq!(service.run(started.id, "second").await.unwrap().state, "done");
        assert_eq!(site.held("a-north", &site.going).await, contents(&["own"]));
        test.clock().advance(day);
        settle(&site.app).await;
        assert!(store.get(&early).await.unwrap().is_none(), "nobody's content is removed later");
        assert_eq!(site.held("a-north", &site.going).await, contents(&["own"]));
    })
    .await
    .unwrap();
}
