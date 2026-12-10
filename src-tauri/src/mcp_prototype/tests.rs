use super::*;

pub(super) fn fixture(root: &Path) -> SessionTools {
    let recordings = root.join("recordings");
    fs::create_dir(&recordings).unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let config = config::AppConfig {
        sources: crate::sessions::codex_roots_config(&[recordings]),
        ..Default::default()
    };
    SessionTools {
        store: Arc::new(Mutex::new(SessionStore::with_index(
            &config,
            IndexCache::open_isolated(&root.join("index.sqlite")).unwrap(),
        ))),
        range: None,
        desktop: None,
        redactions: Vec::new(),
        standalone: Some(StandaloneIndex {
            project,
            indexed_at: None,
            _cache_lock: File::create(root.join("writer.lock")).unwrap(),
        }),
    }
}

#[test]
fn 脱敏保留云区域和请求路径并遮盖凭据与本地路径() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = fixture(dir.path());
    tools.redactions = vec![Regex::new("custom-value").unwrap()];
    let public = "asia-east1 asian_example ASIA-EAST1 https://example.com/Users/123 GET /home/dashboard token_count=42 access_token_ttl=3600";
    assert_eq!(tools.redact(public), public);
    assert_eq!(
        tools.redact("https://example.com/Users/123?token=demo-secret"),
        "https://example.com/Users/123?[redacted]"
    );
    assert_eq!(
        tools.redact(
            r#"file="/Users/alice/project" /home/alice/a ~/b c:\work\example \\host\share"#
        ),
        r#"file="[redacted]" [redacted] [redacted] [redacted] [redacted]"#
    );
    assert_eq!(
        tools.redact("TOKEN=fixture Bearer example ASIA01234567ABCDEFGH custom-value"),
        "[redacted] [redacted] [redacted] [redacted]"
    );
    assert_eq!(
        tools.redact(r#"截断标题 {"password":"first second ..."#),
        "截断标题 {[redacted]"
    );
    assert_eq!(
        tools.redact("-----begin private key-----\nfixture\n-----end private key-----\nvisible"),
        "[redacted]\nvisible"
    );
}

#[test]
fn 标准输入输出初始化门禁和旧版响应格式() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = fixture(dir.path());
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let mut version = None;
    assert_eq!(
        dispatch(&list, &mut tools, Protocol::Stdio(&mut version)).unwrap()["error"]["code"],
        -32002
    );
    let init = json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":LEGACY_STDIO_PROTOCOL}});
    assert_eq!(
        dispatch(&init, &mut tools, Protocol::Stdio(&mut version)).unwrap()["result"]["protocolVersion"],
        LEGACY_STDIO_PROTOCOL
    );
    let response = dispatch(&list, &mut tools, Protocol::Stdio(&mut version)).unwrap();
    let definitions = response["result"]["tools"].as_array().unwrap();
    assert_eq!(definitions.len(), 3);
    assert!(
        definitions
            .iter()
            .all(|tool| tool.get("outputSchema").is_none())
    );
    for protocol in [
        LEGACY_STDIO_PROTOCOL,
        DEFAULT_HTTP_PROTOCOL,
        "2025-06-18",
        "2025-11-25",
    ] {
        let data = json!({"total": 1});
        let result = tool_result(data.clone(), Some(protocol));
        assert_eq!(
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
            data
        );
        assert_eq!(
            result.get("structuredContent"),
            if matches!(protocol, "2025-06-18" | "2025-11-25") {
                Some(&data)
            } else {
                None
            }
        );
    }
}

