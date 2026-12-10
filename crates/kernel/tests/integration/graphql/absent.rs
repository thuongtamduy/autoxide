//! GraphQL: biến client không gửi, đặt trong object `input`, là field VẮNG (đặc tả CoerceInputValues), không phải
//! `null` — REST phân biệt hai thứ (vắng: giữ nguyên, `null`: xoá), nên PATCH qua GraphQL không được xoá giá trị người
//! gọi không nhắc tới. Biến gửi `null` thật vẫn là `null`; biến có mặc định dùng mặc định. Cùng file: `ETag` của field
//! gốc trả trong `extensions.etags` (khoá lạc quan qua `if_match` như REST), và trong lỗi 412.

use super::*;

const ECHO_READ: Permission = Permission::new("echo.read", "Read the echo.");

/// Changes to a note. Omitted fields stay as they are.
#[derive(Debug, Deserialize, autoxide_kernel::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
struct EchoChange {
    title: Option<String>,
    /// `null` removes the note.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    note: Option<Option<String>>,
}

fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Say what the change carries for `note`.
#[autoxide_kernel::http::endpoint(patch, path = "/note", permission = "echo.read",
    request_body = EchoChange,
    responses((status = 200, description = "What arrived.", body = autoxide_kernel::response::Data<String>)))]
async fn echo_note(
    principal: Principal,
    autoxide_kernel::http::ValidJson(change): autoxide_kernel::http::ValidJson<EchoChange>,
) -> Result<autoxide_kernel::response::Data<String>, Error> {
    principal.require(&ECHO_READ)?;
    // `title` chỉ để object đầu vào có field khác bên cạnh `note`.
    let _title = change.title;
    let data = match change.note {
        None => "absent".to_owned(),
        Some(None) => "null".to_owned(),
        Some(Some(text)) => format!("set:{text}"),
    };
    Ok(autoxide_kernel::response::Data { data })
}

/// Read the note with its version.
#[autoxide_kernel::http::endpoint(get, path = "/note", permission = "echo.read",
    responses((status = 200, description = "The note.", body = autoxide_kernel::response::Data<String>, etag)))]
async fn read_note(
    principal: Principal,
) -> Result<autoxide_kernel::version::Tagged<String>, Error> {
    principal.require(&ECHO_READ)?;
    Ok(autoxide_kernel::version::Tagged { version: version(), data: "hello".to_owned() })
}

/// Change the note if it is still the version read.
#[autoxide_kernel::http::endpoint(post, path = "/note", permission = "echo.read",
    params(("If-Match" = Option<String>, Header, description = "The `ETag` you read.")),
    responses(
        (status = 200, description = "Changed.", body = autoxide_kernel::response::Data<String>, etag),
        (status = 412, description = "Stale `If-Match`.", body = autoxide_kernel::response::Problem),
    ))]
async fn change_note(
    principal: Principal,
    if_match: autoxide_kernel::version::IfMatch,
) -> Result<autoxide_kernel::version::Tagged<String>, Error> {
    principal.require(&ECHO_READ)?;
    if if_match.expected()?.is_some_and(|expected| expected != version()) {
        return Err(autoxide_kernel::version::changed_with(&"hello", version()));
    }
    Ok(autoxide_kernel::version::Tagged { version: version(), data: "changed".to_owned() })
}

fn version() -> autoxide_kernel::time::Timestamp {
    autoxide_kernel::time::Timestamp::from_unix_micros(1_800_000_000_000_000).unwrap()
}

struct Echo;

impl Module for Echo {
    fn manifest(&self) -> Manifest {
        Manifest::new("echo", "").permissions([ECHO_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![change_note, echo_note, read_note])?;
        Ok(())
    }
}

#[tokio::test]
async fn bien_vang_trong_input_la_field_vang() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &["echo.read"])
            .module(Echo)
            .build()
            .await
            .unwrap();
        let query = "mutation($n: String, $d: String = \"kept\") { \
                     a: echo_echo_note(input: {title: \"x\", note: $n}) \
                     b: echo_echo_note(input: {title: \"x\", note: $d}) }";
        let answer = graphql(&app, "ann", query, json!({})).await;
        assert_eq!(answer["data"]["a"], "absent", "{answer}");
        assert_eq!(answer["data"]["b"], "set:kept", "{answer}");
        let answer = graphql(&app, "ann", query, json!({"n": null})).await;
        assert_eq!(answer["data"]["a"], "null", "{answer}");
        let answer = graphql(&app, "ann", query, json!({"n": "hi"})).await;
        assert_eq!(answer["data"]["a"], "set:hi", "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn etag_cua_field_goc_tra_trong_extensions() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &["echo.read"])
            .module(Echo)
            .build()
            .await
            .unwrap();
        let rest = app.get("/api/v1/echo/note").token("ann").send().await.unwrap();
        let etag = rest.header("etag").to_owned();
        let answer = graphql(&app, "ann", "{ mine: echo_read_note }", json!({})).await;
        assert_eq!(answer["data"]["mine"], "hello", "{answer}");
        assert_eq!(answer["extensions"]["etags"]["mine"], etag.as_str(), "{answer}");
        // Gửi lại qua `if_match`: đúng bản thì đổi được; bản cũ thì 412 kèm ETag hiện tại.
        let change = "mutation($v: String) { echo_change_note(if_match: $v) }";
        let changed = graphql(&app, "ann", change, json!({"v": etag})).await;
        assert_eq!(changed["data"]["echo_change_note"], "changed", "{changed}");
        let stale = graphql(&app, "ann", change, json!({"v": "\"1\""})).await;
        assert_eq!(first_code(&stale), "precondition_failed", "{stale}");
        assert_eq!(stale["errors"][0]["extensions"]["etag"], etag.as_str(), "{stale}");
    })
    .await
    .unwrap();
}
