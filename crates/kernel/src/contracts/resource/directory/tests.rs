// Sổ loại bản ghi: đăng ký, hỏi theo lô cho một người gọi, nhãn tác giả.

use uuid::Uuid;

use super::*;
use crate::tenancy::test_tenant;

// Chỉ bản ghi `1` là có; `secret` chỉ cho người có `notes.write`.
struct Fixed;

#[async_trait::async_trait]
impl ResourceResolver for Fixed {
    async fn resolve(
        &self,
        _: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let known = |id: &&String| *id == "1" || (*id == "secret" && caller.allows("notes.write"));
        let named = |id: &String| Resource::new(format!("{id}@{}", language.tag()));
        Ok(ids.iter().filter(known).map(|id| (id.clone(), named(id))).collect())
    }
}

fn asked(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

#[tokio::test]
async fn tra_theo_lo_cho_dung_nguoi_goi() {
    let directory = ResourceDirectory::default();
    let tenant = test_tenant();
    directory.register("notes", "notes.note", Arc::new(Fixed)).unwrap();

    // ID không có thì vắng, ID lặp lại thì một dòng, tên theo ngôn ngữ người gọi.
    let writer = Principal::with_all_permissions(Uuid::now_v7());
    let ids = asked(&["1", "2", "1", "secret"]);
    let found = directory.resolve(&tenant, "notes.note", &writer, &ids, Language::Vi).await;
    let found = found.unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found["1"].title, "1@vi");

    // Người gọi tới đúng module chủ: bản ghi kín vắng như bản ghi không có.
    let reader = Principal::new(Uuid::now_v7(), ["notes.read".to_owned()]);
    let found = directory.resolve(&tenant, "notes.note", &reader, &ids, Language::En).await;
    assert_eq!(found.unwrap().into_keys().collect::<Vec<_>>(), ["1"]);

    // Loại không ai đăng ký là lỗi của bên hỏi; không hỏi ID nào thì không cần ai trả lời.
    assert!(directory.resolve(&tenant, "forms.form", &writer, &ids, Language::En).await.is_err());
    let none = directory.resolve(&tenant, "forms.form", &writer, &[], Language::En).await;
    assert!(none.unwrap().is_empty());
}

#[test]
fn ten_loai_thuoc_module_dang_ky() {
    let directory = ResourceDirectory::default();
    let early = directory.clone();
    directory.register("notes", "notes.note", Arc::new(Fixed)).unwrap();
    assert!(directory.register("notes", "notes.note", Arc::new(Fixed)).is_err(), "twice");
    assert!(directory.register("notes", "media.item", Arc::new(Fixed)).is_err(), "other module");
    assert!(directory.register("notes", "notes.Bad", Arc::new(Fixed)).is_err());
    assert!(directory.register("notes", "notes.", Arc::new(Fixed)).is_err());
    assert!(early.knows("notes.note"), "clones see later registrations");
}

struct Author;

#[async_trait::async_trait]
impl BadgeResolver for Author {
    async fn badges(
        &self,
        _tenant: &TenantContext,
        id: &str,
        author: &Principal,
    ) -> Result<Vec<&'static str>, Error> {
        Ok(if id == "1" && author.allows("notes.write") {
            vec!["author", "unknown"]
        } else {
            Vec::new()
        })
    }
}

struct Member;

#[async_trait::async_trait]
impl BadgeResolver for Member {
    async fn badges(
        &self,
        _tenant: &TenantContext,
        _: &str,
        _: &Principal,
    ) -> Result<Vec<&'static str>, Error> {
        Ok(vec!["verified_member", "verified_member"])
    }
}

#[tokio::test]
async fn nhan_gom_tu_moi_module_va_chi_nhan_da_khai() {
    let directory = ResourceDirectory::default();
    directory.register_badges("notes", "notes.note", &["author"], Arc::new(Author)).unwrap();
    directory
        .register_badges("members", "notes.note", &["verified_member"], Arc::new(Member))
        .unwrap();
    assert!(
        directory.register_badges("shop", "notes.note", &["author"], Arc::new(Author)).is_err(),
        "one module per badge of a kind"
    );
    assert!(directory.register_badges("shop", "shop.item", &["Bad"], Arc::new(Author)).is_err());
    assert!(directory.register_badges("shop", "shop.item", &[], Arc::new(Author)).is_err());
    assert_eq!(directory.badge_codes("notes.note"), ["author", "verified_member"]);

    let manager = Principal::new(Uuid::now_v7(), ["notes.write".to_owned()]);
    let member = Principal::new(Uuid::now_v7(), Vec::<String>::new());
    let found = directory.badges(&test_tenant(), "notes.note", "1", &manager).await.unwrap();
    assert_eq!(found, ["author", "verified_member"], "undeclared badges are dropped");
    assert_eq!(
        directory.badges(&test_tenant(), "notes.note", "1", &member).await.unwrap(),
        ["verified_member"]
    );
    assert!(
        directory
            .badges(&test_tenant(), "organizations.unit", "1", &manager)
            .await
            .unwrap()
            .is_empty()
    );
}