#[test]
fn 无状态_http_按请求版本声明结构化输出() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = fixture(dir.path());
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let legacy = dispatch(&list, &mut tools, Protocol::Http(DEFAULT_HTTP_PROTOCOL)).unwrap();
    assert!(
        legacy["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool.get("outputSchema").is_none())
    );

    for version in ["2025-06-18", "2025-11-25"] {
        let response = dispatch(&list, &mut tools, Protocol::Http(version)).unwrap();
        let definitions = response["result"]["tools"].as_array().unwrap();
        for (tool, required) in definitions.iter().zip([
            json!(["next_cursor", "scanning", "sessions", "total"]),
            json!(["next_cursor", "scanning", "sessions", "total"]),
            json!(["messages", "scanning", "session", "target_ordinal"]),
        ]) {
            assert_eq!(tool["outputSchema"]["type"], "object");
            assert_eq!(tool["outputSchema"]["required"], required);
        }
        assert_eq!(
            definitions[1]["outputSchema"].pointer(
                "/properties/sessions/items/properties/hits/items/properties/citation/required"
            ),
            Some(&json!([
                "match_offset",
                "message_key",
                "ordinal",
                "revision",
                "session_key"
            ])),
        );
    }
}

#[test]
fn 列表标题搜索片段和引用正文都遮盖带引号的凭据() {
    for (assignment, secrets, expected_redactions) in [
        (
            r#"{"password":"first \"second\" third","token":"demo value"} password='four five'"#,
            &["first", "second", "third", "demo value", "four", "five"][..],
            3,
        ),
        (
            r#"{"access_token":"oauth-access"}"#,
            &["oauth-access"][..],
            1,
        ),
        ("refresh_token='oauth refresh'", &["oauth refresh"][..], 1),
        (
            r#"{"client_secret":"oauth client"}"#,
            &["oauth client"][..],
            1,
        ),
        ("API_TOKEN=fixture-api", &["fixture-api"][..], 1),
    ] {
        assert_mcp_credential_redaction(assignment, secrets, expected_redactions);
    }
}

