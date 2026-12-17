//! GraphQL: các đường từ chối dịch vụ, hết giờ giữa chừng, lỗi riêng của GraphQL dịch theo `code`, giới hạn token
//! trước khi parse. Dùng chung dựng sẵn của `super`.

use super::*;

#[tokio::test]
async fn chan_cac_duong_tu_choi_dich_vu_kiem_doc_lap_neu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &[])
            .provide::<dyn IdempotencyStore>(Arc::new(autoxide_testkit::MemoryIdempotencyStore::default()))
            .build()
            .await
            .unwrap();

        // Giá trị lồng vài nghìn tầng: từ chối trước khi parse (parser đệ quy, tràn stack thì cả tiến trình chết).
        let deep = format!("{{ kernel_list_record_types(order: {}1{}) {{ nodes {{ kind }} }} }}", "[".repeat(5000), "]".repeat(5000));
        let answer = graphql(&app, "ann", &deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");

        // "Fragment bomb": kích thước sau khi mở fragment nhân đôi mỗi tầng; từ chối trước bước kiểm hợp lệ.
        let mut bomb = String::from("query { ...F0 }");
        for index in 0..30 {
            bomb.push_str(&format!(" fragment F{index} on Query {{ ...F{} ...F{} }}", index + 1, index + 1));
        }
        bomb.push_str(" fragment F30 on Query { kernel_list_record_types { nodes { kind } } }");
        let started = std::time::Instant::now();
        let answer = graphql(&app, "ann", &bomb, json!({})).await;
        // Đếm field gốc theo mỗi lần xuất hiện chặn nó trước cả bước đếm kích thước.
        assert!(
            ["graphql_too_many_fields", "graphql_too_complex"].contains(&first_code(&answer)),
            "{answer}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));

        // Ký tự NUL trong đối số: lỗi `invalid_character` như REST, trên cả hai database (Postgres không nhận NUL).
        let nul = graphql(
            &app,
            "ann",
            "query($kind: String!) { kernel_get_record_activity(kind: $kind, id: \"x\") { nodes { id } } }",
            json!({"kind": "a\u{0}b"}),
        )
        .await;
        assert_eq!(first_code(&nul), "invalid_character", "{nul}");

        // Credential hỏng: 401 như REST ngay ở endpoint, client làm mới token được.
        let stale = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .token("no-such-token")
            .json(json!({"query": "{ kernel_list_record_types { nodes { kind } } }"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::UNAUTHORIZED, "{}", stale.text());

        // Header `Idempotency-Key` trên chính request GraphQL bị bỏ qua: gửi lại cùng key vẫn chạy lại, không 409.
        for _ in 0..2 {
            let response = app
                .post("/api/v1/graphql")
                .token("ann")
                .header("idempotency-key", "same-key")
                .json(json!({"query": "{ kernel_list_record_types { nodes { kind } } }"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status_code(), StatusCode::OK, "{}", response.text());
            assert!(response.json().get("errors").is_none(), "{}", response.text());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_gio_giua_chung_luu_ket_qua_khong_ro_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "4")
            .user("ann", 1, &["probe.read"])
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let slow = "mutation($key: String) { probe_run_slow(idempotency_key: $key) }";
        let key = Uuid::now_v7().to_string();
        let before = SLOW_RUNS.load(Ordering::SeqCst);
        let first = graphql(&app, "ann", slow, json!({"key": key})).await;
        assert_eq!(first["data"]["probe_run_slow"], Value::Null, "{first}");
        assert_eq!(first_code(&first), "request_timeout", "{first}");
        // Gửi lại cùng key: lớp idempotency trả kết quả "không rõ" đã lưu, lệnh không chạy lần hai.
        let again = graphql(&app, "ann", slow, json!({"key": key})).await;
        assert_eq!(again["data"]["probe_run_slow"], Value::Null, "{again}");
        assert_eq!(first_code(&again), "idempotency_result_unknown", "{again}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - before, 1, "{again}");
        // Mutation chạy lần lượt: field đầu bị cắt giữa chừng (`request_timeout`), field sau chưa bắt đầu khi hết giờ —
        // mã riêng `request_not_started`, không chạy.
        let two = "mutation($a: String, $b: String) { \
                   first: probe_run_slow(idempotency_key: $a) second: probe_run_slow(idempotency_key: $b) }";
        let before = SLOW_RUNS.load(Ordering::SeqCst);
        let answer = graphql(
            &app,
            "ann",
            two,
            json!({"a": Uuid::now_v7().to_string(), "b": Uuid::now_v7().to_string()}),
        )
        .await;
        let code_at = |field: &str| {
            answer["errors"]
                .as_array()
                .and_then(|errors| errors.iter().find(|error| error["path"][0] == field))
                .and_then(|error| error["extensions"]["code"].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(code_at("first"), "request_timeout", "{answer}");
        assert_eq!(code_at("second"), "request_not_started", "{answer}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - before, 1, "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_rieng_cua_graphql_dich_theo_code() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ann", 1, &[]).build().await.unwrap();
        // Từ chối trước khi chạy, có tham số.
        let many: String = (0..21)
            .map(|index| format!("f{index}: kernel_list_record_types {{ nodes {{ kind }} }} "))
            .collect();
        let answer = graphql_vi(&app, &format!("{{ {many} }}")).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        assert_eq!(
            answer["errors"][0]["message"],
            "Truy vấn chọn hơn 20 field ở tầng gốc; hãy tách thành nhiều request.",
            "{answer}"
        );
        // Lỗi thư viện báo (cú pháp): câu tiếng Việt, chi tiết của thư viện giữ nguyên.
        let broken = graphql_vi(&app, "{ no_such_field }").await;
        assert_eq!(first_code(&broken), "graphql_invalid_query", "{broken}");
        let message = broken["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("Truy vấn GraphQL không hợp lệ: "), "{message}");
        // Không nêu ngôn ngữ: tiếng Anh.
        let english = graphql(&app, "ann", "{ no_such_field }", json!({})).await;
        let message = english["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("The query is invalid: "), "{message}");
    })
    .await
    .unwrap();
}

/// Một query ẩn danh ~63 KiB lặp directive không được trả về hàng MB lỗi kiểm hợp lệ. Quá nhiều directive /
/// đối số: từ chối trước khi kiểm (một lỗi); ít hơn trần mà vẫn nhiều lỗi: tối đa 50 lỗi cộng một lỗi tóm tắt.
#[tokio::test]
async fn khong_khuech_dai_loi_kiem_hop_le() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();

        let flood = format!(
            "{{ kernel_list_record_types {} {{ nodes {{ kind }} }} }}",
            "@skip(if: true) ".repeat(4000)
        );
        assert!(flood.len() < 64 * 1024);
        let response = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": flood}))
            .send()
            .await
            .unwrap();
        let body = response.text();
        assert!(body.len() < 4096, "trả {} byte", body.len());
        let answer: Value = serde_json::from_str(&body).unwrap();
        assert_refused_early(&answer);

        // Tên operation dài lặp trong mỗi lỗi "biến không dùng" (kiểm độc lập): tên dài bị từ chối trước khi parse;
        // tên ngắn mà nhiều biến thì biến được đếm như đối số.
        let variables: String = (0..3000).map(|index| format!("$v{index}: Int ")).collect();
        let long = format!(
            "query {}({variables}) {{ kernel_list_record_types {{ nodes {{ kind }} }} }}",
            "N".repeat(20_000)
        );
        let answer = graphql(&app, "", &long, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_name_too_long", "{answer}");
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1);
        let many = format!("query Q({variables}) {{ kernel_list_record_types {{ nodes {{ kind }} }} }}");
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_refused_early(&answer);

        // Hàng nghìn spread tới fragment không có (kiểm độc lập): bị chặn trước bước kiểm hợp lệ, một lỗi. Fragment không
        // dùng chứa hàng nghìn field lạ: bị bỏ khỏi document trước khi kiểm, không sinh lỗi nào.
        let missing = format!("{{ __typename {} }}", "...A ".repeat(12_000));
        let answer = graphql(&app, "", &missing, json!({})).await;
        assert_refused_early(&answer);
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1, "{answer}");
        let unused = format!("{{ __typename }} fragment F on Query {{ {} }}", "a ".repeat(30_000));
        let answer = graphql(&app, "", &unused, json!({})).await;
        assert!(answer.get("errors").is_none(), "{answer}");

        // Kiểm độc lập lần 3. Field cùng tên trả về lặp lại (rule gộp field so từng cái với cái đầu, mỗi đối số một
        // lỗi): bình phương; chặn trước khi kiểm.
        let arguments = "first: 1 ".repeat(999);
        let quadratic = format!("{{ obj {{ z: a({arguments}) {} }} }}", "z: b ".repeat(998));
        let answer = graphql(&app, "", &quadratic, json!({})).await;
        assert_refused_early(&answer);
        // Fragment không dùng nhân rule đó lên: bỏ khỏi document trước khi kiểm, không còn lỗi nào từ chúng.
        let mut unused = format!(
            "{{ __typename }} fragment F on Query {{ z: a({}) {} }}",
            "first: 1 ".repeat(150),
            "z: b ".repeat(150)
        );
        for index in 0..200 {
            unused.push_str(&format!(" fragment G{index} on Query {{ ...F }}"));
        }
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &unused, json!({})).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(answer.get("errors").is_none(), "{answer}");
        // Nhiều operation × biến chưa khai báo qua một fragment: không nêu operation thì từ chối; nêu thì chỉ operation
        // đó được kiểm, và mọi tham chiếu biến được đếm.
        let variables: String = (0..4000).map(|index| format!("$v{index} ")).collect();
        let mut many = format!("fragment F on Query {{ ...M @include(if: [{variables}]) }}");
        for index in 0..1000 {
            many.push_str(&format!(" query Q{index} {{ ...F }}"));
        }
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_operation_required", "{answer}");
        let named = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": many, "operationName": "Q7"}))
            .send()
            .await
            .unwrap();
        let answer: Value = named.json();
        assert_refused_early(&answer);

        // Kiểm độc lập lần 4. Biến lớn dùng lại nhiều lần: thư viện chép giá trị mỗi lần dùng.
        let refs = "$v ".repeat(1900);
        let copies = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": format!("{{ __typename @skip(if: [{refs}]) }}"), "variables": {"v": vec![1; 28_000]}}))
            .send()
            .await
            .unwrap();
        let answer: Value = copies.json();
        assert_refused_early(&answer);
        // Biến là một chuỗi lớn (một nút JSON) dùng lại nhiều lần: tính theo cỡ, không theo số nút.
        let big = "a".repeat(60_000);
        let refs = "$v ".repeat(495);
        for query in [
            format!("query($v: Boolean) {{ a @skip(if: [{refs}]) }}"),
            format!("query($v: String) {{ b(x: [{refs}]) }}"),
            format!(
                "query($v: Boolean) {{ {} }} fragment F on Query {{ a @skip(if: $v) }}",
                "...F ".repeat(10)
            ),
        ] {
            let answer = graphql(&app, "", &query, json!({"v": big})).await;
            assert_eq!(first_code(&answer), "graphql_too_many_parts", "{query}: {answer}");
        }
        // Biến không gửi lên mà có giá trị mặc định lớn: tính theo cỡ giá trị mặc định.
        let defaulted = format!("query($d: String = \"{big}\") {{ b(x: [{}]) }}", "$d ".repeat(495));
        let answer = graphql(&app, "", &defaulted, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_parts", "{answer}");
        // Dùng một lần thì không bị chặn vì cỡ (lỗi kiểu là chuyện khác).
        let answer =
            graphql(&app, "", "query($v: Boolean) { __typename @skip(if: $v) }", json!({"v": big})).await;
        assert_ne!(first_code(&answer), "graphql_too_many_parts", "{answer}");
        // Fragment toả nhánh (`F1 { ...F0 ...F0 }`…): field gốc tính theo mỗi lần xuất hiện.
        let mut fan = String::from("{ ...F10 } fragment F0 on Query { __typename }");
        for index in 1..=10 {
            fan.push_str(&format!(" fragment F{index} on Query {{ a{index}: __typename ...F{0} ...F{0} }}", index - 1));
        }
        let answer = graphql(&app, "", &fan, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        // Fragment bomb không có field nào (kiểm độc lập lần 5): mỗi lần mở spread tính một bước.
        let mut empty = String::from("{ ...F28 } fragment F0 on Query { ...Missing }");
        for index in 1..=28 {
            empty.push_str(&format!(" fragment F{index} on Query {{ ...F{0} ...F{0} }}", index - 1));
        }
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &empty, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_complex", "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // Chuỗi spread dài: từ chối trước mọi phép đếm đệ quy.
        let mut chain = String::from("{ ...F0 }");
        for index in 0..100 {
            chain.push_str(&format!(" fragment F{index} on Query {{ ...F{} }}", index + 1));
        }
        chain.push_str(" fragment F100 on Query { __typename }");
        let answer = graphql(&app, "", &chain, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");
        // Field lạ: lỗi không kèm gợi ý "Did you mean" (tốn CPU theo số field của kiểu).
        let answer = graphql(&app, "", "{ kernel_list_record_typez { nodes { id } } }", json!({})).await;
        assert!(!answer.to_string().contains("Did you mean"), "{answer}");

        // Dưới trần nhưng mỗi directive lạ là một lỗi: chỉ 50 lỗi đầu, rồi một lỗi báo phần bị lược.
        let unknown =
            format!("{{ kernel_list_record_types {} {{ nodes {{ kind }} }} }}", "@nope ".repeat(300));
        let answer = graphql(&app, "", &unknown, json!({})).await;
        let errors = answer["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 51, "{answer}");
        let last = &errors[50];
        assert_eq!(last["extensions"]["code"], "graphql_too_many_errors", "{answer}");
        assert!(last["message"].as_str().unwrap().contains("250"), "{last}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_token_truoc_khi_parse() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_GRAPHQL_MAX_BODY_BYTES", "262144")
            .build()
            .await
            .unwrap();
        // Thân lớn toàn dấu ngoặc ngắn: từ chối trước khi parse.
        let many = format!("{{ b(x: [{}]) }}", "[]".repeat(40_000));
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_tokens", "{answer}");
        assert_eq!(answer["errors"].as_array().map(Vec::len), Some(1), "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // Chuỗi khối không đóng: từ chối trước khi parse, một lượt quét.
        let unclosed = format!("{{ a }} {}", "\\\"\"\"".repeat(25_000));
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &unclosed, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(answer.to_string().contains("block string"), "{answer}");
        let answer = graphql(&app, "", "{ a(x: [\"\"\"x\"]) }", json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(answer.to_string().contains("block string"), "{answer}");
        // Lỗi cú pháp thường: vẫn một lỗi, có vị trí.
        let answer = graphql(&app, "", "{ a(", json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(
            answer["errors"][0]["locations"].as_array().is_some_and(|list| !list.is_empty()),
            "{answer}"
        );
        // Dưới trần thì đi tiếp tới các bước kiểm sau.
        let fewer = format!("{{ b(x: [{}]) }}", "[]".repeat(30_000));
        let answer = graphql(&app, "", &fewer, json!({})).await;
        assert_ne!(first_code(&answer), "graphql_too_many_tokens", "{answer}");
    })
    .await
    .unwrap();
}
