//! `has_consent_many` trả đúng như `has_consent` từng người: đồng ý, rút, chưa trả lời, trẻ em thiếu cha mẹ, đang phản
//! đối, mục đích không dựa trên đồng ý, ID lặp — trên database gate đang chọn.

use autoxide_kernel::privacy::{ConsentChannel, Subject, SubjectConsent, SubjectConsents};
use autoxide_kernel::time::Date;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::{app, purpose, rest};
use crate::api::{Consents, Subjects};

#[tokio::test]
async fn hoi_theo_lo_tra_nhu_tung_nguoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose(&app, "marketing.email").await;
        let consents = app.api::<dyn Consents>().unwrap();
        let subjects = app.api::<dyn SubjectConsents>().unwrap();
        let tenant = app.default_tenant();
        let people: Vec<Uuid> = (0..8).map(|_| Uuid::now_v7()).collect();
        let answer = |granted| {
            if granted {
                SubjectConsent::grant("marketing.email", 1, ConsentChannel::Web)
            } else {
                SubjectConsent::withdraw("marketing.email", ConsentChannel::Web)
            }
        };
        // 0: đồng ý; 1: đồng ý rồi rút; 2: chưa trả lời; 3: trẻ em tự đồng ý (thiếu cha mẹ); 4: đồng ý rồi phản đối;
        // 5..7: đồng ý.
        for index in [0, 1, 3, 4, 5, 6, 7] {
            let person = Subject::User(people[index]);
            if index == 3 {
                app.api::<dyn Subjects>()
                    .unwrap()
                    .record_birth_date(&tenant, &person, Date::new(2022, 1, 1).unwrap())
                    .await
                    .unwrap();
            }
            subjects.record_subject_consent(&tenant, &person, answer(true)).await.unwrap();
        }
        subjects
            .record_subject_consent(&tenant, &Subject::User(people[1]), answer(false))
            .await
            .unwrap();
        let object = json!({"user_id": people[4], "kind": "object", "channel": "email"});
        rest(&app, "POST", "/requests", "dpo", Some(object)).await;

        let mut asked = people.clone();
        asked.push(people[0]);
        let many = consents.has_consent_many(&tenant, &asked, "marketing.email").await.unwrap();
        let mut one_by_one = Vec::new();
        for id in &people {
            if consents.has_consent(&tenant, *id, "marketing.email").await.unwrap() {
                one_by_one.push(*id);
            }
        }
        assert_eq!(many, one_by_one);
        assert_eq!(many, vec![people[0], people[5], people[6], people[7]]);
        let error = consents.has_consent_many(&tenant, &people, "nope").await.unwrap_err();
        assert_eq!(error.code(), "privacy.purpose_not_found");
        assert!(
            consents.has_consent_many(&tenant, &[], "marketing.email").await.unwrap().is_empty()
        );

        // Mục đích dựa trên hợp đồng: mọi người trừ người đang phản đối mọi mục đích.
        let body = json!({
            "key": "orders.fulfilment", "name": "Orders", "notice": "Delivery.",
            "legal_basis": "contract", "basis_detail": "Terms of sale",
        });
        rest(&app, "POST", "/purposes", "dpo", Some(body)).await;
        let contract =
            consents.has_consent_many(&tenant, &people, "orders.fulfilment").await.unwrap();
        let expected: Vec<Uuid> = people.iter().copied().filter(|id| *id != people[4]).collect();
        assert_eq!(contract, expected);
    })
    .await
    .unwrap();
}