fn assert_mcp_credential_redaction(assignment: &str, secrets: &[&str], expected_redactions: usize) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut tools = fixture(&root);
    let message = format!("fixturequery {assignment}");
    let cwd = &tools.standalone.as_ref().unwrap().project;
    let stamp = "2026-11-28T10:00:00Z";
    let mut file = File::create(root.join("recordings/credentials.jsonl")).unwrap();
    for record in [
        json!({"timestamp":stamp,"type":"session_meta","payload":{"id":"credentials","cwd":cwd}}),
        json!({"timestamp":stamp,"type":"event_msg","payload":{"type":"user_message","message":message}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }

    let workspace = || Ok(WorkspaceSnapshot::default());
    let list = tools.call("list_sessions", json!({}), workspace).unwrap();
    let search = tools
        .call(
            "search_sessions",
            json!({"query":"fixturequery"}),
            workspace,
        )
        .unwrap();
    let hit = &search["sessions"][0]["hits"][0];
    let context = tools
        .call("get_session_context", hit["citation"].clone(), workspace)
        .unwrap();
    for output in [
        &list["sessions"][0]["title"],
        &search["sessions"][0]["title"],
        &hit["snippet"],
        &context["messages"][0]["text"],
    ] {
        let output = output.as_str().unwrap();
        assert!(output.contains("fixturequery"), "{output}");
        assert_eq!(
            output.matches("[redacted]").count(),
            expected_redactions,
            "{output}"
        );
        for secret in secrets {
            assert!(!output.contains(secret), "{output}");
        }
    }
}

#[test]
fn 长消息引用围绕命中位置截取正文() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut tools = fixture(&root);
    let cwd = &tools.standalone.as_ref().unwrap().project;
    let stamp = "2026-11-28T10:00:00Z";
    let message = format!(
        "开头 password=\"{}\" {} 前文 FixtureQuery 后文 password=\"fixture secret\" {}",
        "旧凭据".repeat(750),
        "测".repeat(66_000),
        "尾".repeat(1_200)
    );
    let mut file = File::create(root.join("recordings/long.jsonl")).unwrap();
    for record in [
        json!({"timestamp":stamp,"type":"session_meta","payload":{"id":"long","cwd":cwd}}),
        json!({"timestamp":stamp,"type":"event_msg","payload":{"type":"user_message","message":message}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }

    let workspace = || Ok(WorkspaceSnapshot::default());
    let search = tools
        .call(
            "search_sessions",
            json!({"query":"fixturequery"}),
            workspace,
        )
        .unwrap();
    let hit = &search["sessions"][0]["hits"][0];
    let passage = "前文 FixtureQuery 后文";
    assert!(hit["snippet"].as_str().unwrap().contains(passage));
    assert_eq!(
        hit["citation"]["match_offset"],
        message.find("FixtureQuery").unwrap()
    );
    let context = tools
        .call("get_session_context", hit["citation"].clone(), workspace)
        .unwrap();
    let text = context["messages"][0]["text"].as_str().unwrap();
    assert!(text.contains(passage), "{text}");
    assert!(text.contains("[redacted]"), "{text}");
    assert!(!text.contains("fixture secret"), "{text}");
    assert!(text.chars().count() <= 1_002);

    let hidden = tools
        .call(
            "search_sessions",
            json!({"query":"fixture secret"}),
            workspace,
        )
        .unwrap();
    let hit = &hidden["sessions"][0]["hits"][0];
    assert!(hit["snippet"].as_str().unwrap().contains("[redacted]"));
    assert!(!hit.to_string().contains("fixture secret"));
}

#[test]
fn 搜索隔离项目并过滤工具消息且回退会使引用失效() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut tools = fixture(&root);
    let sibling = root.join("sibling");
    fs::create_dir(&sibling).unwrap();
    let transcript = root.join("recordings");
    let stamp = "2026-11-28T10:00:00Z";
    for (id, cwd) in [
        ("inside", &tools.standalone.as_ref().unwrap().project),
        ("outside", &sibling),
    ] {
        let mut file = File::create(transcript.join(format!("{id}.jsonl"))).unwrap();
        for record in [
            json!({"timestamp":stamp,"type":"session_meta","payload":{"id":id,"cwd":cwd}}),
            json!({"timestamp":stamp,"type":"event_msg","payload":{"type":"user_message","message":"fixturequery"}}),
            json!({"timestamp":stamp,"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"fixturequery toolfixture"}}),
            json!({"timestamp":stamp,"type":"event_msg","payload":{"type":"agent_message","message":"answerfixture"}}),
        ] {
            writeln!(file, "{record}").unwrap();
        }
    }
    let workspace = || Ok(WorkspaceSnapshot::default());
    let result = tools
        .call(
            "search_sessions",
            json!({"query":"fixturequery"}),
            workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(result["sessions"][0]["session_key"], "codex:inside");
    let hits = result["sessions"][0]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    let citation = &hits[0]["citation"];
    let raw = tools
        .lock_store()
        .unwrap()
        .search_context(
            "codex:inside",
            citation["ordinal"].as_i64().unwrap(),
            None,
            "",
        )
        .unwrap();
    assert!(raw.to_string().contains("toolfixture"));
    let result = tools
        .call("get_session_context", citation.clone(), workspace)
        .unwrap();
    let roles = result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|msg| msg["role"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(roles, ["user", "assistant"]);

    let mut file = File::options()
        .append(true)
        .open(transcript.join("inside.jsonl"))
        .unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}})
    )
    .unwrap();
    tools.standalone.as_mut().unwrap().indexed_at = None;
    let error = tools
        .call("get_session_context", citation.clone(), workspace)
        .unwrap_err();
    assert!(error.contains("引用已失效"), "{error}");
}

#[test]
fn 桌面范围跨项目复用索引且限制每条消息与引用的日期() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let fixture = fixture(&root);
    let zone = jiff::tz::TimeZone::system();
    let stamp = |day| {
        jiff::civil::date(2026, 11, day)
            .at(12, 0, 0, 0)
            .to_zoned_datetime(zone.clone())
            .unwrap()
            .timestamp()
            .to_string()
    };
    for (id, messages) in [
        (
            "first",
            vec![
                (25, "outsidefixture"),
                (26, "crossfixture"),
                (27, "endfixture"),
                (28, "futurefixture"),
            ],
        ),
        ("second", vec![(26, "crossfixture")]),
        ("older", vec![(25, "crossfixture")]),
    ] {
        let mut file = File::create(root.join("recordings").join(format!("{id}.jsonl"))).unwrap();
        let cwd = root.join(id);
        writeln!(
            file,
            "{}",
            json!({
                "timestamp":stamp(messages[0].0),"type":"session_meta","payload":{"id":id,"cwd":cwd}
            })
        )
        .unwrap();
        for (day, message) in messages {
            writeln!(file, "{}", json!({
                "timestamp":stamp(day),"type":"event_msg","payload":{"type":"user_message","message":message}
            })).unwrap();
        }
    }
    fixture.lock_store().unwrap().refresh().unwrap();
    let range = |from: &str, to: &str| ActivityRange::Custom {
        from: from.into(),
        to: to.into(),
    };
    let config = Arc::new(Mutex::new(config::AppConfig::default()));
    let progress = Arc::new(Mutex::new(json!({"phase": "indexing"})));
    let mut tools = SessionTools::desktop(
        fixture.store.clone(),
        range("2026-11-26", "2026-11-27"),
        config.clone(),
        progress.clone(),
    );
    let workspace = || Ok(WorkspaceSnapshot::default());
    let list = tools.call("list_sessions", json!({}), workspace).unwrap();
    assert_eq!(list["total"], 2);
    assert_eq!(list["scanning"], true);
    let search = |tools: &mut SessionTools, query| {
        tools
            .call("search_sessions", json!({"query":query}), workspace)
            .unwrap()
    };
    let miss = search(&mut tools, "outsidefixture");
    assert_eq!(miss["total"], 0);
    assert_eq!(miss["scanning"], true);
    *progress.lock().unwrap() = json!({"phase": "ready"});
    assert_eq!(search(&mut tools, "futurefixture")["total"], 0);
    assert_eq!(search(&mut tools, "crossfixture")["total"], 2);
    let end = search(&mut tools, "endfixture");
    assert_eq!(end["scanning"], false);
    let citation = end["sessions"][0]["hits"][0]["citation"].clone();
    let context = tools
        .call("get_session_context", citation.clone(), workspace)
        .unwrap();
    let texts: Vec<_> = context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["crossfixture", "endfixture"]);

    config.lock().unwrap().export_redaction = ExportRedaction::parse(
        json!({"enabled": true, "patterns": ["crossfixture", "endfixture"]}),
    )
    .unwrap();
    let list = tools.call("list_sessions", json!({}), workspace).unwrap();
    assert!(!list.to_string().contains("crossfixture"));
    assert!(list.to_string().contains("[redacted]"));
    let end = search(&mut tools, "endfixture");
    let snippet = &end["sessions"][0]["hits"][0]["snippet"];
    assert_eq!(snippet, "[redacted]");
    let context = tools
        .call("get_session_context", citation.clone(), workspace)
        .unwrap();
    assert_eq!(context["messages"][1]["text"], "[redacted]");
    config.lock().unwrap().export_redaction.enabled = false;
    assert_eq!(
        search(&mut tools, "endfixture")["sessions"][0]["hits"][0]["snippet"],
        "endfixture"
    );

    *progress.lock().unwrap() = json!({"phase": "error", "error": "/fixture/private"});
    assert!(
        tools
            .call("search_sessions", json!({"query":"endfixture"}), workspace)
            .unwrap_err()
            .contains("全文索引构建失败")
    );
    *progress.lock().unwrap() = json!({"phase": "ready"});
    let mut narrower = SessionTools::desktop(
        fixture.store,
        range("2026-11-26", "2026-11-26"),
        config,
        progress,
    );
    assert!(
        narrower
            .call("get_session_context", citation, workspace)
            .unwrap_err()
            .contains("引用已失效")
    );
}

#[test]
fn 最近天数按本地自然日含今天计算() {
    let today = jiff::civil::date(2026, 12, 3);
    let query = ActivityRange::default().query(today).unwrap();
    assert_eq!(query["activity_from"], "2026-11-27");
    assert_eq!(query["activity_to"], "2026-12-03");
    assert!(ActivityRange::Recent { days: 0 }.query(today).is_err());
}
