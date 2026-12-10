//! GraphQL: ngân sách byte đầu ra, trần cỡ trả lời, introspection lặp và các đường đếm lẻ.

use super::*;

#[tokio::test]
async fn tran_loi_goi_va_ngan_sach_dau_ra() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS", "50")
            .user("ann", 1, &["probe.read"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        // 50 field gốc (50 lời gọi) cộng lô quan hệ của chúng (gom chung một lô): 51 lời gọi REST > 50.
        let many: String = (0..50)
            .map(|index| format!("p{index}: probe_list_posts {{ nodes {{ author {{ name }} }} }} "))
            .collect();
        let answer = graphql(&app, "ann", &format!("{{ {many} }}"), json!({})).await;
        let refused = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"))
            .iter()
            .filter(|error| error["extensions"]["code"] == "graphql_too_many_calls")
            .count();
        assert!(refused > 0, "{answer}");

        // Một lời gọi REST 3,9 MB, chọn lại cùng field chữ 9 lần: vượt ngân sách 32 MiB.
        let aliases: String = (0..9).map(|index| format!("t{index}: text ")).collect();
        let answer =
            graphql(&app, "ann", &format!("{{ probe_read_blob {{ {aliases} }} }}"), json!({}))
                .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert!(codes.contains(&"graphql_response_too_large"), "{codes:?}");
        // Ít alias: trong ngân sách.
        let fine = graphql(&app, "ann", "{ probe_read_blob { a: text b: text } }", json!({})).await;
        assert!(fine.get("errors").is_none());

        // Chuỗi ký tự điều khiển: 100 KB trong bộ nhớ nhưng 600 KB khi viết ra JSON. 70 alias: 7 MB theo độ dài
        // chuỗi, 42 MB sau escape — vượt ngân sách; lỗi chỉ báo một lần dù mọi alias sau đó đều vượt.
        let aliases: String = (0..70).map(|index| format!("t{index}: text ")).collect();
        let answer =
            graphql(&app, "ann", &format!("{{ probe_read_controls {{ {aliases} }} }}"), json!({}))
                .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert_eq!(codes, ["graphql_response_too_large"]);
        let fine = graphql(&app, "ann", "{ probe_read_controls { a: text } }", json!({})).await;
        assert!(fine.get("errors").is_none(), "{}", fine["errors"]);
        assert_eq!(fine["data"]["probe_read_controls"]["a"].as_str().map(str::len), Some(100_000));

        // Alias dài: mỗi object chép tên trả về của từng field chọn — tính theo độ dài tên, vượt ngân sách.
        let long: String =
            (0..8).map(|index| format!("{}{index}: kind ", "k".repeat(244))).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!("{{ probe_read_many {{ items {{ {long} }} }} }}"),
            json!({}),
        )
        .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert_eq!(codes, ["graphql_response_too_large"]);

        // Mutation (field gốc chạy lần lượt): lệnh đã chạy mà kết quả vượt trần (16 MiB thân REST) báo
        // `graphql_result_omitted` ở path của nó; lệnh sau không chạy, mỗi lệnh báo `graphql_budget_not_started`.
        let before = TEXT_WRITES.load(Ordering::SeqCst);
        let writes: String = (0..10).map(|index| format!("w{index}: probe_write_text ")).collect();
        let answer = graphql(&app, "ann", &format!("mutation {{ {writes} }}"), json!({})).await;
        let errors: Vec<(String, String)> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", answer.to_string().len()))
            .iter()
            .map(|error| {
                (
                    error["path"][0].as_str().unwrap_or_default().to_owned(),
                    error["extensions"]["code"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let expected: Vec<(String, String)> = (4..10)
            .map(|index| {
                let code = if index == 4 {
                    "graphql_result_omitted"
                } else {
                    "graphql_budget_not_started"
                };
                (format!("w{index}"), code.to_owned())
            })
            .collect();
        assert_eq!(errors, expected);
        assert_eq!(TEXT_WRITES.load(Ordering::SeqCst) - before, 5);
        assert_eq!(answer["data"]["w3"].as_str().map(str::len), Some(3_900_000));

        // Hết ngân sách đầu ra ở field lồng của lệnh đầu (alias chữ dài): lệnh sau không chạy, lỗi ở path của nó.
        let before = TEXT_WRITES.load(Ordering::SeqCst);
        let aliases: String = (0..9).map(|index| format!("t{index}: text ")).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!(
                "mutation {{ a: probe_write_blob {{ {aliases} }} b: probe_write_blob {{ text }} }}"
            ),
            json!({}),
        )
        .await;
        let errors: Vec<(String, String)> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", answer.to_string().len()))
            .iter()
            .map(|error| {
                (
                    error["path"][0].as_str().unwrap_or_default().to_owned(),
                    error["extensions"]["code"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        assert!(
            errors.contains(&("b".to_owned(), "graphql_budget_not_started".to_owned())),
            "{errors:?}"
        );
        // Lệnh `a` đã chạy, cây con bị cắt giữa chừng: một lỗi "đã làm, bỏ kết quả" ở path của field gốc, không lỗi
        // "quá lớn" ở field con (client sẽ tưởng lệnh thất bại và gửi lại).
        let at_a: Vec<(serde_json::Value, &str)> = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|error| error["path"][0] == "a")
            .map(|error| {
                (error["path"].clone(), error["extensions"]["code"].as_str().unwrap_or_default())
            })
            .collect();
        assert_eq!(at_a, [(json!(["a"]), "graphql_result_omitted")]);
        assert_eq!(TEXT_WRITES.load(Ordering::SeqCst) - before, 1);

        // Danh sách dài phần tử nhỏ, chọn `__typename` dưới nhiều alias (thư viện tự trả, không resolver nào tính):
        // mỗi phần tử là một object với ngần ấy mục — tính theo phần tử × số field chọn, vượt ngân sách.
        let names: String = (0..60).map(|index| format!("a{index}: __typename ")).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!("{{ probe_read_many {{ items {{ {names} }} }} }}"),
            json!({}),
        )
        .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert!(codes.contains(&"graphql_response_too_large"), "{codes:?}");
        assert!(
            answer["data"]["probe_read_many"]["items"].is_null(),
            "{}",
            answer.to_string().len()
        );
        // Cùng danh sách, ít field: trả đủ.
        let fine =
            graphql(&app, "ann", "{ probe_read_many { items { kind __typename } } }", json!({}))
                .await;
        assert!(fine.get("errors").is_none(), "{}", fine["errors"]);
        assert_eq!(fine["data"]["probe_read_many"]["items"].as_array().map(Vec::len), Some(20_000));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_introspection_lap_va_cac_duong_dem_le() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &[])
            .setting("AUTOXIDE_GRAPHQL_MAX_BODY_BYTES", "262144")
            .module(super::labels::Labels::new())
            .build()
            .await
            .unwrap();
        // Introspection một lần: trả lời như thường.
        let once =
            graphql(&app, "", "{ __schema { types { name fields { name } } } }", json!({})).await;
        assert!(
            once["data"]["__schema"]["types"].as_array().is_some_and(|types| !types.is_empty())
        );
        // Cùng field introspection dưới nhiều alias (mỗi alias một bản sao schema): từ chối trước khi chạy.
        let copies: String =
            (0..40).map(|index| format!("t{index}: types {{ name fields {{ name }} }} ")).collect();
        let answer = graphql(&app, "", &format!("{{ __schema {{ {copies} }} }}"), json!({})).await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        assert!(answer.get("data").is_none_or(Value::is_null), "{answer}");
        let answer = graphql(
            &app,
            "",
            "{ a: __schema { queryType { name } } b: __schema { queryType { name } } }",
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        let answer = graphql(
            &app,
            "",
            "{ __schema { types { a: fields { name } b: fields { name } } } }",
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");

        // `__typename` dưới nhiều alias trong cây introspection (mỗi alias thêm một mục cho mọi field của schema).
        let names: String = (0..40).map(|index| format!("a{index}: __typename ")).collect();
        let answer = graphql(
            &app,
            "",
            &format!("{{ __schema {{ types {{ fields {{ name {names} }} }} }} }}"),
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        // Một `__typename` mỗi tầng: trả lời như thường.
        let once = graphql(
            &app,
            "",
            "{ __schema { __typename types { __typename name fields { __typename name } } } }",
            json!({}),
        )
        .await;
        assert!(once.get("errors").is_none(), "{once}");
        assert_eq!(once["data"]["__schema"]["types"][0]["__typename"], "__Type");

        // Query introspection chuẩn của graphql-js (GraphiQL, Apollo, codegen): `ofType` lồng sâu hơn trần độ sâu của
        // field dữ liệu, vẫn trả lời.
        let answer = graphql(&app, "", INTROSPECTION_QUERY, json!({})).await;
        assert!(answer.get("errors").is_none(), "{}", answer["errors"]);
        assert!(
            answer["data"]["__schema"]["types"].as_array().is_some_and(|types| types.len() > 10)
        );
        // `__schema` và `__type` cùng query: mỗi field gốc một lần, được.
        let answer = graphql(
            &app,
            "",
            "{ __schema { queryType { name } } __type(name: \"Query\") { name } }",
            json!({}),
        )
        .await;
        assert!(answer.get("errors").is_none(), "{answer}");
        assert_eq!(answer["data"]["__type"]["name"], "Query");

        // Câu lỗi dịch vẫn bị cắt: lỗi cú pháp chép cả dòng nguồn vào câu.
        let line = format!("{{ a {} (", "b ".repeat(20_000));
        let answer = graphql_vi(&app, &line).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        let message = answer["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("Truy vấn GraphQL không hợp lệ: "), "{message}");
        assert!(message.len() <= 1024 + '…'.len_utf8(), "{}", message.len());

        // Comment và xuống dòng tính vào trần token.
        let comments = format!("{{ a {}}}", "#\n".repeat(70_000));
        let answer = graphql(&app, "", &comments, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_tokens", "{answer}");

        // Văn bản dài viết thẳng trong đối số (dấu phẩy, `$`, ngoặc trong chuỗi) không làm query "quá phức tạp".
        let text = "a, $b: [c] {d}, ".repeat(1_500);
        let answer = graphql(
            &app,
            "ann",
            &format!("mutation {{ label_create_label(input: {{name: \"{text}\"}}) {{ id }} }}"),
            json!({}),
        )
        .await;
        assert!(
            !["graphql_too_complex", "graphql_too_many_parts"].contains(&first_code(&answer)),
            "{answer}"
        );
        assert!(
            answer["errors"][0]["path"].as_array().is_some_and(|path| !path.is_empty()),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Nơi ghi log vào bộ nhớ, để test đếm số lần câu introspection được dựng hay lấy từ cache.
#[derive(Clone, Default)]
struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn cache_cau_introspection() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        async fn send(app: &TestApp, query: &str) -> String {
            let response = app
                .post("/api/v1/graphql")
                .without_idempotency_key()
                .json(json!({ "query": query }))
                .send()
                .await
                .unwrap();
            let text = response.text();
            assert_eq!(response.status_code(), StatusCode::OK, "{text}");
            text
        }
        let buffer = LogBuffer::default();
        let guard = autoxide_testkit::thread_subscriber(crate::http_log::json_subscriber(
            tracing::level_filters::LevelFilter::DEBUG,
            buffer.clone(),
        ));
        let first = send(&app, INTROSPECTION_QUERY).await;
        assert!(!first.contains("\"errors\""), "{first}");
        // Cùng câu, và cùng câu viết lại (dấu cách, dấu phẩy, comment, tên operation khác): cùng câu trả lời, lấy từ
        // cache — không dựng lại.
        let rewritten = format!(
            "# viết lại\n{}",
            INTROSPECTION_QUERY.replace("IntrospectionQuery", "Other").replace('\n', " , ")
        );
        for query in [INTROSPECTION_QUERY, rewritten.as_str(), INTROSPECTION_QUERY] {
            assert_eq!(send(&app, query).await, first);
        }
        // Câu introspection khác: dựng riêng, câu trả lời khác.
        let other = send(&app, "{ __schema { queryType { name } } }").await;
        // Bốn request cùng lúc cùng một câu chưa có trong cache: chỉ một lần dựng, ba lần chờ rồi đọc cache.
        let same = "{ __schema { mutationType { name } } }";
        let answers = futures_util::future::join_all((0..4).map(|_| send(&app, same))).await;
        assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");
        drop(guard);
        assert_ne!(other, first);
        assert!(other.contains("queryType"), "{other}");
        let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        let count = |message: &str| {
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|line| line["message"] == message)
                .count()
        };
        assert_eq!(count("graphql introspection answer cached"), 3, "{text}");
        assert_eq!(count("graphql introspection answered from cache"), 6, "{text}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_introspection_tinh_nang_vao_gioi_han_theo_dia_chi() {
    TestDatabase::run(async |test| {
        // Burst 60 theo địa chỉ như mặc định, nhưng hồi 1 lượt / phút (mặc định 600): bộ đếm không hồi lượt nào trong
        // lúc test, nên số lượt còn lại tất định cả trên máy CI chậm.
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_BURST", "60")
            .build()
            .await
            .unwrap();
        let first = "{ __type(name: \"Query\") { name } }";
        let (status, answer, limits) = from_address(&app, first).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // Header RateLimit đọc sau lần dựng: đã trừ 20 lượt (60 − 20 = 40), không phải 59.
        assert_eq!(limits.len(), 1, "{limits:?}");
        assert!(limits[0].starts_with("\"address\";a=40;"), "{limits:?}");
        // Câu trúng cache chỉ tính một lượt như request thường: 10 lần đều được và còn đúng 30 lượt (tính 20 lượt mỗi lần
        // thì lần thứ ba đã vượt).
        for round in 1..=10 {
            let (status, answer, limits) = from_address(&app, first).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(answer["data"]["__type"]["name"], "Query");
            assert!(limits[0].starts_with(&format!("\"address\";a={};", 40 - round)), "{limits:?}");
        }
        // Câu introspection khác văn bản (không trúng cache): mỗi lần dựng tính 20 lượt — vài lần là hết hạn mức,
        // `429 rate_limited` như đường thường (với một lượt mỗi lần thì cả 8 câu đều lọt).
        let mut limited = None;
        for index in 0..8 {
            let (status, answer, limits) =
                from_address(&app, &format!("{{ __type(name: \"T{index}\") {{ name }} }}")).await;
            if status == StatusCode::TOO_MANY_REQUESTS {
                assert_eq!(answer["code"], "rate_limited", "{answer}");
                // Một mục `address` duy nhất: của lỗi, không thêm mục cũ của lớp ngoài.
                assert_eq!(limits.len(), 1, "{limits:?}");
                assert!(limits[0].starts_with("\"address\";a=0;"), "{limits:?}");
                limited = Some(index);
                break;
            }
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        // 30 lượt còn lại: câu đầu dựng được (còn 10); câu thứ hai vẫn dựng (lượt dựng chỉ bị từ chối khi đã hết trước
        // đó, nên vay quá về âm); câu thứ ba bị từ chối ngay ở lớp ngoài.
        assert_eq!(limited, Some(2), "{limited:?}");

        // Introspection tắt: không dựng gì nên không tính thêm — 8 câu khác văn bản đều qua lớp giới hạn.
        let off = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_BURST", "60")
            .setting("AUTOXIDE_GRAPHQL_INTROSPECTION", "false")
            .build()
            .await
            .unwrap();
        for index in 0..8 {
            let (status, answer, limits) =
                from_address(&off, &format!("{{ __type(name: \"T{index}\") {{ name }} }}")).await;
            assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
            // Mỗi câu chỉ một lượt (tính 20 lượt thì sau 3 câu đã dưới 50).
            let available: u32 = limits[0]
                .strip_prefix("\"address\";a=")
                .and_then(|rest| rest.split(';').next())
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(available, 59 - index, "{limits:?}");
        }
    })
    .await
    .unwrap();
}

/// Request GraphQL không đăng nhập từ một địa chỉ cố định (như qua socket thật): status, thân, các giá trị header
/// `RateLimit`.
async fn from_address(app: &TestApp, query: &str) -> (StatusCode, Value, Vec<String>) {
    use tower::ServiceExt;
    let mut request = axum::http::Request::post("/api/v1/graphql")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(json!({ "query": query }).to_string()))
        .unwrap();
    let address = std::net::SocketAddr::from(([198, 51, 100, 7], 40000));
    request.extensions_mut().insert(axum::extract::ConnectInfo(address));
    let response = app.router().into_axum().oneshot(request).await.unwrap();
    let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
    let limits = response
        .headers()
        .get_all("ratelimit")
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap(), limits)
}

/// `getIntrospectionQuery()` của graphql-js 16 (mô tả, directive lặp, `ofType` lồng 7 tầng).
const INTROSPECTION_QUERY: &str = r#"
query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives { name description isRepeatable locations args { ...InputValue } }
  }
}
fragment FullType on __Type {
  kind name description specifiedByURL
  fields(includeDeprecated: true) {
    name description args { ...InputValue } type { ...TypeRef } isDeprecated deprecationReason
  }
  inputFields { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue {
  name description type { ...TypeRef } defaultValue
}
fragment TypeRef on __Type {
  kind name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name
    ofType { kind name ofType { kind name } } } } } } }
}
"#;

/// Một trang REST lớn hơn trần một lời gọi: lỗi của người gọi (`graphql_response_too_large`, xin trang nhỏ hơn), không
/// phải `internal_error` 500.
#[tokio::test]
async fn trang_rest_qua_lon_bao_loi_nguoi_goi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &["probe.read"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        let answer = graphql(&app, "ann", "{ probe_read_huge }", json!({})).await;
        assert_eq!(first_code(&answer), "graphql_response_too_large", "{answer}");
    })
    .await
    .unwrap();
}
