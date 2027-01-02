use std::io::Write;

pub(super) const TEST_IMAGE: &str = "data:image/png;base64,iVBORw0KGgo=";
pub(super) const TEST_IMAGE_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n";

#[test]
fn codebuddy和qoder同名会话独立只读且排除附属文件() {
    let dir = tempdir().unwrap();
    let mut config = codex_roots_config(&[]);
    for (kind, question, answer) in [
        (
            "codebuddy",
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"检查代码"}],"timestamp":1793967347000_i64}),
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"代码正常"}]}),
        ),
        (
            "qoder",
            json!({"type":"user","sessionId":"same","message":{"role":"user","content":"检查项目"},"timestamp":"2026-11-01T00:00:00Z"}),
            json!({"type":"assistant","sessionId":"same","message":{"role":"assistant","content":[{"type":"text","text":"项目正常"}]}}),
        ),
    ] {
        let home = dir.path().join(kind);
        let project = home.join("projects/demo");
        std::fs::create_dir_all(project.join("same")).unwrap();
        let body = format!("{question}\n{answer}\n");
        for path in [
            "same.jsonl",
            "same.file-rollback.ndjson",
            "same/state.json",
            "same/nested.jsonl",
        ] {
            std::fs::write(project.join(path), &body).unwrap();
        }
        std::fs::write(project.join("empty.jsonl"), "{}").unwrap();
        if kind == "codebuddy" {
            config.codebuddy = Some(vec![home.display().to_string()]);
        } else {
            config.qoder = Some(vec![home.join("projects").display().to_string()]);
            let cn = dir.path().join(".qoder-cn");
            std::fs::create_dir_all(cn.join("projects/demo")).unwrap();
            std::fs::write(cn.join("projects/demo/same.jsonl"), &body).unwrap();
            config.qoder_cn = Some(vec![cn.display().to_string()]);
        }
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 3);
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    for (kind, count) in [("qoder", 2), ("codebuddy", 1)] {
        let query = HashMap::from([
            ("source_kind".into(), kind.into()),
            ("q".into(), "正常".into()),
        ]);
        assert_eq!(store.search(&query, &workspace).unwrap()["total"], count);
    }
    for (key, text) in [
        ("codebuddy:same", "代码正常"),
        ("qoder:same", "项目正常"),
        ("qoder_cn:same", "项目正常"),
    ] {
        let summary = store.summary_for_key(key).unwrap();
        assert_eq!(summary["source_read_only"], true);
        assert_eq!(summary["message_count"], 2);
        assert!(crate::resume::session_resume_supported(&summary));
        let detail = store.detail(key).unwrap();
        assert_eq!(detail["conversation_messages"][1]["text"], text);
        let export = store.prepare_export(key).unwrap().read(&workspace).unwrap();
        assert_eq!(
            export["conversation_messages"],
            detail["conversation_messages"]
        );
        assert_eq!(
            store
                .delete_session_with_backup(key, |_, _, _| panic!("不应写入"))
                .unwrap_err()
                .code,
            crate::error::ApiError::READ_ONLY_SOURCE
        );
    }
}

#[cfg(feature = "mcp-prototype")]
#[test]
fn mcp分别检测workbuddy国内版和国际版目录() {
    let dir = tempdir().unwrap();
    let mut config = codex_roots_config(&[]);
    let ai = dir.path().join(".workbuddy-ai");
    let cn = dir.path().join(".workbuddy");
    config.workbuddy = Some(vec![cn.display().to_string(), ai.display().to_string()]);
    let store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    std::fs::create_dir(&ai).unwrap();
    assert_eq!(
        store.available_mcp_sources(),
        std::collections::BTreeSet::from(["workbuddy_ai".into()])
    );
    std::fs::create_dir(&cn).unwrap();
    assert_eq!(
        store.available_mcp_sources(),
        std::collections::BTreeSet::from(["workbuddy_ai".into(), "workbuddy".into()])
    );
}

#[test]
fn qoder桌面版按序读取两种消息且不覆盖同名命令行会话() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("main.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(r#"create table chat_sessions(session_id text primary key,title text,cwd text,created_at integer,updated_at integer,archived integer,deleted_at integer,registration_json text,session_kind text);
 create table chat_session_messages(session_id text, turn_id text,message_id text,role text,payload_json text,created_at integer,payload_schema_version integer,sequence integer);
 insert into chat_sessions values ('same','桌面测试','/demo',1760514473000,1760514480000,0,null,null,'standard'),
 ('deleted','已删除','',0,0,0,1,null,'standard'),('side','旁支','',0,0,0,null,null,'sideChat');
 insert into chat_session_messages values ('same','t','b','assistant','{"parts":[{"type":"text","text":"第一段"},{"type":"tool","text":"跳过"},{"type":"text","text":"第二段"}]}',1760514473000,2,2),
 ('same','t','a',null,'{"role":"user","text":"旧版提问"}',1760514473000,1,1);"#).unwrap();
    db.execute(
        "insert into chat_session_messages values ('same','t','img','user',?1,1760514474000,2,3)",
        [json!({"parts":[{"type":"image_url","image_url":{"url":TEST_IMAGE}}]}).to_string()],
    )
    .unwrap();
    let project = dir.path().join("projects/demo");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("same.jsonl"),r#"{"type":"user","sessionId":"same","message":{"role":"user","content":"终端提问"},"timestamp":"2026-11-01T00:00:00Z"}"#).unwrap();
    let mut config = codex_roots_config(&[]);
    config.qoder_desktop = Some(vec![path.display().to_string()]);
    config.qoder = Some(vec![dir.path().display().to_string()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 2);
    let key = "qoder_desktop:same";
    let summary = store.summary_for_key(key).unwrap();
    assert_eq!(summary["source_read_only"], true);
    assert!(!crate::resume::session_resume_supported(&summary));
    assert!(crate::resume::session_resume_supported(
        &store.summary_for_key("qoder:same").unwrap()
    ));
    let detail = store.detail(key).unwrap();
    assert_eq!(detail["conversation_messages"][0]["text"], "旧版提问");
    assert_eq!(detail["conversation_messages"][1]["text"], "第一段\n第二段");
    let image = &detail["conversation_messages"][2];
    assert_eq!(image["text"], "[image]");
    assert!(!detail.to_string().contains(TEST_IMAGE));
    assert_eq!(
        store
            .read_attachment(key, &image["attachments"][0]["locator"])
            .unwrap()["data_url"],
        TEST_IMAGE
    );
    let query = HashMap::from([
        ("source_kind".into(), "qoder".into()),
        ("q".into(), "提问".into()),
    ]);
    assert_eq!(
        store
            .search(&query, &crate::workspace::WorkspaceSnapshot::default())
            .unwrap()["total"],
        2
    );
    db.execute_batch(r#"
        insert into chat_sessions values ('broken','异常消息','/demo',1760514473000,1760514480000,0,null,null,'standard');
        insert into chat_session_messages values
            ('broken','t','c','user',null,1760514473000,2,1),
            ('broken','t','d','assistant','{bad json',1760514473001,2,2),
            ('broken','t','e','assistant','{"text":"未知格式不能显示"}',1760514473002,3,3),
            ('broken','t','f','tool','{"parts":[{"type":"text","text":"工具输出"}]}',1760514473003,2,4),
            ('broken','t','g','assistant','{"parts":[{"type":"text","text":"后续正常回答"}]}',1760514473004,2,5);
    "#).unwrap();
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 3);
    assert_eq!(
        store.detail(key).unwrap()["conversation_messages"],
        detail["conversation_messages"]
    );
    let broken = store.detail("qoder_desktop:broken").unwrap();
    let messages = broken["conversation_messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert!(messages[..3].iter().all(|m| m["text"] == "[正文不可用]"));
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["text"], "工具输出");
    assert_eq!(messages[4]["text"], "后续正常回答");
    assert!(!broken.to_string().contains("未知格式不能显示"));
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("qoder_desktop:broken")
        .unwrap()
        .read(&workspace)
        .unwrap();
    assert_eq!(
        export["conversation_messages"],
        broken["conversation_messages"]
    );
    let query = HashMap::from([("q".into(), "后续正常回答".into())]);
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);
    db.execute("drop table chat_session_messages", []).unwrap();
    let source = store
        .sources
        .iter()
        .find(|s| s.kind == "qoder_desktop")
        .unwrap();
    assert!(super::qoder_db::parse_source(source).is_err());
}

#[test]
fn 回归_omp同名会话按配置隔离并可从缓存恢复() {
    let dir = tempdir().unwrap();
    let mut roots = codex_roots_config(&[]);
    let mut paths = Vec::new();
    for (profile, root) in [
        ("main", "agent/sessions"),
        ("work", "profiles/work/agent/sessions"),
        ("lab", "profiles/lab/sessions"),
    ] {
        let root = dir.path().join(root);
        std::fs::create_dir_all(root.join("demo")).unwrap();
        let message = json!({"type":"message","message":{"role":"user","content":profile}});
        std::fs::write(
            root.join("demo/shared.jsonl"),
            format!("{{\"type\":\"session\",\"id\":\"shared\"}}\n{message}\n"),
        )
        .unwrap();
        paths.push(root.display().to_string());
    }
    roots.omp = Some(paths);
    let config = crate::config::AppConfig {
        sources: roots,
        ..Default::default()
    };
    let db = dir.path().join("index.db");
    for _ in 0..2 {
        let mut store = SessionStore::with_index(&config, crate::cache::IndexCache::open_at(&db));
        store.refresh().unwrap();
        assert_eq!(store.records.len(), 3);
        assert!(store.resolve_record_key("shared").is_none());
        for (profile, key) in [
            ("main", "omp:shared"),
            ("work", "omp:work:shared"),
            ("lab", "omp:lab:shared"),
        ] {
            let detail = store.detail(key).unwrap();
            assert_eq!(detail["summary"]["_key"], key);
            assert_eq!(detail["summary"]["id"], "shared");
            assert_eq!(detail["conversation_messages"][0]["text"], profile);
        }
    }
}

#[test]
fn qoder_ide只读合并问答并跟踪写前日志() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("local.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut config = codex_roots_config(&[]);
    config.qoder_ide = Some(vec![path.display().to_string()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::open_at(&dir.path().join("index.db")),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert!(store.summaries.is_empty());
    db.execute_batch("pragma journal_mode=wal; pragma wal_autocheckpoint=0;
 create table chat_session(session_id text primary key,session_title text,project_uri text,gmt_create integer,gmt_modified integer);
 create table chat_message(id text primary key,session_id text,request_id text,role text,content text,gmt_create integer);
 create table chat_record(request_id text primary key,session_id text,question text,answer text,gmt_create integer,gmt_modified integer);
 insert into chat_session values('same','检查项目','file:///demo%20app',1760514473000,1760514480000);
 insert into chat_record values('r','same','重复提问','补充回答',1760514473000,1760514475000);
 insert into chat_message values(1,'same','r','user','原始提问',1760514473000);
 insert into chat_message values(2,'same','r','assistant',hex(zeroblob(70)),1760514474000);
 insert into chat_message values(3,'same','next','assistant',hex(zeroblob(70)),1760514480000);
 insert into chat_message values(4,'other','r','assistant','其他会话',1760514480000);").unwrap();
    store.refresh().unwrap();
    let key = "qoder_ide:same";
    let summary = store.summary_for_key(key).unwrap();
    assert_eq!(summary["source_read_only"], true);
    assert!(!crate::resume::session_resume_supported(&summary));
    assert_eq!(summary["message_count"], 3);
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let query = HashMap::from([
        ("source_kind".into(), "qoder".into()),
        ("q".into(), "补充回答".into()),
    ]);
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);
    let detail = store.detail(key).unwrap();
    assert_eq!(detail["conversation_messages"][0]["text"], "原始提问");
    assert_eq!(detail["conversation_messages"][1]["text"], "补充回答");
    assert_eq!(detail["conversation_messages"][2]["text"], "[正文不可用]");
    for excluded in ["重复提问", "其他会话", &"0".repeat(80)] {
        assert!(!detail.to_string().contains(excluded));
    }
    let export = store.prepare_export(key).unwrap().read(&workspace).unwrap();
    assert_eq!(
        export["conversation_messages"],
        detail["conversation_messages"]
    );
    assert_eq!(
        store
            .delete_session_with_backup(key, |_, _, _| panic!("不应写入"))
            .unwrap_err()
            .code,
        crate::error::ApiError::READ_ONLY_SOURCE
    );
    db.execute("update chat_record set answer='更新回答'", [])
        .unwrap();
    store.refresh().unwrap();
    assert_eq!(
        store.detail(key).unwrap()["conversation_messages"][1]["text"],
        "更新回答"
    );
    db.execute(
        "update chat_message set content=?1 where id='1'",
        [json!([
            {"type":"text","text":"原始提问"},
            {"type":"image","url":TEST_IMAGE},
            {"type":"image","url":"https://example.invalid/a.png"}
        ])
        .to_string()],
    )
    .unwrap();
    store.refresh().unwrap();
    let updated = store.detail(key).unwrap();
    let message = &updated["conversation_messages"][0];
    assert_eq!(message["text"], "原始提问");
    assert!(!updated.to_string().contains(TEST_IMAGE));
    assert_eq!(message["attachments"].as_array().unwrap().len(), 1);
    let locator = &message["attachments"][0]["locator"];
    assert_eq!(
        store.read_attachment(key, locator).unwrap()["data_url"],
        TEST_IMAGE
    );
    db.execute("update chat_message set content='[]' where id='1'", [])
        .unwrap();
    assert!(store.read_attachment(key, locator).is_err());
    let remote =
        json!([{"type":"image_url","image_url":{"url":"https://example.invalid/hiddenimage"}}])
            .to_string();
    db.execute("update chat_message set content=?1 where id='1'", [&remote])
        .unwrap();
    db.execute("update chat_record set answer=?1", [&remote])
        .unwrap();
    store.refresh().unwrap();
    let detail = store.detail(key).unwrap();
    assert_eq!(detail["conversation_messages"][0]["text"], "[image]");
    assert_eq!(detail["conversation_messages"][1]["text"], "[image]");
    assert!(!detail.to_string().contains("hiddenimage"));
    let query = HashMap::from([("q".into(), "hiddenimage".into())]);
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
    assert!(
        !store
            .prepare_export(key)
            .unwrap()
            .read(&workspace)
            .unwrap()
            .to_string()
            .contains("hiddenimage")
    );
    db.execute("drop table chat_message", []).unwrap();
    let source = store
        .sources
        .iter()
        .find(|s| s.kind == "qoder_ide")
        .unwrap();
    assert!(super::qoder_db::parse_source(source).is_err());
}

#[test]
fn minimax_code会话从展示库进入列表搜索详情和导出() {
    let directory = tempdir().unwrap();
    let database = super::minimax_code::database_path(directory.path());
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "pragma journal_mode = wal;
         pragma wal_autocheckpoint = 0;
         create table local_runtime_sessions (
            session_id text primary key, workspace_dir text, title text, created_at_ms integer,
            updated_at_ms integer not null, archived integer not null default 0,
            extra_data_json text not null default '{}', columnar_version integer not null default 3,
            visibility text not null default 'visible', parent_session_id text,
            session_kind text not null default 'conversation'
         );
         create table local_runtime_message_rows (
            id integer primary key autoincrement, session_id text not null, msg_id text not null,
            role text, source text, source_context_json text, created_at_ms integer not null,
            data_json text not null, unique(session_id, msg_id)
         );
         insert into local_runtime_sessions
            (session_id, workspace_dir, title, created_at_ms, updated_at_ms, archived, extra_data_json)
         values ('sample', '/example/project', '迁移检查', 1760514473000, 1760514480000, 1,
                 '{\"effectiveModel\":\"minimax/MiniMax-M2\"}');
         insert into local_runtime_sessions (session_id, updated_at_ms, visibility)
         values ('hidden', 1760514473000, 'hidden'), ('empty', 1760514473000, 'visible');
         insert into local_runtime_sessions (session_id, updated_at_ms, parent_session_id)
         values ('child', 1760514473000, 'sample');",
    )
    .unwrap();
    let insert_message = |session: &str, payload: Value| {
        db.execute(
            "insert into local_runtime_message_rows
             (session_id, msg_id, role, created_at_ms, data_json) values (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                session,
                payload["msg_id"].as_str().unwrap(),
                payload["role"].as_str().unwrap(),
                1_760_514_473_000_i64,
                payload.to_string(),
            ],
        )
        .unwrap();
    };
    let assets = directory.path().join("v2/assets");
    std::fs::create_dir(&assets).unwrap();
    let asset = assets.join("fixture.png");
    std::fs::write(&asset, TEST_IMAGE_BYTES).unwrap();
    insert_message(
        "sample",
        json!({
            "msg_id":"u1","role":"user","msg_content":"检查项目","attachments":[
                {"type":"image","mime_type":"image/png","data_url":TEST_IMAGE},
                {"meta":{"attachmentType":"image","mimeType":"image/png"},"local":{"filePath":asset,"assetId":"asset-1"}}
            ]
        }),
    );
    insert_message(
        "sample",
        json!({
            "msg_id":"a1","role":"assistant","msgContent":"sample-answer","thinking_content":"核对输入",
            "tool_calls":[{
                "tool_name":"read_file","tool_call_id":"call-1","tool_call_status":3,
                "tool_call_args":"{\"path\":\"notes.md\"}","tool_call_result_data":"sample-tool-error"
            }]
        }),
    );
    insert_message(
        "sample",
        json!({"msg_id":"u2","role":"user","msg_content":"rewind-only-needle"}),
    );
    insert_message(
        "sample",
        json!({"msg_id":"queued","role":"user","kind":"undelivered_user","msg_content":"undelivered-message-needle"}),
    );
    for session in ["hidden", "child"] {
        insert_message(
            session,
            json!({"msg_id":"u1","role":"user","msg_content":"private-child-needle"}),
        );
    }

    let mut config = codex_roots_config(&[]);
    config.minimax_code = Some(vec![directory.path().to_string_lossy().into_owned()]);
    let cache_path = directory.path().join("allsessions-cache.sqlite");
    let build_store = || SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config.clone(),
        index_cache: crate::cache::IndexCache::open_at(&cache_path),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut store = build_store();
    let key = "minimax_code:sample";
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let search = |store: &SessionStore, query: &str| {
        store
            .search(&HashMap::from([("q".into(), query.into())]), &workspace)
            .unwrap()["total"]
            .clone()
    };
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 1);
    let summary = &store.summaries[0];
    assert_eq!(summary["_key"], key);
    assert_eq!(summary["title"], "迁移检查");
    assert_eq!(summary["cwd"], "/example/project");
    assert_eq!(summary["model_provider"], "minimax");
    assert_eq!(summary["archived"], true);
    assert_eq!(summary["source_read_only"], true);
    assert!(crate::resume::session_resume_supported(summary));
    assert_eq!(search(&store, "sample-answer"), 1);
    assert_eq!(search(&store, "private-child-needle"), 0);
    assert_eq!(search(&store, "undelivered-message-needle"), 0);
    assert_eq!(search(&store, "rewind-only-needle"), 1);

    let detail = store.detail(key).unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(messages[1]["source_subtype"], "thinking");
    assert_eq!(messages[3]["tool_call_id"], "call-1");
    assert_eq!(messages[4]["text"], "sample-tool-error");
    assert_eq!(messages[4]["is_error"], true);
    assert_eq!(detail["raw_events"][1]["payload"]["msg_id"], "a1");
    assert_eq!(messages[0]["attachments"].as_array().unwrap().len(), 2);
    for attachment in messages[0]["attachments"].as_array().unwrap() {
        assert_eq!(
            store.read_attachment(key, &attachment["locator"]).unwrap()["data_url"],
            TEST_IMAGE
        );
    }
    let mut foreign = messages[0]["attachments"][0]["locator"].clone();
    foreign["row_id"] = json!(2);
    assert!(store.read_attachment(key, &foreign).is_err());
    let message_key = messages[0]["_message_key"].as_str().unwrap();
    assert_eq!(
        store
            .delete_session_with_backup(key, |_, _, _| panic!("只读来源不应开始备份"))
            .unwrap_err()
            .code,
        crate::error::ApiError::READ_ONLY_SOURCE,
    );
    assert_eq!(
        store
            .delete_message(key, message_key, None)
            .unwrap_err()
            .code,
        crate::error::ApiError::READ_ONLY_SOURCE,
    );
    let export = store.prepare_export(key).unwrap().read(&workspace).unwrap();
    assert_eq!(
        export["conversation_messages"],
        detail["conversation_messages"]
    );

    let mut warmed = build_store();
    warmed.warm_from_cache();
    assert_eq!(warmed.summaries[0]["_key"], key);
    assert!(warmed.detail(key).is_ok());

    db.execute(
        "delete from local_runtime_message_rows where msg_id = 'u2'",
        [],
    )
    .unwrap();
    insert_message(
        "sample",
        json!({"msg_id":"u3","role":"user","msg_content":"rewind-replacement-needle"}),
    );
    let wal = database.with_extension("sqlite-wal");
    assert!(wal.is_file());
    assert!(store.refresh_paths(&BTreeSet::from([wal])).unwrap());
    assert_eq!(search(&store, "rewind-only-needle"), 0);
    assert_eq!(search(&store, "rewind-replacement-needle"), 1);
    let detail = store.detail(key).unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(messages[0]["_message_key"], message_key);
    assert_eq!(
        messages.last().unwrap()["text"],
        "rewind-replacement-needle"
    );
}

#[test]
fn hermes显示压缩历史并去重且过滤撤回行() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("state.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("create table sessions (id text primary key, source text, started_at real);
        create table messages (id integer primary key, session_id text, role text, content text, timestamp real, active integer, compacted integer, display_order integer, display_metadata text, message_uid text);
        insert into sessions values ('review', 'cli', 1760514473);
        insert into messages values (1, 'review', 'user', '早期压缩历史', 1760514473, 0, 1, 1, null, null);
        insert into messages values (2, 'review', 'user', '已撤回消息', 1760514480, 0, 0, 2, null, null);
        insert into messages values (3, 'review', 'assistant', '过期压缩副本', 1760514490, 0, 1, 3, null, null);
        insert into messages values (4, 'review', 'assistant', '当前回复', 1760514490, 1, 0, 3, null, null);
        insert into messages values (5, 'review', 'user', '未分配显示位置', 1760514500, 1, 0, null, null, null);
        insert into messages values (6, 'review', 'user', '只供模型查看', 1760514510, 1, 0, 6, '{\"model_only\":true}', null);
        insert into messages values (7, 'review', 'tool', '原始工具输出', 1760514520, 0, 1, 7, null, 'tool-uid');
        insert into messages values (8, 'review', 'tool', '重复工具输出', 1760514520, 1, 0, 8, null, 'tool-uid');
        insert into messages values (9, 'review', 'assistant', '代际显示位置漂移', 1760514530, 0, 1, 9, null, 'drifted');
        insert into messages values (10, 'review', 'assistant', '撤回后不可复现', 1760514540, 0, 1, 10, null, 'rewound');
        insert into messages values (11, 'review', 'assistant', '相同内容但属不同消息', 1760514550, 1, 0, 11, null, 'other');
        insert into messages values (12, 'review', 'assistant', '代际显示位置漂移', 1760514530, 1, 0, 12, null, 'drifted');
        insert into messages values (13, 'review', 'assistant', '撤回副本正文已改变', 1760514540, 0, 0, 13, null, 'rewound');").unwrap();
    drop(db);
    let source = Source {
        kind: "hermes",
        display_name: "Hermes Agent",
        root: directory.path().into(),
        format: SourceFormat::Hermes,
        archived: false,
    };
    let parsed =
        super::hermes::parse_source(&source, &crate::cache::IndexCache::disabled()).unwrap();
    let session = &parsed.sessions[0];
    assert!(session.search_text.contains("早期压缩历史"));
    assert!(!session.search_text.contains("已撤回消息"));
    assert!(!session.search_text.contains("过期压缩副本"));
    assert!(!session.search_text.contains("只供模型查看"));
    assert!(!session.search_text.contains("重复工具输出"));
    assert!(!session.search_text.contains("撤回后不可复现"));
    let mut exported = Vec::new();
    let detail = super::hermes::visit_detail(&source, &session.detail_locator, &mut |message| {
        exported.push(message.clone())
    })
    .unwrap();
    assert_eq!(detail["conversation_messages"], json!(exported));
    assert_eq!(exported[0]["text"], "早期压缩历史");
    assert_eq!(exported[1]["text"], "当前回复");
    assert_eq!(exported[2]["text"], "未分配显示位置");
    assert_eq!(exported[3]["text"], "原始工具输出");
    assert_eq!(exported[4]["text"], "代际显示位置漂移");
    assert_eq!(exported[5]["text"], "相同内容但属不同消息");
    assert_eq!(exported.len(), 6);

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "update messages set content = ?1 where id = 4",
        [format!(
            "\x00json:{}",
            json!({"type":"image_url","image_url":{"url":TEST_IMAGE}})
        )],
    )
    .unwrap();
    let detail = super::hermes::parse_detail(&source, &session.detail_locator).unwrap();
    let image = &detail["conversation_messages"][1];
    assert_eq!(image["text"], "[image]");
    let request = &image["attachments"][0]["locator"];
    assert_eq!(
        super::hermes::read_attachment(&session.detail_locator, request).unwrap()["data_url"],
        TEST_IMAGE
    );
    db.execute("update messages set active = 0 where id = 4", [])
        .unwrap();
    assert!(super::hermes::read_attachment(&session.detail_locator, request).is_err());
    db.execute("update messages set active = 1 where id = 4", [])
        .unwrap();
    db.execute_batch("alter table messages add column display_identity blob;
        alter table messages add column _compressed_summary integer not null default 0;
        update messages set display_identity = x'12' where id in (10, 13);
        update messages set message_uid = null where id in (10, 13);
        insert into messages values (14, 'review', 'user', '同槽独立消息', 1760514560, 1, 0, 1, null, 'different', x'13', 0);
        update messages set message_uid = 'carrier' where id = 1;
        insert into messages values (15, 'review', 'user', '压缩摘要载体', 1760514570, 1, 0, 99, null, 'carrier', x'14', 1);")
        .unwrap();
    let parsed =
        super::hermes::parse_source(&source, &crate::cache::IndexCache::disabled()).unwrap();
    let search = &parsed.sessions[0].search_text;
    assert!(search.contains("同槽独立消息"));
    assert!(search.contains("压缩摘要载体"));
    assert!(!search.contains("早期压缩历史"));
    assert!(!search.contains("撤回后不可复现"));
}

#[test]
fn workbuddy双版本自动发现并隔离相同会话编号() {
    const CHILD: &str = "ALLSESSIONS_WORKBUDDY_TEST_HOME";
    if let Some(home) = std::env::var_os(CHILD) {
        let home = PathBuf::from(home);
        let mut config = codex_roots_config(&[]);
        config.workbuddy = None;
        let (roots, origins) = super::roots::root_lists(&config);
        let default_home = dirs::home_dir().unwrap();
        assert_eq!(
            roots.workbuddy,
            [
                default_home.join(".workbuddy"),
                default_home.join(".workbuddy-ai")
            ]
        );
        assert_eq!(origins["workbuddy"]["origin"], "default");
        // Windows 的系统用户目录不一定随子进程环境改变，扫描仅使用临时副本。
        if default_home != home {
            config.workbuddy = Some(
                roots
                    .workbuddy
                    .iter()
                    .map(|path| home.join(path.file_name().unwrap()).display().to_string())
                    .collect(),
            );
        }
        for folder in [".workbuddy", ".workbuddy-ai"] {
            let project = home.join(folder).join("projects/demo");
            std::fs::create_dir_all(&project).unwrap();
            let record = json!({"type":"message","role":"user","content":[{"type":"input_text","text":format!("<user_query>{folder}</user_query>")}],"timestamp":1793967347000_i64});
            std::fs::write(project.join("same.jsonl"), record.to_string()).unwrap();
        }
        let mut store = SessionStore {
            summaries: Vec::new(),
            records: HashMap::new(),
            sources: Vec::new(),
            sources_config: config.clone(),
            index_cache: crate::cache::IndexCache::open_at(&home.join("cache.sqlite")),
            detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
            scan_diagnostics: ScanDiagnostics::default(),
        };
        for _ in 0..2 {
            store.refresh().unwrap();
            let mut query = HashMap::from([("source_kind".into(), "workbuddy".into())]);
            let workspace = crate::workspace::WorkspaceSnapshot::default();
            assert_eq!(store.list(&query, &workspace)["total"], 2);
            query.insert("q".into(), "workbuddy".into());
            assert_eq!(store.search(&query, &workspace).unwrap()["total"], 2);
            assert_eq!(
                store.diagnostics()["sources"]["workbuddy"]["indexed_sessions"],
                2
            );
            for (key, text) in [
                ("workbuddy:same", ".workbuddy"),
                ("workbuddy_ai:same", ".workbuddy-ai"),
            ] {
                let detail = store.detail(key).unwrap();
                assert_eq!(detail["conversation_messages"][0]["text"], text);
                assert_eq!(detail["summary"]["source_read_only"], true);
            }
        }
        config.workbuddy = Some(vec![
            home.join(".workbuddy-ai/projects").display().to_string(),
        ]);
        let sources = configured_sources(&config);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].kind, "workbuddy_ai");
        config.workbuddy = Some(vec![]);
        assert!(configured_sources(&config).is_empty());
        return;
    }
    let dir = tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sessions::tests::workbuddy双版本自动发现并隔离相同会话编号",
        ])
        .env(CHILD, dir.path())
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .env_remove("WORKBUDDY_SESSIONS_DIR")
        .env_remove("WORKBUDDY_CONFIG_DIR")
        .env_remove("WORKBUDDY_HOME")
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn zcode新版环境变量按上游遍历顺序解析() {
    let vars = [
        ("ZCODE_SESSION_DB_PATH".into(), "first.sqlite".into()),
        ("ZCODE_SESSION_DB".into(), "second.sqlite".into()),
        ("ZCODE_DB".into(), "legacy.sqlite".into()),
    ];
    assert_eq!(
        super::roots::zcode_session_db(vars.clone().into_iter()),
        Some(PathBuf::from("second.sqlite"))
    );
    assert_eq!(
        super::roots::zcode_session_db(vars.into_iter().rev()),
        Some(PathBuf::from("first.sqlite"))
    );
}

#[test]
fn 官方环境变量采用自定义来源根且保留其他项目历史() {
    const CHILD_ROOT: &str = "ALLSESSIONS_SOURCE_ROOTS_TEST_TMP";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let (roots, origins) = super::roots::root_lists(&crate::config::SourceRoots::default());
        assert_eq!(roots.claude, [root.join("claude")]);
        assert_eq!(roots.workbuddy, [root.join("workbuddy")]);
        assert_eq!(roots.zcode, [root.join("new.sqlite")]);
        assert_eq!(origins["workbuddy"]["origin"], "env");
        assert_eq!(origins["zcode"]["origin"], "env");
        let mut custom = codex_roots_config(&[]);
        custom.zcode = Some(vec![root.join("custom.sqlite").display().to_string()]);
        let (configured, _) = super::roots::root_lists(&custom);
        assert_eq!(configured.zcode, [root.join("custom.sqlite")]);
        assert!(configured.workbuddy.is_empty());
        assert_eq!(
            roots.gemini.first(),
            Some(&root.join("gemini-home/.gemini"))
        );
        assert_eq!(origins["claude"]["origin"], "env");
        assert_eq!(origins["gemini"]["origin"], "env");
        if cfg!(target_os = "macos") {
            assert!(
                roots
                    .gemini
                    .contains(&root.join("gemini-home/.cache/.gemini"))
            );
        }
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(roots.omp.contains(&root.join("xdg/omp/sessions")));
            assert!(
                roots
                    .omp
                    .contains(&root.join("xdg/omp/profiles/work/sessions"))
            );
        }
        assert!(
            roots
                .omp
                .iter()
                .any(|path| path.ends_with(".allsessions-source-test/agent/sessions"))
        );
        let mut config = codex_roots_config(&[]);
        config.claude = None;
        let sources = configured_sources(&config);
        let files = super::roots::discover_files(&sources[0]);
        assert!(files.contains(&root.join("claude/projects/named/a.jsonl")));
        assert!(files.contains(&root.join("claude/projects/existing/b.jsonl")));
        return;
    }
    let directory = tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("xdg/omp/profiles/work/sessions")).unwrap();
    for file in [
        "claude/projects/named/a.jsonl",
        "claude/projects/existing/b.jsonl",
    ] {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}\n").unwrap();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sessions::tests::官方环境变量采用自定义来源根且保留其他项目历史",
        ])
        .env(CHILD_ROOT, root)
        .env("CLAUDE_CONFIG_DIR", root.join("claude"))
        .env_remove("WORKBUDDY_SESSIONS_DIR")
        .env("WORKBUDDY_CONFIG_DIR", root.join("workbuddy"))
        .env("WORKBUDDY_HOME", root.join("legacy"))
        .env_remove("ZCODE_SESSION_DB")
        .env("ZCODE_SESSION_DB_PATH", root.join("new.sqlite"))
        .env("ZCODE_DB", "legacy.sqlite")
        .env("CLAUDE_CODE_PROJECT_DIR_NAME", "named")
        .env("GEMINI_CLI_HOME", root.join("gemini-home"))
        .env("XDG_DATA_HOME", root.join("xdg"))
        .env("PI_CONFIG_DIR", ".allsessions-source-test")
        .env_remove("CLAUDE_SESSIONS_DIR")
        .env_remove("GEMINI_SESSIONS_DIR")
        .env_remove("OMP_SESSIONS_DIR")
        .env_remove("OMP_AGENT_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn copilot_home环境变量搬移会话数据根() {
    const CHILD_ROOT: &str = "ALLSESSIONS_COPILOT_HOME_TEST_TMP";
    const CHILD_CASE: &str = "ALLSESSIONS_COPILOT_HOME_TEST_CASE";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let case = std::env::var_os(CHILD_CASE)
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match case.as_str() {
            "home" => {
                let (roots, origins) =
                    super::roots::root_lists(&crate::config::SourceRoots::default());
                assert_eq!(roots.copilot, [root.join("copilot-home/session-state")]);
                assert_eq!(origins["copilot"]["origin"], "env");
                // 扫描回归：COPILOT_HOME 下的合成会话可被完整发现。
                let mut config = codex_roots_config(&[]);
                config.copilot = None;
                let mut store = SessionStore {
                    summaries: Vec::new(),
                    records: HashMap::new(),
                    sources: Vec::new(),
                    sources_config: config,
                    index_cache: crate::cache::IndexCache::disabled(),
                    detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
                    scan_diagnostics: ScanDiagnostics::default(),
                };
                store.refresh().unwrap();
                let detail = store.detail("copilot:fixture").unwrap();
                assert_eq!(detail["summary"]["id"], "fixture");
            }
            "priority" => {
                let (roots, origins) =
                    super::roots::root_lists(&crate::config::SourceRoots::default());
                assert_eq!(roots.copilot, [root.join("sessions-dir")]);
                assert_eq!(origins["copilot"]["origin"], "env");
            }
            "empty" => {
                let (roots, origins) =
                    super::roots::root_lists(&crate::config::SourceRoots::default());
                assert_eq!(origins["copilot"]["origin"], "default");
                assert!(roots.copilot[0].ends_with(std::path::Path::new(".copilot/session-state")));
            }
            _ => unreachable!(),
        }
        return;
    }
    let directory = tempdir().unwrap();
    let root = directory.path();
    let folder = root.join("copilot-home/session-state/fixture");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("events.jsonl"),
        json!({"type":"session.start","data":{"sessionId":"fixture"}}).to_string(),
    )
    .unwrap();
    for (case, copilot_home) in [
        ("home", Some(root.join("copilot-home"))),
        ("priority", Some(root.join("copilot-home"))),
        ("empty", Some("".into())),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "sessions::tests::copilot_home环境变量搬移会话数据根",
            ])
            .env(CHILD_ROOT, root)
            .env(CHILD_CASE, case)
            .env_remove("COPILOT_SESSIONS_DIR");
        match copilot_home {
            Some(path) => {
                command.env("COPILOT_HOME", path);
            }
            None => {
                command.env_remove("COPILOT_HOME");
            }
        }
        if case == "priority" {
            command.env("COPILOT_SESSIONS_DIR", root.join("sessions-dir"));
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{case}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn hermes默认环境下profile会话可恢复() {
    const CHILD_ROOT: &str = "ALLSESSIONS_HERMES_HOME_TEST_TMP";
    if std::env::var_os(CHILD_ROOT).is_some() {
        let mut config = codex_roots_config(&[]);
        config.hermes = None;
        let mut store = SessionStore {
            summaries: Vec::new(),
            records: HashMap::new(),
            sources: Vec::new(),
            sources_config: config,
            index_cache: crate::cache::IndexCache::disabled(),
            detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
            scan_diagnostics: ScanDiagnostics::default(),
        };
        store.refresh().unwrap();
        let detail = store.detail("hermes:coder:s-coder").unwrap();
        assert_eq!(detail["summary"]["profile"], "coder");
        let main_detail = store.detail("hermes:s-main").unwrap();
        assert!(main_detail["summary"]["profile"].is_null());
        // 测试用 HERMES_HOME 指向临时目录，Windows 只支持平台默认根。
        for summary in [&detail["summary"], &main_detail["summary"]] {
            assert_eq!(summary["resume_supported"], cfg!(unix));
            assert_eq!(crate::resume::session_resume_supported(summary), cfg!(unix));
            #[cfg(unix)]
            assert_eq!(
                summary["resume_command"],
                crate::resume::resume_command(summary).unwrap()
            );
            #[cfg(windows)]
            {
                assert!(summary.get("resume_command").is_none());
                assert!(
                    summary["resume_unsupported_reason"]
                        .as_str()
                        .unwrap()
                        .contains("Windows")
                );
            }
        }
        return;
    }
    let directory = tempdir().unwrap();
    let root = directory.path();
    for (path, id, content) in [
        ("state.db", "s-main", "主库消息"),
        ("profiles/coder/state.db", "s-coder", "profile 消息"),
    ] {
        let database = root.join(path);
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "create table sessions (
                    id text primary key,
                    source text not null,
                    model text,
                    model_config text,
                    title text,
                    cwd text,
                    git_branch text,
                    git_repo_root text,
                    started_at real not null,
                    ended_at real,
                    parent_session_id text
                );
                create table messages (
                    id integer primary key autoincrement,
                    session_id text not null references sessions(id),
                    role text not null,
                    content text,
                    tool_call_id text,
                    tool_calls text,
                    tool_name text,
                    timestamp real not null,
                    reasoning text,
                    reasoning_content text,
                    codex_message_items text,
                    active integer
                );",
            )
            .unwrap();
        connection
            .execute(
                "insert into sessions (id, source, started_at) values (?1, 'cli', 1760000000.0)",
                [id],
            )
            .unwrap();
        connection
            .execute(
                "insert into messages (session_id, role, content, timestamp) values (?1, 'user', ?2, 1760000001.0)",
                [id, content],
            )
            .unwrap();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sessions::tests::hermes默认环境下profile会话可恢复",
        ])
        .env(CHILD_ROOT, root)
        .env("HERMES_HOME", root)
        .env_remove("HERMES_SESSIONS_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn omp共享变量只接管有来源依据的默认档目录() {
    const CHILD_ROOT: &str = "ALLSESSIONS_OMP_ROOT_REVIEW_TMP";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let (roots, origins) = super::roots::root_lists(&crate::config::SourceRoots::default());
        let shared = root.join("shared/sessions");
        if root.join("shared/agent.db").is_file() {
            assert!(roots.omp.contains(&shared));
            assert!(!roots.pi.contains(&shared));
            assert_eq!(origins["omp"]["origin"], "env");
        } else {
            assert!(roots.pi.contains(&shared));
            assert!(!roots.omp.contains(&shared));
        }
        return;
    }
    let directory = tempdir().unwrap();
    let root = directory.path();
    std::fs::create_dir_all(root.join("shared/sessions")).unwrap();
    for known_omp in [false, true] {
        if known_omp {
            rusqlite::Connection::open(root.join("shared/agent.db")).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sessions::tests::omp共享变量只接管有来源依据的默认档目录",
                "--nocapture",
            ])
            .env(CHILD_ROOT, root)
            .env("PI_CODING_AGENT_DIR", root.join("shared"))
            .env_remove("PI_SESSIONS_DIR")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .env_remove("OMP_SESSIONS_DIR")
            .env_remove("OMP_AGENT_DIR")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

#[test]
fn codex回退同步更新摘要全文索引详情和导出() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout-rollback.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    for record in [
        json!({"type":"session_meta","payload":{"id":"rollback"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"retainedquestion"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"retainedanswer"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"b"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"<model_switch>removedcontext</model_switch>"}]}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"removedquestion"}]}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"removedquestion"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"removedanswer"}}),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"laterremovedquestion"}}),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"newquestion"}]}}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","id":"a","content":[{"type":"Text","text":"newanswer"}]}}}),
        json!({"timestamp":"2026-01-01T00:00:00Z","type":"token_usage_record","payload":{"model":"gpt-5","thread_token_usage":{"input_tokens":12,"cached_input_tokens":2,"output_tokens":3}}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let key = "codex:rollback";
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    store.refresh().unwrap();
    let record = &store.records[key];
    assert!(!record.search_text.contains("removed"));
    assert_eq!(record.summary["message_permanent_delete_supported"], false);
    assert_eq!(record.summary["input_tokens"], 10);
    assert_eq!(record.summary["output_tokens"], 3);
    assert_eq!(
        store
            .search(
                &HashMap::from([("q".into(), "removedanswer".into())]),
                &workspace
            )
            .unwrap()["total"],
        0
    );
    assert_eq!(
        store
            .search(
                &HashMap::from([("q".into(), "newanswer".into())]),
                &workspace
            )
            .unwrap()["total"],
        1
    );
    let detail = store.detail(key).unwrap();
    let export = store.prepare_export(key).unwrap().read(&workspace).unwrap();
    let visible = |value: &Value| {
        value["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        visible(&detail),
        [
            "retainedquestion",
            "retainedanswer",
            "newquestion",
            "newanswer"
        ]
    );
    assert_eq!(visible(&export), visible(&detail));
    assert!(
        detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["payload"]["message"] == "removedanswer")
    );
}

#[test]
fn codex分页回退复原多段归档前缀并刷新索引() {
    let directory = tempdir().unwrap();
    let sessions = directory.path().join("sessions");
    let archive = directory.path().join("archived_sessions");
    std::fs::create_dir(&sessions).unwrap();
    std::fs::create_dir(&archive).unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let middle_id = "22222222-2222-4222-8222-222222222222";
    let newest_id = "33333333-3333-4333-8333-333333333333";
    let original = archive.join(format!("rollout-2026-01-01T00-00-00-{thread}.jsonl.zst"));
    let middle = sessions.join(format!(
        "rollout-2026-01-02T00-00-00-{thread}_{middle_id}.jsonl"
    ));
    let newest = sessions.join(format!(
        "rollout-2026-01-03T00-00-00-{thread}_{newest_id}.jsonl"
    ));
    let record = |ordinal, text: &str| json!({"ordinal":ordinal,"type":"event_msg","payload":{"type":"user_message","message":text}});
    let header = |ordinal, base| json!({"ordinal":ordinal,"type":"session_meta","payload":{"id":thread,"history_mode":"paginated","history_base":base}});
    let lines = |records: &[Value]| {
        records
            .iter()
            .map(|record| format!("{record}\r\n"))
            .collect::<String>()
    };
    let data_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII=";
    let prefix = lines(&[
        header(0, Value::Null),
        json!({"ordinal":1,"type":"response_item","payload":{
            "type":"message","role":"user","content":[
                {"type":"input_text","text":"keptprefix"},
                {"type":"input_image","image_url":data_url}
            ]
        }}),
    ]);
    let middle_text = lines(&[
        header(
            2,
            json!({"thread_id":thread,"end_ordinal_exclusive":2,"end_byte_offset":prefix.len()}),
        ),
        record(3, "keptmiddle"),
    ]);
    let write_original = |prefix: &str| {
        let full = format!("{prefix}{}", lines(&[record(2, "discardedancestor")]));
        std::fs::write(
            &original,
            zstd::stream::encode_all(full.as_bytes(), 0).unwrap(),
        )
        .unwrap();
    };
    write_original(&prefix);
    std::fs::write(
        &middle,
        format!("{middle_text}{}", lines(&[record(4, "discardedmiddle")])),
    )
    .unwrap();
    std::fs::write(&newest, lines(&[
        header(4, json!({"thread_id":middle_id,"end_ordinal_exclusive":4,"end_byte_offset":middle_text.len()})),
        record(5, "newtail"),
    ])).unwrap();
    let mut config = codex_roots_config(&[sessions]);
    config.codex_archived = Some(vec![archive.to_string_lossy().into_owned()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::open_at(&directory.path().join("index.db")),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let key = format!("codex:{thread}");
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let texts = |value: Value| {
        value["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let search_total = |store: &SessionStore, text: &str| {
        store
            .search(
                &HashMap::from([
                    ("q".into(), text.into()),
                    ("source_kind".into(), "codex".into()),
                ]),
                &workspace,
            )
            .unwrap()["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["_key"] == key)
            .count()
    };
    store.refresh().unwrap();
    assert_eq!(store.records[&key].path, newest);
    assert_eq!(
        store.records[&key].summary["message_permanent_delete_supported"],
        false
    );
    let expected = ["keptprefix\n\n[image]", "keptmiddle", "newtail"];
    let detail = store.detail(&key).unwrap();
    let attachment = &detail["conversation_messages"][0]["attachments"][0]["locator"];
    assert_eq!(
        store.read_attachment(&key, attachment).unwrap()["data_url"],
        data_url
    );
    assert_eq!(texts(detail), expected);
    assert_eq!(
        texts(
            store
                .prepare_export(&key)
                .unwrap()
                .read(&workspace)
                .unwrap()
        ),
        expected
    );
    assert_eq!(search_total(&store, "keptprefix"), 1);
    assert_eq!(search_total(&store, "discardedmiddle"), 0);
    store.warm_from_cache();
    assert_eq!(texts(store.detail(&key).unwrap()), expected);

    write_original(&prefix.replace("keptprefix", "editprefix"));
    assert!(
        store
            .refresh_paths(&BTreeSet::from([original.clone()]))
            .unwrap()
    );
    assert_eq!(search_total(&store, "editprefix"), 1);
    assert_eq!(search_total(&store, "keptprefix"), 0);
    std::fs::remove_file(original).unwrap();
    assert!(store.refresh_paths(&BTreeSet::from([archive])).unwrap());
    let detail = store.detail(&key).unwrap();
    assert!(detail["summary"]["codex_history_incomplete"].is_string());
    assert_eq!(texts(detail), ["keptmiddle", "newtail"]);
    let exported = store
        .prepare_export(&key)
        .unwrap()
        .read(&workspace)
        .unwrap();
    assert_eq!(exported["export_info"]["partial"], true);
}

#[test]
fn codex共享前缀在创建备份前拒绝永久删除() {
    let directory = tempdir().unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let parent = directory
        .path()
        .join(format!("rollout-2026-01-01T00-00-00-{thread}.jsonl"));
    let child = "22222222-2222-4222-8222-222222222222";
    let child_path = directory
        .path()
        .join(format!("rollout-2026-01-02T00-00-00-{child}.jsonl"));
    let prefix = format!(
        "{}\n",
        json!({"ordinal":0,"type":"session_meta","payload":{"id":thread,"history_mode":"paginated"}})
    );
    std::fs::write(&parent, &prefix).unwrap();
    std::fs::write(&child_path, format!("{}\n", json!({"ordinal":1,"type":"session_meta","payload":{
        "id":child,"history_mode":"paginated","history_base":{"thread_id":thread,"end_ordinal_exclusive":1,"end_byte_offset":prefix.len()}
    }}))).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let error = store
        .delete_session_with_backup(&format!("codex:{thread}"), |_, _, _| {
            panic!("共享前缀不应进入备份和删除流程")
        })
        .unwrap_err();
    assert!(error.message.contains("被其他会话引用"));
    assert!(parent.exists() && child_path.exists());

    let child_contents = std::fs::read(&child_path).unwrap();
    std::fs::remove_file(&child_path).unwrap();
    let error = store
        .delete_session_with_backup(&format!("codex:{thread}"), |_, _, paths| {
            std::fs::write(&child_path, child_contents).unwrap();
            Ok(json!({"copied_files": paths.len()}))
        })
        .unwrap_err();
    assert!(error.message.contains("被其他会话引用"));
    assert!(parent.exists() && child_path.exists());
}

#[test]
fn codex旧式回退识别代理通信和跨记录双写() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout-legacy.jsonl");
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let event = |kind, text| json!({"type":"event_msg","payload":{"type":kind,"message":text}});
    let keep = [
        event("user_message", "keep"),
        event("agent_message", "keep-answer"),
    ];
    let communication =
        json!({"author":"/root/a","recipient":"/root","content":"ping","trigger_turn":false});
    let response = |role, kind, text: &str| json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":kind,"text":text}]}});
    let cases = [
        vec![response("assistant", "output_text", &communication.to_string()), event("agent_message", "remove")],
        std::iter::once(response("user", "input_text", "remove"))
            .chain(std::iter::repeat_n(json!({"type":"event_msg","payload":{"type":"token_count"}}), 9))
            .chain([
                json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","id":"u","content":[{"type":"text","text":"remove"}]}}}),
                event("user_message", "remove"),
                event("agent_message", "remove-answer"),
            ]).collect(),
    ];
    for transcript in cases {
        let mut file = std::fs::File::create(&path).unwrap();
        for record in keep.iter().cloned().chain(transcript).chain([
            json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
        ]) {
            writeln!(file, "{record}").unwrap();
        }
        let detail = super::parse_detail(&path, &source).unwrap();
        let texts = detail["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value["text"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(texts, ["keep", "keep-answer"]);
    }
}

#[test]
fn codex后续转录热启动优先且删除前检查全部同根副本() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("sessions");
    let archive = directory.path().join("archive");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let key = format!("codex:{thread}");
    let original = root.join(format!("rollout-2026-12-01T00-00-00-{thread}.jsonl"));
    let newer = root.join(format!(
        "rollout-2026-12-02T00-00-00-{thread}_22222222-2222-4222-8222-222222222222.jsonl"
    ));
    let mismatch = root.join(format!(
        "rollout-2026-12-03T00-00-00-{thread}_33333333-3333-4333-8333-333333333333.jsonl"
    ));
    let archived = archive.join(original.file_name().unwrap());
    for (path, id, message) in [
        (&original, thread, "旧副本"),
        (&newer, thread, "较新副本"),
        (&mismatch, "other", "其他会话"),
        (&archived, thread, "独立归档"),
    ] {
        std::fs::write(
            path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":id}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":message}}),
            ),
        )
        .unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: {
            let mut config = codex_roots_config(&[root]);
            config.codex_archived = Some(vec![archive.to_string_lossy().into_owned()]);
            config
        },
        index_cache: crate::cache::IndexCache::open_at(&directory.path().join("index.db")),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh_metadata().unwrap();
    assert_eq!(store.records[&key].path, newer);
    store.warm_from_cache();
    assert_eq!(store.records[&key].path, newer);
    let result = store
        .delete_session_with_backup(&key, |_, _, paths| {
            assert_eq!(paths, &[newer.clone(), original.clone()]);
            writeln!(
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&original)
                    .unwrap(),
                " "
            )
            .unwrap();
            Ok(json!({"copied_files": paths.len()}))
        })
        .unwrap_err();
    assert_eq!(result.code, crate::error::ApiError::FILE_CHANGED);
    assert!(newer.exists() && original.exists());
    let result = store
        .delete_session_with_backup(&key, |kind, id, paths| {
            crate::deletion_backup::create_at(
                &directory.path().join("backup"),
                "delete_session",
                kind,
                id,
                paths,
                None,
            )
        })
        .unwrap();
    assert_eq!(result["deleted_files"], 2);
    assert!(mismatch.exists() && archived.exists());
    assert!(!store.records.contains_key(&key));
}

#[test]
fn vscode_copilot迁移后选择新副本且删除后回退() {
    let directory = tempdir().unwrap();
    let old_dir = directory
        .path()
        .join("globalStorage/emptyWindowChatSessions");
    let workspace = directory.path().join("workspaceStorage/synthetic");
    let new_dir = workspace.join("chatSessions");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();
    let metadata = workspace.join("workspace.json");
    std::fs::write(&metadata, r#"{"folder":"file:///synthetic/repo"}"#).unwrap();
    let old = old_dir.join("review.jsonl");
    let newer = new_dir.join("review.jsonl");
    let write = |path: &PathBuf, text: &str, time: i64| {
        std::fs::write(path, json!({
            "kind":0, "v":{"version":3,"sessionId":"review","creationDate":1760514473246_i64,
                "requests":[{"requestId":"r","message":{"text":text,"parts":[]},"timestamp":time,
                    "variableData":{"variables":[
                        {"kind":"image","mimeType":"image/png","value":{"$base64":"iVBORw0KGgo="}},
                        {"kind":"file","imageMimeType":"image/png","imageData":{"$base64":"iVBORw0KGgo="}}
                    ]},
                    "response":[{"value":"合成回复"}]}]}
        }).to_string()).unwrap();
    };
    write(&old, "空窗口旧问题", 1760514475000);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: {
            let mut config = codex_roots_config(&[]);
            config.vscode_copilot = Some(vec![directory.path().to_string_lossy().into_owned()]);
            config
        },
        index_cache: crate::cache::IndexCache::open_at(&directory.path().join("index.db")),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let key = "vscode_copilot:review";
    store.refresh_metadata().unwrap();
    assert_eq!(store.records[key].path, old);
    write(&newer, "迁移后的新问题", 1760514490000);
    assert!(
        store
            .refresh_paths(&BTreeSet::from([newer.clone()]))
            .unwrap()
    );
    assert_eq!(store.records[key].summary["cwd"], "/synthetic/repo");
    assert!(store.records[key].search_text.contains("迁移后的新问题"));
    let detail = store.detail(key).unwrap();
    let images = detail["conversation_messages"][0]["attachments"]
        .as_array()
        .unwrap();
    assert_eq!(images.len(), 2);
    for image in images {
        assert_eq!(
            store.read_attachment(key, &image["locator"]).unwrap()["data_url"],
            TEST_IMAGE
        );
    }
    store.warm_from_cache();
    assert_eq!(store.records[key].path, newer);
    std::fs::write(&metadata, r#"{"folder":"file:///synthetic/renamed-repo"}"#).unwrap();
    store.warm_from_cache();
    assert_eq!(store.records[key].path, old);
    assert!(store.refresh_paths(&BTreeSet::from([metadata])).unwrap());
    assert_eq!(store.records[key].summary["cwd"], "/synthetic/renamed-repo");
    std::fs::remove_file(&newer).unwrap();
    assert!(store.refresh_paths(&BTreeSet::from([newer])).unwrap());
    assert_eq!(store.records[key].path, old);
    assert!(store.read_attachment(key, &images[0]["locator"]).is_err());
}

#[test]
fn 普通来源保留旧搜索指纹并复用已有索引() {
    let summary = serde_json::json!({"id":"s", "title":"测试"});
    let stamps = vec!["file:100:mtime".to_string()];
    let old = super::json_fingerprint(&serde_json::json!([summary, "正文", stamps]));
    let current = super::search_fingerprint(&summary, "正文", &stamps, None);
    assert_eq!(old, current);
    let index = crate::search::SearchIndex::open(None).unwrap();
    index
        .refresh("s", &old, |visit| {
            visit(&serde_json::json!({"text":"正文"}));
            Ok(())
        })
        .unwrap();
    index
        .refresh("s", &current, |_| panic!("未变化的来源不应重新解析"))
        .unwrap();
    assert_ne!(
        current,
        super::search_fingerprint(&summary, "新正文", &stamps, None)
    );
}

#[test]
fn 数据库来源保留四元素内容指纹() {
    let summary = serde_json::json!({"id":"s"});
    let stamps = Vec::<String>::new();
    let current = super::search_fingerprint(&summary, "正文", &stamps, Some("hash1"));
    assert_eq!(
        current,
        super::json_fingerprint(&serde_json::json!([summary, "正文", stamps, "hash1"]))
    );
    assert_ne!(
        current,
        super::search_fingerprint(&summary, "正文", &stamps, Some("hash2"))
    );
}

#[test]
fn codex工具事件升级会重建摘要未变的旧搜索索引() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout-search.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    for record in [
        json!({"type":"session_meta","payload":{"id":"search-upgrade"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"c","input":"tools.exec_command({cmd:\"git status\"})"}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh_metadata().unwrap();
    let key = "codex:search-upgrade";
    let record = &store.records[key];
    let metadata = std::fs::metadata(&record.path).unwrap();
    let mut wal = record.path.as_os_str().to_os_string();
    wal.push("-wal");
    let file_stamp = format!(
        "{:?}:{:?}",
        record.path,
        Some((metadata.len(), metadata.modified().ok()))
    );
    let wal_stamp = format!("{wal:?}:None");
    let stamps = vec![file_stamp.clone(), wal_stamp.clone(), file_stamp, wal_stamp];
    let old = super::search_fingerprint(&record.summary, &record.search_text, &stamps, None);
    store
        .index_cache
        .search
        .refresh(key, &old, |_| Ok(()))
        .unwrap();

    let query = HashMap::from([("command".into(), "git".into())]);
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
    store.rebuild_search_index().unwrap();
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);
}

use serde_json::{Value, json};
use tempfile::tempdir;

#[cfg(windows)]
use crate::cache::IndexCache;

use super::{
    DETAIL_CACHE_BYTES, DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, DetailCache, HeadTail,
    ModelPrices, ScanDiagnostics, SessionStore, Source, SourceFormat, compact, configured_sources,
    delete_jsonl_message, delete_legacy_session, describe_inherited_sources,
    describe_protected_source_roots, describe_sources, existing_watch_root,
    existing_watch_root_within, generic_conversation_message, is_synthetic_context, local_date_key,
    matches_filters, opencode_event_matches, parse_detail, parse_summary, resolve_kind,
    search_query_matches, sources_from_paths, split_path_list, timestamp_of, watch_roots_for,
};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

fn claude_roots_config(roots: &[PathBuf]) -> crate::config::SourceRoots {
    let mut config = codex_roots_config(&[]);
    config.claude = Some(
        roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect(),
    );
    config
}

fn deepseek_roots_config(roots: &[PathBuf]) -> crate::config::SourceRoots {
    let mut config = codex_roots_config(&[]);
    config.deepseek = Some(
        roots
            .iter()
            .map(|root| root.to_string_lossy().into_owned())
            .collect(),
    );
    config
}

pub(crate) fn codex_roots_config(roots: &[PathBuf]) -> crate::config::SourceRoots {
    crate::config::SourceRoots {
        codex: Some(
            roots
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
        ),
        // 显式停用其余来源：否则会回退到默认目录，把测试机上真实存在的
        // ~/.claude、~/.gemini 会话扫进测试。
        codex_archived: Some(Vec::new()),
        claude: Some(Vec::new()),
        claude_cowork: Some(Vec::new()),
        gemini: Some(Vec::new()),
        grok: Some(Vec::new()),
        pi: Some(Vec::new()),
        omp: Some(Vec::new()),
        kimi: Some(Vec::new()),
        opencode: Some(Vec::new()),
        kilo: Some(Vec::new()),
        zcode: Some(Vec::new()),
        cursor: Some(Vec::new()),
        devin: Some(Vec::new()),
        copilot: Some(Vec::new()),
        hermes: Some(Vec::new()),
        minimax_code: Some(Vec::new()),
        vscode_copilot: Some(Vec::new()),
        deepseek: Some(Vec::new()),
        jetbrains_air: Some(Vec::new()),
        workbuddy: Some(Vec::new()),
        codebuddy: Some(Vec::new()),
        qoder: Some(Vec::new()),
        qoder_cn: Some(Vec::new()),
        qoder_ide: Some(Vec::new()),
        qoder_desktop: Some(Vec::new()),
        antigravity: Some(Vec::new()),
    }
}

#[test]
fn summary_text_has_limit() {
    assert_eq!(compact("abcdefgh", 6), "abc...");
}

#[test]
fn 详情读取失败保留原因并允许修复后重试() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("read-error.jsonl");
    let content = json!({"type":"session_meta","payload":{"id":"read-error"}}).to_string();
    std::fs::write(&path, &content).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    std::fs::remove_file(&path).unwrap();
    let error = store.detail("codex:read-error").unwrap_err();
    assert_eq!(error.code, crate::error::ApiError::SESSION_READ_FAILED);
    assert!(!error.message.is_empty());
    assert_eq!(
        store.detail("codex:missing").unwrap_err().code,
        crate::error::ApiError::SESSION_NOT_FOUND
    );
    std::fs::write(&path, content).unwrap();
    assert!(store.detail("codex:read-error").is_ok());
}

#[test]
fn 全文搜索覆盖中间消息并合并备注标签和排序() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("long.jsonl");
    let mut lines = vec![json!({"type":"session_meta","payload":{"id":"long","cwd":"/project"},"timestamp":"2026-01-01T00:00:00Z"}).to_string()];
    for i in 0..1200 {
        lines.push(json!({"type":"event_msg","payload":{"type":"user_message","message":if i==600 {"HTTP_404 更新 useEffect(".to_string()}else{"普通正文".repeat(40)}}}).to_string());
    }
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let mut workspace = crate::workspace::WorkspaceSnapshot::default();
    let query = HashMap::from([("q".into(), "HTTP_404 更新".into())]);
    let result = store.search(&query, &workspace).unwrap();
    assert_eq!(result["total"], 1);
    let hit = &result["sessions"][0]["search_hits"][0];
    let context = store
        .search_context(
            "codex:long",
            hit["ordinal"].as_i64().unwrap(),
            hit["message_key"].as_str(),
            "HTTP_404",
        )
        .unwrap();
    assert!(
        context["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"].as_str().unwrap().contains("HTTP_404"))
    );
    assert!(
        !store.detail("codex:long").unwrap()["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"].as_str().unwrap_or_default().contains("HTTP_404"))
    );
    workspace.sessions.insert(
        "codex:long".into(),
        crate::workspace::SessionWorkspace {
            note: "特别备注".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        store
            .search(
                &HashMap::from([("q".into(), "特别备注 更新".into())]),
                &workspace
            )
            .unwrap()["total"],
        1
    );
    assert_eq!(
        store
            .search(&HashMap::from([("q".into(), "不存在".into())]), &workspace)
            .unwrap()["total"],
        0
    );
    std::fs::remove_file(&path).unwrap();
    store.refresh().unwrap();
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
}

fn structured_search_store() -> (tempfile::TempDir, SessionStore) {
    let directory = tempdir().unwrap();
    let path = directory.path().join("structured.jsonl");
    let lines = [
        json!({"type":"session_meta","payload":{"id":"structured","cwd":"/project"},"timestamp":"2026-02-01T00:00:00Z"}).to_string(),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"帮我查错误码 E4002 的含义"},"timestamp":"2026-02-01T00:00:01Z"}).to_string(),
        json!({"type":"response_item","payload":{"type":"tool_use","name":"read_file","call_id":"c1","arguments":"{\"path\":\"a.txt\"}"},"timestamp":"2026-02-01T00:00:02Z"}).to_string(),
        json!({"type":"response_item","payload":{"type":"tool_result","call_id":"c1","output":"错误码表：客服热线 400-1234"},"timestamp":"2026-02-01T00:00:03Z"}).to_string(),
        json!({"type":"response_item","payload":{"type":"agent_message","message":"E4002 表示参数缺失，可参考 400-1234 获取帮助"},"timestamp":"2026-02-01T00:00:04Z"}).to_string(),
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    (directory, store)
}

#[test]
fn 全量导出覆盖展示截断的消息与全文并注明完整性() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("export.jsonl");
    let mut lines = vec![
        json!({"type":"session_meta","payload":{"id":"export","cwd":"/project"},"timestamp":"2026-01-01T00:00:00Z"}).to_string(),
    ];
    for i in 0..900 {
        let text = if i == 450 {
            "中".repeat(30_000)
        } else {
            format!("消息 {i}")
        };
        lines.push(
            json!({"type":"event_msg","payload":{"type":"user_message","message":text},"timestamp":format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60)})
                .to_string(),
        );
    }
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();

    let detail = store.detail("codex:export").unwrap();
    let shown = detail["conversation_messages"].as_array().unwrap();
    assert!(shown.len() <= DETAIL_MESSAGE_LIMIT + 1);
    // 有界详情中 30k 字符的消息要么被头尾丢弃、要么正文被截断，
    // 不会以全文出现；全量导出则保留原文。
    assert!(
        shown
            .iter()
            .all(|m| m["text"].as_str().map_or(0, |s| s.chars().count()) < 30_000)
    );

    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("codex:export")
        .unwrap()
        .read(&workspace)
        .unwrap();
    let messages = export["conversation_messages"].as_array().unwrap();
    assert_eq!(messages.len(), 900);
    assert!(
        messages
            .iter()
            .any(|m| m["text"].as_str().unwrap().chars().count() == 30_000)
    );
    assert_eq!(export["export_info"]["scope"], "full_session");
    assert_eq!(export["export_info"]["message_count"], 900);
    assert_eq!(export["export_info"]["total_messages"], 900);
    assert_eq!(export["export_info"]["omitted_messages"], 0);
    assert_eq!(export["export_info"]["partial"], false);
    assert!(export["summary"]["detail_truncated"].is_null());
}

#[test]
fn 全量导出不输出已软移除的消息() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("export-removed.jsonl");
    let lines = [
        json!({"type":"session_meta","payload":{"id":"export-removed","cwd":"/project"},"timestamp":"2026-01-01T00:00:00Z"}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"保留这条"},"timestamp":"2026-01-01T00:00:01Z"}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"这条会被移除"},"timestamp":"2026-01-01T00:00:02Z"}),
    ];
    std::fs::write(
        &path,
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("codex:export-removed").unwrap();
    let removed_key = detail["conversation_messages"][1]["_message_key"]
        .as_str()
        .unwrap()
        .to_string();

    let workspace_store =
        crate::workspace::WorkspaceStore::open_at(&directory.path().join("ws.sqlite")).unwrap();
    workspace_store
        .update_message(&json!({
            "sessionKey": "codex:export-removed",
            "messageKey": removed_key,
            "removed": true,
        }))
        .unwrap();
    let workspace = workspace_store.snapshot().unwrap();

    let export = store
        .prepare_export("codex:export-removed")
        .unwrap()
        .read(&workspace)
        .unwrap();
    let messages = export["conversation_messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["text"].as_str().unwrap(), "保留这条");
    assert_eq!(export["export_info"]["message_count"], 1);
    assert_eq!(export["export_info"]["total_messages"], 2);
    assert_eq!(export["export_info"]["removed_messages"], 1);
    assert_eq!(export["export_info"]["partial"], false);
}

#[test]
fn 全量导出覆盖旧版_claude_展示截断的消息与全文() {
    // 旧版 .json 详情走展示窗口；导出的 visitor 必须接收截断前的原始消息。
    let directory = tempdir().unwrap();
    let claude_root = directory.path().join(".claude");
    let sessions_root = claude_root.join("sessions");
    std::fs::create_dir_all(&sessions_root).unwrap();
    let entries = (0..900)
        .map(|index| {
            json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": if index == 450 { "中".repeat(30_000) } else { format!("消息 {index}") }
                    }]
                }
            })
        })
        .collect::<Vec<_>>();
    std::fs::write(
        sessions_root.join("legacy-export.json"),
        json!({"sessionId": "legacy-export", "entries": entries}).to_string(),
    )
    .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: claude_roots_config(&[claude_root]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();

    let detail = store.detail("claude_code:legacy-export").unwrap();
    let shown = detail["conversation_messages"].as_array().unwrap();
    assert!(shown.len() <= DETAIL_MESSAGE_LIMIT + 1);
    assert!(
        shown
            .iter()
            .any(|message| message["is_truncation_marker"] == true)
    );

    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("claude_code:legacy-export")
        .unwrap()
        .read(&workspace)
        .unwrap();
    let messages = export["conversation_messages"].as_array().unwrap();
    assert_eq!(messages.len(), 900);
    // 展示占位与截断标记不得进入导出流；超长正文保留原文。
    assert!(
        messages
            .iter()
            .all(|message| message["is_truncation_marker"] != true)
    );
    assert!(
        messages
            .iter()
            .any(|m| m["text"].as_str().unwrap().chars().count() == 30_000)
    );
    assert_eq!(export["export_info"]["message_count"], 900);
    assert_eq!(export["export_info"]["total_messages"], 900);
    assert_eq!(export["export_info"]["omitted_messages"], 0);
    assert_eq!(export["export_info"]["partial"], false);
}

#[test]
fn 全量导出统计被事件窗口省略的解析错误() {
    // raw_events 只保留首尾窗口；中段的 parse_error 仍须计入 export_info。
    let directory = tempdir().unwrap();
    let path = directory.path().join("export-errors.jsonl");
    let mut lines = vec![
        json!({"type":"session_meta","payload":{"id":"export-errors","cwd":"/project"},"timestamp":"2026-01-01T00:00:00Z"}).to_string(),
    ];
    for i in 0..1600 {
        lines.push(
            json!({"type":"event_msg","payload":{"type":"user_message","message":format!("消息 {i}")},"timestamp":format!("2026-01-01T00:{:02}:{:02}Z", i / 60, i % 60)})
                .to_string(),
        );
        if i == 800 {
            lines.push("{corrupted".to_string());
        }
    }
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();

    // 事件窗口确有省略，损坏行落在不可见的中段。
    let detail = store.detail("codex:export-errors").unwrap();
    assert!(
        detail["truncation"]["raw_events"]["omitted"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        !detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"].as_str() == Some("parse_error"))
    );

    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("codex:export-errors")
        .unwrap()
        .read(&workspace)
        .unwrap();
    assert_eq!(export["export_info"]["parse_errors"], 1);
    assert_eq!(export["export_info"]["partial"], true);
    assert_eq!(export["export_info"]["message_count"], 1600);
}

#[test]
fn 全量导出把中段读取中断计入不完整状态() {
    // DeepSeek 在中段遇到非 UTF-8 字节时保留已解码前缀并中断遍历；
    // read_error 与 parse_error 分别统计，导出必须标 partial。
    let directory = tempdir().unwrap();
    let session = directory.path().join("sessions/work/session-torn");
    std::fs::create_dir_all(&session).unwrap();
    let path = session.join("session.v4.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    for record in [
        json!({"type":"session","version":4,"id":"session-torn","createdAt":1792377434881_i64,"cwd":"/work/repo"}),
        json!({"type":"user/message","seq":8,"time":1792377447184_i64,"data":{"content":[{"type":"text","text":"分析当前项目"}],"source":{"kind":"user"},"role":"user","id":"u1"}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }
    file.write_all(b"\xff\xfe\x00\n").unwrap();
    drop(file);

    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: deepseek_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("deepseek:session-torn").unwrap();
    assert!(
        detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"].as_str() == Some("read_error"))
    );

    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("deepseek:session-torn")
        .unwrap()
        .read(&workspace)
        .unwrap();
    assert_eq!(export["export_info"]["read_errors"], 1);
    assert_eq!(export["export_info"]["partial"], true);
    assert_eq!(export["export_info"]["message_count"], 1);
}

#[test]
fn 全量导出把撕裂压缩尾帧计入不完整状态() {
    // zstd 尾帧撕裂同样走 read_error 路径：解码中断后的前缀不能标完整。
    let directory = tempdir().unwrap();
    let session = directory.path().join("sessions/work/session-zstd");
    std::fs::create_dir_all(&session).unwrap();
    let path = session.join("session.v4.jsonl.zstd");
    // 末行必须带换行：解码中断时未终止的行随缓冲一起丢弃，消息数会少一。
    let records = [
        json!({"type":"session","version":4,"id":"session-zstd","createdAt":1792377434881_i64,"cwd":"/work/repo"}),
        json!({"type":"user/message","seq":8,"time":1792377447184_i64,"data":{"content":[{"type":"text","text":"分析"}],"source":{"kind":"user"},"role":"user","id":"u1"}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    // 与 deepseek 测试同构：完整帧 + 空帧，末尾拼接截断的帧头碎片。
    let mut body = Vec::new();
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
    encoder.write_all(records.as_bytes()).unwrap();
    body.extend_from_slice(&encoder.finish().unwrap());
    body.extend_from_slice(
        &zstd::stream::Encoder::new(Vec::new(), 0)
            .unwrap()
            .finish()
            .unwrap(),
    );
    body.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x58, 0x1F]);
    std::fs::write(&path, body).unwrap();

    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: deepseek_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("deepseek:session-zstd").unwrap();
    assert!(
        detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"].as_str() == Some("read_error"))
    );

    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let export = store
        .prepare_export("deepseek:session-zstd")
        .unwrap()
        .read(&workspace)
        .unwrap();
    assert_eq!(export["export_info"]["read_errors"], 1);
    assert_eq!(export["export_info"]["partial"], true);
    assert_eq!(export["export_info"]["message_count"], 1);
}

#[test]
fn 详情快照允许锁外解析且失效代次不可回填缓存() {
    let (_directory, store) = structured_search_store();
    let key = store.summaries[0]["_key"].as_str().unwrap().to_string();
    let shared = std::sync::Arc::new(std::sync::Mutex::new(store));
    let super::DetailRead::Pending(plan) = shared.lock().unwrap().prepare_detail(&key).unwrap()
    else {
        panic!("首次读取应未命中缓存");
    };
    let (detail, size) =
        std::thread::spawn(move || plan.read().map(|(detail, size)| (plan, detail, size)))
            .join()
            .unwrap()
            .map(|(plan, detail, size)| {
                let mut store = shared.try_lock().expect("解析计划不持有会话锁");
                assert!(store.cache_detail(&plan, &detail, size));
                store.detail_cache.clear();
                assert!(!store.cache_detail(&plan, &detail, size));
                (detail, size)
            })
            .unwrap();
    assert!(size > 0);
    assert!(
        !detail["conversation_messages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        shared.lock().unwrap().prepare_detail(&key).unwrap(),
        super::DetailRead::Pending(_)
    ));
}

#[test]
fn 删除或修改记录后拒绝旧详情回填() {
    let (_directory, mut store) = structured_search_store();
    let key = store.summaries[0]["_key"].as_str().unwrap().to_string();
    let super::DetailRead::Pending(plan) = store.prepare_detail(&key).unwrap() else {
        panic!();
    };
    let (detail, size) = plan.read().unwrap();
    std::sync::Arc::make_mut(store.records.get_mut(&key).unwrap()).summary["title"] =
        json!("已改变");
    assert!(!store.cache_detail(&plan, &detail, size));
    store.records.remove(&key);
    assert!(!store.cache_detail(&plan, &detail, size));
}

#[test]
fn 活跃会话解析窗口内追加时透出changed且不阻断读取() {
    // 持续写入的活跃会话：解析期间文件仍被追加。详情读取必须透出
    // changed 标志并返回已解析内容，由读取方决定接受略旧结果而非报错。
    let directory = tempdir().unwrap();
    let path = directory.path().join("active.jsonl");
    let mut lines = vec![json!({"type":"session_meta","payload":{"id":"active","cwd":"/project"},"timestamp":"2026-02-01T00:00:00Z"}).to_string()];
    for index in 0..60_000 {
        lines.push(
            json!({"type":"event_msg","payload":{"type":"user_message","message":format!("消息 {index}")},"timestamp":"2026-02-01T00:00:01Z"}).to_string(),
        );
    }
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let key = store.summaries[0]["_key"].as_str().unwrap().to_string();
    // 行数保证解析耗时远超追加间隔；万一窗口未覆盖到追加则重试。
    for _ in 0..3 {
        let super::DetailRead::Pending(plan) = store.prepare_detail(&key).unwrap() else {
            panic!("未命中缓存时应返回解析计划");
        };
        let appender = {
            let path = path.clone();
            std::thread::spawn(move || {
                let line = json!({"type":"event_msg","payload":{"type":"user_message","message":"追加"},"timestamp":"2026-02-01T00:00:02Z"}).to_string();
                for _ in 0..200 {
                    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) {
                        let _ = writeln!(file, "{line}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            })
        };
        let (detail, _size, changed) = plan.read_with_change_flag().unwrap();
        appender.join().unwrap();
        if changed {
            assert!(
                !detail["conversation_messages"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            return;
        }
    }
    panic!("持续追加期间解析应检测到文件变化");
}

#[test]
fn 列表返回筛选后总数而非当前分页长度() {
    let (_directory, store) = structured_search_store();
    let result = store.list(
        &HashMap::from([("limit".into(), "1".into())]),
        &crate::workspace::WorkspaceSnapshot::default(),
    );
    assert_eq!(result["total"], store.summaries.len());
}

#[test]
fn 列表摘要附带文件最近写入时间且不写回缓存摘要() {
    let (_directory, store) = structured_search_store();
    let mtime = store.summaries[0]["file_mtime_ms"]
        .as_i64()
        .expect("摘要应带 file_mtime_ms");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!((0..120_000).contains(&(now - mtime)));
    assert_eq!(store.summaries[0]["session_write_ms"], mtime);
    // 盖章发生在列表构建层，records 内的缓存摘要不被污染。
    let record = store.records.values().next().unwrap();
    assert!(record.summary["file_mtime_ms"].is_null());
    assert!(record.summary["session_write_ms"].is_null());
}

#[test]
fn 会话按独立文件写入时间排序后分页且未知时间排末尾() {
    let (_directory, mut store) = structured_search_store();
    let base = store.summaries[0].as_ref();
    store.summaries = [
        ("opencode:shared", "opencode", None),
        ("codex:older-write", "codex", Some(1_000)),
        ("claude_code:new-write", "claude_code", Some(2_000)),
        ("codex:tied-write", "codex", Some(2_000)),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (key, source, write))| {
        let mut summary = base.clone();
        summary["_key"] = json!(key);
        summary["source_kind"] = json!(source);
        summary["last_timestamp"] = json!(format!("2026-03-01T12:00:0{}Z", 9 - index));
        summary["file_mtime_ms"] = json!(3_000);
        summary["session_write_ms"] = json!(write);
        std::sync::Arc::new(summary)
    })
    .collect();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let default_order = store.list(&HashMap::new(), &workspace);
    assert_eq!(default_order["sessions"][0]["_key"], "opencode:shared");

    let mut query = HashMap::from([
        ("sort".into(), "last_write".into()),
        ("limit".into(), "2".into()),
    ]);
    let first = store.list(&query, &workspace);
    assert_eq!(first["sessions"][0]["_key"], "claude_code:new-write");
    assert_eq!(first["sessions"][1]["_key"], "codex:tied-write");
    query.insert(
        "cursor".into(),
        first["next_cursor"].as_str().unwrap().into(),
    );
    let second = store.list(&query, &workspace);
    assert_eq!(second["sessions"][0]["_key"], "codex:older-write");
    assert_eq!(second["sessions"][1]["_key"], "opencode:shared");
    assert_eq!(second["has_more"], false);
}

#[test]
fn 统计与相关会话共享刷新前的摘要快照() {
    let (_directory, mut store) = structured_search_store();
    let snapshot = store.stats_snapshot();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let prices = ModelPrices::default();
    let query = HashMap::new();
    let expected = store.list(&query, &workspace)["total"].clone();
    assert_ne!(expected, json!(0));
    store.summaries.clear();
    assert_eq!(
        snapshot.stats(&query, &workspace, &prices)["total"],
        expected
    );
    assert_eq!(
        snapshot.stats_sessions(&query, &workspace, &prices)["total"],
        expected
    );
    assert_eq!(
        store.stats_snapshot().stats(&query, &workspace, &prices)["total"],
        0
    );
}

#[test]
fn 相关会话按范围用量排序稳定分页且保留未知状态() {
    let (_directory, mut store) = structured_search_store();
    let base = store.summaries[0].as_ref().clone();
    store.summaries = (0..3).map(|index| {
        let mut summary = base.clone();
        summary["_key"] = json!(format!("codex:related-{index}"));
        summary["activity"] = Value::Null;
        summary["last_timestamp"] = json!(format!("2026-03-01T12:00:0{index}Z"));
        summary["input_tokens"] = json!([1010, 30, 0][index]);
        summary["usage"] = if index == 2 { Value::Null } else { json!({
            "known": true, "totals": {"input": ([1010, 30][index])},
            "by_date": {"2026-03-01": {"input": ([10, 30][index])}, "2026-03-02": {"input": ([1000, 0][index])}}
        }) };
        std::sync::Arc::new(summary)
    }).collect();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let prices = ModelPrices::default();
    let mut query = HashMap::from([
        ("sort".into(), "tokens".into()),
        ("limit".into(), "1".into()),
    ]);
    assert_eq!(
        store
            .stats_snapshot()
            .stats_sessions(&query, &workspace, &prices)["sessions"][0]["_key"],
        "codex:related-0"
    );
    query.insert("activity_from".into(), "2026-03-01".into());
    query.insert("activity_to".into(), "2026-03-01".into());
    let first = store
        .stats_snapshot()
        .stats_sessions(&query, &workspace, &prices);
    assert_eq!(first["total"], 3);
    assert_eq!(first["sessions"][0]["_key"], "codex:related-1");
    assert_eq!(first["sessions"][0]["tokens"], 30);
    query.insert(
        "cursor".into(),
        first["next_cursor"].as_str().unwrap().into(),
    );
    let second = store
        .stats_snapshot()
        .stats_sessions(&query, &workspace, &prices);
    assert_eq!(second["sessions"][0]["_key"], "codex:related-0");
    assert_eq!(second["sessions"][0]["tokens"], 10);
    query.insert(
        "cursor".into(),
        second["next_cursor"].as_str().unwrap().into(),
    );
    let third = store
        .stats_snapshot()
        .stats_sessions(&query, &workspace, &prices);
    assert!(third["sessions"][0]["tokens"].is_null());
    assert_eq!(third["has_more"], false);
}

#[test]
fn 自定义成本在活动范围内的汇总每日和相关会话中一致() {
    let (_directory, mut store) = structured_search_store();
    let base = store.summaries[0].as_ref().clone();
    let usage = json!({"input": 1_000_000, "output": 1_000_000, "cache_read": 1_000_000, "cache_write": 1_000_000});
    store.summaries = [
        ("provider/custom-paid-20260301", "2026-03-01"),
        ("custom-free", "2026-03-02"),
        ("custom-unknown", "2026-03-03"),
        ("custom-paid", "2026-03-04"),
    ]
    .into_iter()
    .map(|(model, date)| {
        let mut summary = base.clone();
        summary["_key"] = json!(format!("codex:{date}"));
        summary["activity"] = Value::Null;
        summary["last_timestamp"] = json!(format!("{date}T12:00:00Z"));
        summary["usage"] = json!({
            "known": true,
            "totals": usage,
            "by_date": {date: usage},
            "by_model": {model: {"totals": usage, "by_date": {date: usage}}}
        });
        std::sync::Arc::new(summary)
    })
    .collect();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let prices = serde_json::from_value(json!({
        "custom-paid": {"input": 1, "output": 2, "cache_read": 4, "cache_write": 8},
        "custom-free": {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0}
    }))
    .unwrap();
    let query = HashMap::from([
        ("activity_from".into(), "2026-03-01".into()),
        ("activity_to".into(), "2026-03-03".into()),
        ("sort".into(), "cost".into()),
    ]);
    let stats = store.stats_snapshot().stats(&query, &workspace, &prices);
    assert_eq!(stats["total_cost"], 15.0);
    assert_eq!(stats["cost_sessions"], 2);
    assert_eq!(stats["unpriced_tokens"], 4_000_000);
    assert_eq!(
        stats["unpriced_models"],
        json!([{ "label": "custom-unknown", "count": 4_000_000 }])
    );
    let price =
        serde_json::from_value(json!({"input": 1, "output": 2, "cache_read": 4, "cache_write": 8}))
            .unwrap();
    let updated = prices.with_price("provider/custom-unknown", price).unwrap();
    let repriced = store.stats_snapshot().stats(&query, &workspace, &updated);
    assert_eq!(repriced["unpriced_models"], json!([]));
    assert_eq!(repriced["total_cost"], 30.0);
    let related = store
        .stats_snapshot()
        .stats_sessions(&query, &workspace, &prices);
    assert_eq!(related["total"], 3);
    for (index, (date, cost)) in [
        ("2026-03-01", json!(15.0)),
        ("2026-03-02", json!(0.0)),
        ("2026-03-03", Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(stats["by_date"][index]["label"], date);
        assert_eq!(stats["by_date"][index]["cost"], cost);
        assert_eq!(related["sessions"][index]["_key"], format!("codex:{date}"));
        assert_eq!(related["sessions"][index]["cost"], cost);
    }
}

#[test]
fn 时间范围统一筛选跨天会话用量排行及调用定位() {
    let (_directory, mut store) = structured_search_store();
    let path = store.records["codex:structured"].path.clone();
    let records = [
        json!({"type":"session_meta","timestamp":"2026-03-01T12:00:00Z","payload":{"id":"structured","cwd":"/project"}}),
        json!({"type":"turn_context","timestamp":"2026-03-01T12:00:00Z","payload":{"model":"gpt-5"}}),
        json!({"type":"event_msg","timestamp":"2026-03-01T12:00:01Z","payload":{"type":"user_message","message":"第一天"}}),
        json!({"type":"response_item","timestamp":"2026-03-01T12:00:02Z","payload":{"type":"function_call","call_id":"c1","name":"bash","arguments":"{\"command\":\"cargo test\"}"}}),
        json!({"type":"event_msg","timestamp":"2026-03-01T12:00:03Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":20,"output_tokens":10}}}}),
        json!({"type":"response_item","timestamp":"2026-03-02T12:00:01Z","payload":{"type":"function_call","call_id":"c2","name":"bash","arguments":"{\"command\":\"git status\"}"}}),
        json!({"type":"event_msg","timestamp":"2026-03-02T12:00:02Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":100,"output_tokens":40}}}}),
    ];
    std::fs::write(
        &path,
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    store.refresh().unwrap();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let mut query = HashMap::from([
        ("activity_from".into(), "2026-03-01".into()),
        ("activity_to".into(), "2026-03-01".into()),
    ]);
    let prices = ModelPrices::default();
    let stats = store.stats_snapshot().stats(&query, &workspace, &prices);
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["total_tokens"], 110);
    assert_eq!(stats["total_messages"], 2);
    assert_eq!(stats["total_tool_calls"], 1);
    assert_eq!(stats["by_command"][0]["label"], "cargo");
    // 用量归属 turn_context 记录的模型，跨天合计进同一模型桶。
    assert_eq!(stats["by_model_tokens"][0]["label"], "gpt-5");
    assert_eq!(stats["by_model_tokens"][0]["count"], 110);
    assert_eq!(stats["by_date"].as_array().unwrap().len(), 1);
    assert_eq!(
        store.list(&query, &workspace)["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    query.insert("command".into(), "git".into());
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
    query.insert("command".into(), "cargo".into());
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);
    query.insert("activity_from".into(), "2026-03-02".into());
    query.insert("activity_to".into(), "2026-03-02".into());
    let stats = store.stats_snapshot().stats(&query, &workspace, &prices);
    assert_eq!(stats["total_tokens"], 230);
    assert_eq!(stats["by_command"][0]["label"], "git");
}

#[test]
fn 命令程序名支持带空格的引号路径且跳过变量赋值() {
    let command = |text: &str| {
        super::tool_call_command(&json!({
            "role": "tool", "tool_kind": "tool_call", "tool_name": "bash",
            "text": serde_json::to_string(&json!({"command": text})).unwrap()
        }))
    };
    assert_eq!(
        command("\"/Applications/My Tools/python3\" run.py"),
        Some("python3".into())
    );
    assert_eq!(command("TOKEN=value cargo test"), None);
}

#[test]
fn 文件操作只归一化明确工具参数且工具结果不重复计数() {
    for (name, action) in [
        ("Read", "read"),
        ("write_file", "write"),
        ("Edit", "edit"),
        ("grep", "search"),
    ] {
        let mut message = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": name, "text": "[tool] {\"file_path\":\"/project/a.rs\"}" });
        super::annotate_activity(&mut message);
        assert_eq!(
            message["file_activity"],
            json!([{ "path": "/project/a.rs", "action": action }])
        );
        message.as_object_mut().unwrap().remove("file_activity");
        message["tool_kind"] = json!("tool_result");
        super::annotate_activity(&mut message);
        assert!(message["file_activity"].is_null());
    }
    let mut message = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": "unknown", "text": "{\"path\":\"/project/a.rs\"}" });
    super::annotate_activity(&mut message);
    assert!(message["file_activity"].is_null());
}

#[test]
fn 编辑内容归一化为file_edit且兼容多段与新建() {
    let mut message = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": "Edit", "text": "[Edit] {\"file_path\":\"/p/a.rs\",\"old_string\":\"x = 1\",\"new_string\":\"x = 2\"}" });
    super::annotate_activity(&mut message);
    assert_eq!(
        message["file_edit"],
        json!({
            "path": "/p/a.rs",
            "create": false,
            "truncated": false,
            "edits": [{ "old": "x = 1", "new": "x = 2", "truncated": false }],
        })
    );

    let mut message = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": "MultiEdit", "text": "[MultiEdit] {\"file_path\":\"/p/b.rs\",\"edits\":[{\"old_string\":\"a\",\"new_string\":\"b\"},{\"old_string\":\"c\",\"new_string\":\"d\"}]}" });
    super::annotate_activity(&mut message);
    assert_eq!(message["file_edit"]["edits"].as_array().unwrap().len(), 2);
    assert_eq!(message["file_edit"]["edits"][1]["new"], "d");

    let mut message = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": "Write", "text": "[Write] {\"file_path\":\"/p/c.md\",\"content\":\"# hi\"}" });
    super::annotate_activity(&mut message);
    assert_eq!(message["file_edit"]["create"], true);
    assert_eq!(message["file_edit"]["edits"][0]["new"], "# hi");

    // Read/Grep 等只读工具与缺路径/缺内容的编辑不产生 file_edit。
    for (name, text) in [
        ("Read", "{\"file_path\":\"/p/a.rs\"}"),
        ("Edit", "{\"old_string\":\"x\",\"new_string\":\"y\"}"),
        ("Edit", "{\"file_path\":\"/p/a.rs\"}"),
    ] {
        let mut message =
            json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": name, "text": text });
        super::annotate_activity(&mut message);
        assert!(message["file_edit"].is_null(), "{name} {text}");
    }
}

#[test]
fn 父子会话遵守来源边界并排除本地移除记录() {
    let (_directory, mut store) = structured_search_store();
    let base = store.summaries[0].as_ref().clone();
    for index in 0..40 {
        let mut child = base.clone();
        child["id"] = json!(format!("child-{index}"));
        child["_key"] = json!(format!("codex:child-{index}"));
        child["parent_session_id"] = json!("structured");
        child["hidden"] = json!(true);
        store.summaries.push(child.into());
    }
    let mut unrelated = base;
    unrelated["source_kind"] = json!("claude_code");
    unrelated["_key"] = json!("claude_code:child");
    unrelated["parent_session_id"] = json!("structured");
    store.summaries.push(unrelated.into());
    let mut workspace = crate::workspace::WorkspaceSnapshot::default();
    workspace.sessions.insert(
        "codex:child-0".into(),
        crate::workspace::SessionWorkspace {
            removed: true,
            ..Default::default()
        },
    );
    let family = store.related_sessions("codex:structured", &workspace);
    assert_eq!(family["total"], 39);
    assert_eq!(family["items"].as_array().unwrap().len(), 32);
    assert_eq!(family["items"][0]["key"], "codex:child-1");
}

#[test]
fn 项目回顾保留用户整理并限制条数且遵守可见性() {
    let (_directory, mut store) = structured_search_store();
    let base = store.summaries[0].as_ref().clone();
    store.summaries = (0..60)
        .map(|index| {
            let mut summary = base.clone();
            summary["_key"] = json!(format!("codex:review-{index}"));
            summary["last_timestamp"] = json!(format!(
                "2026-02-{:02}T{:02}:00:00Z",
                index / 24 + 1,
                index % 24
            ));
            summary["hidden"] = json!(index == 9);
            if index == 11 {
                summary["cwd"] = json!("/other");
            }
            if index == 58 {
                summary["_key"] = json!("claude_code:review-58");
                summary["source_kind"] = json!("claude_code");
                summary["display_source"] = json!("Claude Code");
                summary["last_timestamp"] = json!("2026-02-04T00:00:00+13:30");
            }
            std::sync::Arc::new(summary)
        })
        .collect();
    let mut workspace = crate::workspace::WorkspaceSnapshot::default();
    workspace.sessions.insert(
        "codex:review-0".into(),
        crate::workspace::SessionWorkspace {
            favorite: true,
            display_name: "重要会话".into(),
            note: "用户确认的解决方法".into(),
            tags: BTreeSet::from(["已验证".into()]),
            ..Default::default()
        },
    );
    workspace.sessions.insert(
        "codex:review-10".into(),
        crate::workspace::SessionWorkspace {
            removed: true,
            ..Default::default()
        },
    );
    let stats = store.stats_snapshot().stats(
        &HashMap::from([("cwd".into(), "/project".into())]),
        &workspace,
        &ModelPrices::default(),
    );
    assert_eq!(stats["total"], 57);
    let review = &stats["project_review"];
    assert_eq!(review["recent"].as_array().unwrap().len(), 50);
    assert_eq!(review["recent"][0]["key"], "codex:review-59");
    assert_eq!(review["recent"][1]["key"], "claude_code:review-58");
    assert_eq!(review["recent"][1]["source"], "Claude Code");
    assert_eq!(review["saved"][0]["key"], "codex:review-0");
    assert_eq!(review["saved"][0]["workspace"]["display_name"], "重要会话");
    assert_eq!(review["saved"][0]["note"], "用户确认的解决方法");
    assert_eq!(review["saved"][0]["tags"], json!(["已验证"]));
    let scoped = store.stats_snapshot().stats(
        &HashMap::from([
            ("cwd".into(), "/project".into()),
            ("source_kind".into(), "claude_code".into()),
        ]),
        &workspace,
        &ModelPrices::default(),
    );
    let review = &scoped["project_review"];
    assert_eq!(review["recent"].as_array().unwrap().len(), 1);
    assert_eq!(review["recent"][0]["key"], "claude_code:review-58");
    assert_eq!(review["saved"], json!([]));
    assert!(
        store
            .stats_snapshot()
            .stats(&HashMap::new(), &workspace, &ModelPrices::default())["project_review"]
            .is_null()
    );
}

#[test]
fn 工具排行无需关键词即可追溯调用且不匹配结果() {
    let (_directory, store) = structured_search_store();
    let result = store
        .search(
            &HashMap::from([("exact_tool".into(), "read_file".into())]),
            &crate::workspace::WorkspaceSnapshot::default(),
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(result["sessions"][0]["search_hits"][0]["ordinal"], 1);
    assert_eq!(
        result["sessions"][0]["search_hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let result = store
        .search(
            &HashMap::from([("exact_tool".into(), "read".into())]),
            &crate::workspace::WorkspaceSnapshot::default(),
        )
        .unwrap();
    assert_eq!(result["total"], 0);
}

#[test]
fn 命令索引只匹配实际执行的程序并保留消息位置() {
    let index = crate::search::SearchIndex::open(None).unwrap();
    index.refresh("s1", "fp1", |visit| {
        visit(&json!({ "role": "assistant", "text": "cargo test" }));
        visit(&json!({ "role": "tool", "tool_kind": "function_call", "tool_name": "exec_command", "text": "{\"cmd\":\"/usr/bin/cargo test\"}" }));
        visit(&json!({ "role": "tool", "tool_kind": "tool_result", "tool_name": "exec_command", "text": "cargo succeeded" }));
        visit(&json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": "shell", "text": "{\"command\":[\"cat\",\"cargo.log\"]}" }));
        Ok(())
    }).unwrap();
    let filters = crate::search::SearchFilters::from_query(&HashMap::from([(
        "command".into(),
        "cargo".into(),
    )]));
    let hits = index
        .read_snapshot(|snapshot| snapshot.query_hits_filtered("", &filters, |_, _| true))
        .unwrap();
    assert_eq!(hits["s1"].len(), 1);
    assert_eq!(hits["s1"][0]["ordinal"], 1);
}

#[test]
fn 结构化搜索按角色过滤消息() {
    let (_directory, store) = structured_search_store();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let result = store
        .search(
            &HashMap::from([
                ("q".into(), "E4002".into()),
                ("role".into(), "assistant".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    let hits = &result["sessions"][0]["search_hits"];
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .all(|hit| hit["field"].as_str().unwrap() != "tool")
    );

    // 角色限定为 tool 时，assistant 正文命中被排除，工具结果仍然命中。
    let result = store
        .search(
            &HashMap::from([("q".into(), "E4002".into()), ("role".into(), "tool".into())]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 0);

    let result = store
        .search(
            &HashMap::from([
                ("q".into(), "400-1234".into()),
                ("role".into(), "user".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 0);
}

#[test]
fn 结构化搜索按工具名过滤消息() {
    let (_directory, store) = structured_search_store();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let result = store
        .search(
            &HashMap::from([
                ("q".into(), "错误码表".into()),
                ("tool".into(), "read_file".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    // 工具名大小写不敏感。
    let result = store
        .search(
            &HashMap::from([
                ("q".into(), "错误码表".into()),
                ("tool".into(), "READ_FILE".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    let result = store
        .search(
            &HashMap::from([
                ("q".into(), "错误码表".into()),
                ("tool".into(), "write_file".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 0);
}

#[test]
fn 结构化搜索支持正则模式() {
    let (_directory, store) = structured_search_store();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let result = store
        .search(
            &HashMap::from([
                ("q".into(), r"\d{3}-\d{4}".into()),
                ("regex".into(), "1".into()),
                ("role".into(), "assistant".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    let snippet = result["sessions"][0]["search_snippet"]
        .as_str()
        .unwrap_or_default();
    assert!(snippet.contains("400-1234"));

    // 无效正则返回明确错误，不静默当作普通文本。
    let error = store
        .search(
            &HashMap::from([("q".into(), "(未闭合".into()), ("regex".into(), "1".into())]),
            &workspace,
        )
        .unwrap_err();
    assert!(error.contains("正则表达式无效"));
}

#[test]
fn 结构化搜索按会话时间范围过滤() {
    let directory = tempdir().unwrap();
    for (name, id, timestamp) in [
        ("early.jsonl", "early", "2026-01-10T00:00:00Z"),
        ("late.jsonl", "late", "2026-03-10T00:00:00Z"),
    ] {
        let path = directory.path().join(name);
        let lines = [
            json!({"type":"session_meta","payload":{"id":id},"timestamp":timestamp}).to_string(),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"共有关键词仪表盘"},"timestamp":timestamp}).to_string(),
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let in_range = store
        .search(
            &HashMap::from([
                ("q".into(), "仪表盘".into()),
                ("from".into(), "2026-02-01".into()),
                ("to".into(), "2026-04-01".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(in_range["total"], 1);
    assert_eq!(in_range["sessions"][0]["id"], "late");
    let outside = store
        .search(
            &HashMap::from([
                ("q".into(), "仪表盘".into()),
                ("from".into(), "2026-02-01".into()),
            ]),
            &workspace,
        )
        .unwrap();
    assert_eq!(outside["total"], 1);
    let all = store
        .search(&HashMap::from([("q".into(), "仪表盘".into())]), &workspace)
        .unwrap();
    assert_eq!(all["total"], 2);
}

#[test]
fn 工作台筛选默认隐藏归档移除并支持收藏标签() {
    let summary = json!({
        "workspace": {
            "archived": true,
            "removed": true,
            "favorite": true,
            "tags": ["重要", "工作"]
        }
    });
    assert!(!matches_filters(&summary, &HashMap::new()));

    let mut query = HashMap::from([
        ("show_archived".to_string(), "true".to_string()),
        ("show_removed".to_string(), "true".to_string()),
        ("favorite".to_string(), "true".to_string()),
        ("tag".to_string(), "重要".to_string()),
    ]);
    assert!(matches_filters(&summary, &query));
    query.insert("tag".to_string(), "不存在".to_string());
    assert!(!matches_filters(&summary, &query));
}

#[test]
fn 来源筛选按来源栏分组匹配归档与_copilot_chat() {
    let codex = json!({ "source_kind": "codex", "archived": false });
    let archived =
        json!({ "source_kind": "codex_archived", "archived": true, "archive_source": "codex" });
    let copilot = json!({ "source_kind": "copilot" });
    let vscode = json!({ "source_kind": "vscode_copilot" });
    let claude = json!({ "source_kind": "claude_code" });

    let codex_query = HashMap::from([("source_kind".to_string(), "codex".to_string())]);
    assert!(matches_filters(&codex, &codex_query));
    // 归档会话仍受显示开关约束，与来源栏计数口径一致。
    assert!(!matches_filters(&archived, &codex_query));
    let mut with_archived = codex_query.clone();
    with_archived.insert("show_codex_archived".to_string(), "true".to_string());
    assert!(matches_filters(&archived, &with_archived));

    let copilot_query = HashMap::from([("source_kind".to_string(), "copilot".to_string())]);
    assert!(matches_filters(&copilot, &copilot_query));
    assert!(matches_filters(&vscode, &copilot_query));
    assert!(!matches_filters(&claude, &copilot_query));
    assert!(!matches_filters(&codex, &copilot_query));
}

#[test]
fn 统计按_agent_归并归档和兼容来源() {
    let store = SessionStore {
        summaries: vec![
            json!({ "source_kind": "codex", "archived": false, "message_count": 8, "tool_count": 3, "input_tokens": 100, "output_tokens": 20, "cached_input_tokens": 50, "tool_counts": { "bash": 2, "read": 1 }, "command_counts": { "adb": 2 } }),
            json!({ "source_kind": "codex_archived", "archived": true, "archive_source": "codex", "message_count": 5, "tool_count": 2, "input_tokens": 30, "output_tokens": 5, "cached_input_tokens": 0 }),
            json!({ "source_kind": "claude_code", "archived": false, "message_count": 4, "tool_count": 1 }),
            json!({ "source_kind": "opencode", "archived": false, "message_count": 7, "tool_count": 4, "input_tokens": 10, "output_tokens": 0, "cached_input_tokens": 0 }),
        ].into_iter().map(std::sync::Arc::new).collect(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let query = HashMap::from([("show_codex_archived".into(), "true".into())]);

    let stats = store.stats_snapshot().stats(
        &query,
        &crate::workspace::WorkspaceSnapshot::default(),
        &ModelPrices::default(),
    );

    assert_eq!(
        stats["by_agent"],
        json!([
            { "label": "codex", "count": 2 },
            { "label": "claude", "count": 1 },
            { "label": "opencode", "count": 1 }
        ])
    );
    // token 维度同样按 agent 归并(输入+输出+缓存),无 token 数据的来源计 0。
    assert_eq!(
        stats["by_agent_tokens"],
        json!([
            { "label": "codex", "count": 205 },
            { "label": "opencode", "count": 10 }
        ])
    );
    assert_eq!(stats["total_tokens"], 215);
    assert_eq!(stats["total_messages"], 24);
    assert_eq!(stats["total_tools"], 10);
    // 摘要里的按名统计被汇总；无该字段的来源自然跳过。
    assert_eq!(
        stats["by_tool"],
        json!([
            { "label": "bash", "count": 2, "session_count": 1, "last_timestamp": "" },
            { "label": "read", "count": 1, "session_count": 1, "last_timestamp": "" }
        ])
    );
    assert_eq!(
        stats["by_command"],
        json!([{ "label": "adb", "count": 2, "session_count": 1, "last_timestamp": "" }])
    );
}

#[test]
fn 摘要按工具名统计调用并从shell类调用提取命令首词() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": "s1", "cwd": "/work" } }),
            json!({ "timestamp": "2026-09-01T10:00:00Z", "type": "response_item", "payload": { "type": "function_call", "name": "shell", "call_id": "c1", "arguments": "{\"command\": \"adb shell ls /sdcard\"}" } }),
            json!({ "timestamp": "2026-09-01T10:00:01Z", "type": "response_item", "payload": { "type": "function_call_output", "call_id": "c1", "output": "ok" } }),
            json!({ "timestamp": "2026-09-01T10:00:02Z", "type": "response_item", "payload": { "type": "function_call", "name": "shell", "call_id": "c2", "arguments": "{\"command\": \"/usr/bin/python3 run.py\"}" } }),
            json!({ "timestamp": "2026-09-01T10:00:03Z", "type": "response_item", "payload": { "type": "function_call", "name": "read_file", "call_id": "c3", "arguments": "{\"path\": \"/a\"}" } })
        ),
    )
    .unwrap();
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().to_path_buf(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let (summary, _) = parse_summary(&path, &source).unwrap();
    // 只统计调用不计结果；工具名小写归并。
    assert_eq!(
        summary["tool_counts"],
        json!({ "shell": 2, "read_file": 1 })
    );
    // 命令首词取路径 basename；非 shell 工具不进入命令排行。
    assert_eq!(summary["command_counts"], json!({ "adb": 1, "python3": 1 }));
}

#[test]
fn 最近会话沿用默认可见口径并限制条数() {
    let store = SessionStore {
        summaries: vec![
            json!({ "_key": "first" }),
            json!({ "_key": "hidden", "hidden": true }),
            json!({ "_key": "archived", "archived": true, "archive_source": "codex" }),
            json!({ "_key": "second" }),
            json!({ "_key": "third" }),
        ]
        .into_iter()
        .map(std::sync::Arc::new)
        .collect(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };

    let keys: Vec<String> = store
        .recent_summaries(2, &crate::workspace::WorkspaceSnapshot::default())
        .iter()
        .filter_map(|summary| summary["_key"].as_str().map(String::from))
        .collect();
    assert_eq!(keys, ["first", "second"]);
}

#[test]
fn 收藏会话只含默认可见口径下的收藏项() {
    let store = SessionStore {
        summaries: vec![
            json!({ "_key": "plain" }),
            json!({ "_key": "fav" }),
            json!({ "_key": "fav-archived" }),
        ]
        .into_iter()
        .map(std::sync::Arc::new)
        .collect(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut workspace = crate::workspace::WorkspaceSnapshot::default();
    workspace.sessions.insert(
        "fav".to_string(),
        crate::workspace::SessionWorkspace {
            favorite: true,
            ..Default::default()
        },
    );
    // 已归档的收藏项仍受默认可见口径约束，不出现在托盘收藏段。
    workspace.sessions.insert(
        "fav-archived".to_string(),
        crate::workspace::SessionWorkspace {
            favorite: true,
            archived: true,
            ..Default::default()
        },
    );

    let plain = store.recent_summaries(1, &workspace);
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0]["_key"], "plain");
    assert_eq!(plain[0]["workspace"]["favorite"], false);
    let query = HashMap::from([("favorite".into(), "true".into())]);
    let list = store.list(&query, &workspace);
    let stats = store
        .stats_snapshot()
        .stats_sessions(&query, &workspace, &ModelPrices::default());
    assert_eq!(
        list["sessions"],
        json!(store.favorite_summaries(5, &workspace))
    );
    assert_eq!(stats["total"], 1);
    assert_eq!(stats["sessions"][0]["_key"], "fav");
    assert_eq!(stats["sessions"][0]["workspace"]["favorite"], true);
    assert!(
        store
            .summaries
            .iter()
            .all(|item| item.get("workspace").is_none())
    );

    let keys: Vec<String> = store
        .favorite_summaries(5, &workspace)
        .iter()
        .filter_map(|summary| summary["_key"].as_str().map(String::from))
        .collect();
    assert_eq!(keys, ["fav"]);
}

#[test]
fn refresh_discovers_source_directory_created_after_startup() {
    let base = tempdir().unwrap();
    let root = base.path().join("sessions");
    let session = format!(
        "{}\n{}\n",
        json!({ "type": "session_meta", "payload": { "id": "late", "model_provider": "custom" } }),
        json!({ "type": "event_msg", "payload": { "type": "user_message", "message": "created later" } })
    );
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&root)),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert!(store.summaries.is_empty());

    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.jsonl"), session).unwrap();
    store.refresh().unwrap();
    assert!(store.records.contains_key("codex:late"));
}

#[test]
fn refresh_after_mutation_drops_removed_file_without_full_rescan() {
    let base = tempdir().unwrap();
    let root = base.path().join("codex");
    std::fs::create_dir_all(&root).unwrap();
    for id in ["first", "second"] {
        std::fs::write(
            root.join(format!("{id}.jsonl")),
            format!(
                "{}\n",
                json!({ "type": "session_meta", "payload": { "id": id } })
            ),
        )
        .unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&root)),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let record = store.records["codex:first"].clone();
    // 模拟另一个进程写入新文件：增量刷新不应扫描到它
    std::fs::write(
        root.join("third.jsonl"),
        format!(
            "{}\n",
            json!({ "type": "session_meta", "payload": { "id": "third" } })
        ),
    )
    .unwrap();
    std::fs::remove_file(&record.path).unwrap();

    store.refresh_after_mutation(&record, Vec::new()).unwrap();

    assert!(!store.records.contains_key("codex:first"));
    assert!(store.records.contains_key("codex:second"));
    assert!(!store.records.contains_key("codex:third"));
    assert_eq!(store.summaries.len(), 1);
}

#[test]
fn refresh_records_source_errors_without_blocking_valid_sessions() {
    let base = tempdir().unwrap();
    let codex_root = base.path().join("codex");
    let claude_root = base.path().join("claude");
    std::fs::create_dir_all(&codex_root).unwrap();
    std::fs::create_dir_all(claude_root.join("sessions")).unwrap();
    std::fs::write(
        codex_root.join("valid.jsonl"),
        format!(
            "{}\n",
            json!({ "type": "session_meta", "payload": { "id": "valid" } })
        ),
    )
    .unwrap();
    std::fs::write(claude_root.join("sessions").join("broken.json"), "{broken").unwrap();
    std::fs::write(codex_root.join("healthy.jsonl"),format!("{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"healthy"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"healthy-search-token"}})
        )).unwrap();

    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: crate::config::SourceRoots {
            codex: Some(vec![codex_root.to_string_lossy().into_owned()]),
            codex_archived: Some(Vec::new()),
            claude: Some(vec![claude_root.to_string_lossy().into_owned()]),
            claude_cowork: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(Vec::new()),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(Vec::new()),
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };

    store.refresh().unwrap();

    assert!(store.records.contains_key("codex:valid"));
    let diagnostics = store.diagnostics();
    assert_eq!(diagnostics["sources"]["codex"]["indexed_sessions"], 2);
    assert_eq!(diagnostics["sources"]["claude"]["error_count"], 1);
    assert!(diagnostics["sources"]["claude"]["last_error"].is_string());
    // 逐条原因带路径进入诊断；暂不支持桶默认为空。
    let entries = diagnostics["sources"]["claude"]["error_entries"]
        .as_array()
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0]["path"].as_str().unwrap().contains("broken.json"));
    assert!(entries[0]["message"].as_str().is_some());
    assert_eq!(diagnostics["sources"]["claude"]["unsupported_count"], 0);
    assert_eq!(
        diagnostics["sources"]["claude"]["unsupported_entries"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 模拟摘要扫描完成后，来源文件在详情索引前消失。
    std::fs::remove_file(codex_root.join("valid.jsonl")).unwrap();
    assert!(store.rebuild_summaries().is_ok());
    assert_eq!(store.diagnostics()["sources"]["codex"]["error_count"], 1);
    assert_eq!(
        store
            .search(
                &HashMap::from([("q".into(), "healthy-search-token".into())]),
                &crate::workspace::WorkspaceSnapshot::default()
            )
            .unwrap()["total"],
        1
    );
}

#[test]
fn 索引未完成时会话列表仍可读取() {
    let directory = tempdir().unwrap();
    std::fs::write(
            directory.path().join("s.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                json!({ "type": "session_meta", "payload": { "id": "s1" } }),
                json!({ "type": "event_msg", "payload": { "type": "user_message", "message": "普通提问" } }),
                json!({ "type": "event_msg", "payload": { "type": "agent_message", "message": "needle-token" } })
            ),
        )
        .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    // 首次扫描分两步：摘要发布后列表立即可读（scanning 结束），
    // 全文索引可以仍在构建。
    store.refresh_metadata().unwrap();
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let list = store.list(&HashMap::new(), &workspace);
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["scanning"], false);
    // 索引未建成时搜索不阻塞也不报错，只是暂时没有消息命中。
    let query = HashMap::from([("q".into(), "needle-token".into())]);
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
    for _ in 0..2 {
        let mut progress = Vec::new();
        store
            .rebuild_search_index_with_progress(|done, total| {
                progress.push((done, total));
                Ok(())
            })
            .unwrap();
        assert_eq!(progress, vec![(0, 1), (1, 1)]);
    }
    assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);
}

#[test]
fn codex会话摘要取最后一次token_count的累计值并扣除缓存() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": "s1", "cwd": "/work" } }),
            json!({ "timestamp": "2026-09-01T10:00:00Z", "type": "event_msg", "payload": { "type": "token_count", "info": { "total_token_usage": { "input_tokens": 1000, "cached_input_tokens": 400, "output_tokens": 100, "total_tokens": 1100 } } } }),
            json!({ "timestamp": "2026-09-01T10:01:00Z", "type": "event_msg", "payload": { "type": "token_count", "info": { "total_token_usage": { "input_tokens": 3000, "cached_input_tokens": 2400, "output_tokens": 260, "total_tokens": 3260 } } } })
        ),
    )
    .unwrap();
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().to_path_buf(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let (summary, _) = parse_summary(&path, &source).unwrap();
    // 累计值覆盖而不是累加；input 扣除已含的 cached 后单列。
    assert_eq!(summary["input_tokens"], 600);
    assert_eq!(summary["cached_input_tokens"], 2400);
    assert_eq!(summary["output_tokens"], 260);
}

#[test]
fn 用量账本区分缓存读写并按事件日期归属() {
    let mut state = super::ParseState::new(std::path::Path::new("test.jsonl"));
    for (id, date) in [
        ("a", "2026-09-01"),
        ("b", "2026-09-02"),
        ("b", "2026-09-02"),
    ] {
        state.accept(&json!({ "type": "assistant", "timestamp": date,
            "message": { "id": id, "role": "assistant", "content": "ok", "usage": {
                "input_tokens": 10, "output_tokens": 2,
                "cache_read_input_tokens": 30, "cache_creation_input_tokens": 5
            } }
        }));
    }
    let usage = serde_json::to_value(&state.usage).unwrap();
    assert_eq!(usage["totals"]["cache_read"], 60);
    assert_eq!(usage["totals"]["cache_write"], 10);
    assert_eq!(usage["by_date"]["2026-09-01"]["input"], 10);
    assert_eq!(usage["by_date"]["2026-09-02"]["input"], 10);
    assert_eq!(state.cached_input_tokens, 70);
}

#[test]
fn 统计日图使用用量日期并明确无日期用量() {
    let store = SessionStore {
        summaries: vec![json!({
            "timestamp": "2026-09-02", "source_kind": "claude_code",
            "input_tokens": 20, "cached_input_tokens": 70, "output_tokens": 4,
            "usage": { "known": true,
                "totals": { "input": 20, "cache_read": 60, "cache_write": 10, "output": 4 },
                "by_date": { "2026-09-01": { "input": 10, "cache_read": 30, "cache_write": 5, "output": 2 } },
                "undated": { "input": 10, "cache_read": 30, "cache_write": 5, "output": 2 }
            }
        })].into_iter().map(std::sync::Arc::new).collect(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let stats = store.stats_snapshot().stats(
        &HashMap::new(),
        &crate::workspace::WorkspaceSnapshot::default(),
        &ModelPrices::default(),
    );
    assert_eq!(stats["total_cache_read_tokens"], 60);
    assert_eq!(stats["cache_eligible_input_tokens"], 90);
    assert_eq!(stats["undated_tokens"], 47);
    assert_eq!(
        stats["by_date"][0],
        json!({ "label": "2026-09-01", "count": 1, "tokens": 47, "cost": null })
    );
    assert_eq!(stats["by_date"][1]["tokens"], 0);
}

#[test]
fn claude会话usage按响应id去重累加() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("c.jsonl");
    let assistant = |id: &str, input: u64, cache_read: u64, output: u64| {
        json!({
            "type": "assistant",
            "message": {
                "id": id,
                "role": "assistant",
                "content": [{ "type": "text", "text": "回答" }],
                "usage": {
                    "input_tokens": input,
                    "cache_read_input_tokens": cache_read,
                    "cache_creation_input_tokens": 0,
                    "output_tokens": output
                }
            }
        })
    };
    // 同一响应 id 写三行（流式重复，usage 完全相同），只能计一次。
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            json!({ "type": "user", "message": { "role": "user", "content": "问题" } }),
            assistant("msg_a", 100, 700, 20),
            assistant("msg_a", 100, 700, 20),
            assistant("msg_a", 100, 700, 20),
            assistant("msg_b", 50, 0, 10)
        ),
    )
    .unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: directory.path().join("projects"),
        format: SourceFormat::Claude,
        archived: false,
    };
    let (summary, _) = parse_summary(&path, &source).unwrap();
    assert_eq!(summary["input_tokens"], 150);
    assert_eq!(summary["cached_input_tokens"], 700);
    assert_eq!(summary["output_tokens"], 30);
}

#[test]
fn 增量刷新单文件失败不丢弃同批其他变更() {
    let directory = tempdir().unwrap();
    let claude_root = directory.path().join("claude-home");
    let projects = claude_root.join("projects");
    let sessions = claude_root.join("sessions");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    let keep = projects.join("keep.jsonl");
    let broken = sessions.join("broken.json");
    let session = |message: &str| {
        format!(
            "{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": "keep" } }),
            json!({ "type": "event_msg", "payload": { "type": "user_message", "message": message } })
        )
    };
    std::fs::write(&keep, session("v1")).unwrap();
    std::fs::write(
            &broken,
            json!({ "sessionId": "broken", "prompt": "完整", "cwd": "/x", "startedAt": 1_766_016_000_000_i64 })
                .to_string(),
        )
        .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: crate::config::SourceRoots {
            claude: Some(vec![claude_root.to_string_lossy().into_owned()]),
            claude_cowork: Some(Vec::new()),
            codex: Some(Vec::new()),
            codex_archived: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(Vec::new()),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(Vec::new()),
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert!(store.records.contains_key("claude_code:broken"));

    // 同一批事件里 keep 正常更新、broken 被写坏（写入到一半触发监听）。
    // Claude 来源回退到全量刷新：单个损坏文件只记录诊断，
    // 不能让同批次其他文件的更新一起丢失。
    std::fs::write(&keep, session("v2")).unwrap();
    std::fs::write(&broken, "{broken").unwrap();
    let changed = store
        .refresh_paths(&BTreeSet::from([keep.clone(), broken.clone()]))
        .unwrap();

    assert!(changed);
    assert!(store.records["claude_code:keep"].search_text.contains("v2"));
    assert!(!store.records.contains_key("claude_code:broken"));
    assert_eq!(store.diagnostics()["sources"]["claude"]["error_count"], 1);

    // 下次事件恢复正常后错误清除、记录恢复。
    std::fs::write(
            &broken,
            json!({ "sessionId": "broken", "prompt": "重写完整", "cwd": "/x", "startedAt": 1_766_016_000_000_i64 })
                .to_string(),
        )
        .unwrap();
    store
        .refresh_paths(&BTreeSet::from([broken.clone()]))
        .unwrap();
    assert!(store.records.contains_key("claude_code:broken"));
    assert_eq!(store.diagnostics()["sources"]["claude"]["error_count"], 0);
}

#[test]
fn 缺失的_opencode_数据库属于不可用而不是扫描错误() {
    let directory = tempdir().unwrap();
    let database = directory.path().join("opencode.db");
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: crate::config::SourceRoots {
            codex: Some(Vec::new()),
            codex_archived: Some(Vec::new()),
            claude: Some(Vec::new()),
            claude_cowork: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(vec![database.to_string_lossy().into_owned()]),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(Vec::new()),
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };

    store.refresh().unwrap();

    let diagnostic = &store.diagnostics()["sources"]["opencode"];
    assert_eq!(diagnostic["available_roots"], 0);
    assert_eq!(diagnostic["error_count"], 0);
    assert!(diagnostic["last_error"].is_null());
}

#[test]
fn refresh_paths_rebuilds_claude_priority_after_layout_change() {
    let base = tempdir().unwrap();
    let claude_root = base.path().join("claude-home");
    let projects = claude_root.join("projects");
    let sessions = claude_root.join("sessions");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    let session_file = projects.join("s1.jsonl");
    std::fs::write(
        &session_file,
        concat!(
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hello\"},",
            "\"timestamp\":\"2026-08-20T01:00:00.000Z\",\"cwd\":\"/proj\",\"sessionId\":\"s1\"}\n"
        ),
    )
    .unwrap();
    let legacy_file = sessions.join("s1.json");
    std::fs::write(
        &legacy_file,
        json!({
            "sessionId": "s1",
            "prompt": "legacy fallback",
            "cwd": "/legacy",
            "startedAt": 1_766_016_000_000_i64
        })
        .to_string(),
    )
    .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: crate::config::SourceRoots {
            claude: Some(vec![claude_root.to_string_lossy().into_owned()]),
            claude_cowork: Some(Vec::new()),
            codex: Some(Vec::new()),
            codex_archived: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(Vec::new()),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(Vec::new()),
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert!(store.records.contains_key("claude_code:s1"));
    assert_eq!(store.records["claude_code:s1"].path, session_file);

    // projects 目录被删除后，应重新选择旧版记录，而不是残留幽灵会话或丢失回退记录。
    std::fs::remove_dir_all(&projects).unwrap();
    let changed = store
        .refresh_paths(&BTreeSet::from([session_file.clone()]))
        .unwrap();
    assert!(changed);
    assert_eq!(store.records["claude_code:s1"].path, legacy_file);
}

#[test]
fn watch_roots_fall_back_to_parent_but_never_home() {
    let base = tempdir().unwrap();
    let child = base.path().join("sessions");
    // 目录不存在时回溯到最近的现有父目录
    assert_eq!(existing_watch_root(&child), Some(base.path().into()));
    // 爬到用户主目录或文件系统根仍找不到时就放弃，避免递归监听整个主目录
    let home = dirs::home_dir().unwrap();
    assert_eq!(
        existing_watch_root(&home.join(".never-exists-all-sessions")),
        None
    );

    assert_eq!(
        watch_roots_for(&codex_roots_config(std::slice::from_ref(&child))),
        std::collections::BTreeMap::from([(
            base.path().to_owned(),
            notify::RecursiveMode::Recursive
        )])
    );
}

#[test]
fn watch_root_within_stops_at_blocked_boundary() {
    let base = tempdir().unwrap();
    let app = base.path().join("app");
    let blocked = vec![base.path().to_path_buf()];
    // base 在 blocked 中：回溯越过边界则放弃。
    assert_eq!(
        existing_watch_root_within(&app.join("User"), &blocked),
        None
    );
    // 边界内存在目录时正常返回。
    std::fs::create_dir(&app).unwrap();
    assert_eq!(
        existing_watch_root_within(&app.join("User"), &blocked),
        Some(app)
    );
}

#[test]
fn vscode_copilot_占位会话被过滤且_jsonl_取代同名_json() {
    let directory = tempdir().unwrap();
    let user_dir = directory.path();
    let chat = user_dir
        .join("workspaceStorage")
        .join("h1")
        .join("chatSessions");
    std::fs::create_dir_all(&chat).unwrap();
    let flat = chat.join("s-1.json");
    std::fs::write(
            &flat,
            r#"{"version":3,"sessionId":"s-1","creationDate":1760514473246,"customTitle":"平铺标题","requests":[{"requestId":"r1","message":"你好","timestamp":1760514475000,"response":[]}]}"#,
        )
        .unwrap();
    std::fs::write(
        chat.join("empty.json"),
        r#"{"version":3,"sessionId":"empty","creationDate":1760514473246,"requests":[]}"#,
    )
    .unwrap();
    let mut sources_config = codex_roots_config(&[]);
    sources_config.vscode_copilot = Some(vec![user_dir.to_string_lossy().into_owned()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh_metadata().unwrap();
    // 空会话是占位会话，不进入列表。
    assert_eq!(store.records.len(), 1);
    assert!(store.records.contains_key("vscode_copilot:s-1"));

    // 写入同 id 的 .jsonl 后增量刷新：旧 .json 记录被取代而不是并存。
    let log = chat.join("s-1.jsonl");
    std::fs::write(
            &log,
            r#"{"kind":0,"v":{"version":3,"sessionId":"s-1","creationDate":1760514473246,"customTitle":"日志标题","requests":[{"requestId":"r1","message":"你好","timestamp":1760514475000,"response":[]}]}}"#,
        )
        .unwrap();
    store.refresh_paths(&BTreeSet::from([log.clone()])).unwrap();
    assert_eq!(store.records.len(), 1);
    let record = &store.records["vscode_copilot:s-1"];
    assert_eq!(record.path, log);
    assert_eq!(record.summary["title"], "日志标题");
}

#[test]
fn opencode_数据库及_wal_变化都会匹配来源() {
    let directory = tempdir().unwrap();
    let database = directory.path().join("opencode.db");
    assert!(opencode_event_matches(&database, &database));
    assert!(opencode_event_matches(
        &database,
        &directory.path().join("opencode.db-wal")
    ));
    assert!(!opencode_event_matches(
        &database,
        &directory.path().join("opencode.db-shm")
    ));
    assert!(!opencode_event_matches(
        &database,
        &directory.path().join("other.db-wal")
    ));
}

#[test]
fn local_date_key_converts_to_local_timezone() {
    // 本地日期键必须来自本地时区换算，而不是直接取 UTC 字符串前缀
    for timestamp in [
        "2026-08-20T00:30:00.000Z",
        "2026-08-20T23:30:00+08:00",
        "2026-08-19T18:00:00Z",
    ] {
        let expected = timestamp
            .parse::<jiff::Timestamp>()
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d")
            .to_string();
        assert_eq!(
            local_date_key(timestamp).as_deref(),
            Some(expected.as_str())
        );
    }
    // 无法解析时回退到字符串前 10 位
    assert_eq!(
        local_date_key("2026-08-19 自定义"),
        Some("2026-08-19".into())
    );
    assert_eq!(local_date_key(""), None);
}

#[test]
fn session_ordering_uses_latest_activity_timestamp() {
    let summary = json!({
        "timestamp": "2026-08-20T12:53:50Z",
        "last_timestamp": "2026-08-24T14:51:00Z"
    });
    assert_eq!(timestamp_of(&summary), "2026-08-24T14:51:00Z");

    let legacy = json!({ "timestamp": "2026-08-20T12:53:50Z" });
    assert_eq!(timestamp_of(&legacy), "2026-08-20T12:53:50Z");
}

#[test]
fn 配置根目录优先于环境变量并展开波浪线() {
    let configured = vec!["~/custom-codex".to_string()];
    let (roots, origin) = resolve_kind(
        Some(&configured),
        &["CODEX_SESSIONS_DIR"],
        vec![PathBuf::from("/fallback")],
    );
    assert_eq!(origin, "config");
    assert_eq!(roots, vec![dirs::home_dir().unwrap().join("custom-codex")]);
}

#[test]
fn 继承来源描述不会采用用户配置() {
    let config = crate::config::SourceRoots {
        codex: Some(vec!["/custom-codex".to_string()]),
        ..Default::default()
    };

    assert_eq!(describe_sources(&config)["codex"]["origin"], "config");
    assert_ne!(describe_inherited_sources()["codex"]["origin"], "config");
}

#[test]
fn omp来源声明独立于pi且根目录可配置() {
    let config = crate::config::SourceRoots {
        omp: Some(vec!["~/omp-custom".to_string()]),
        ..Default::default()
    };

    assert_eq!(describe_sources(&config)["omp"]["origin"], "config");

    let omp_sources: Vec<_> = configured_sources(&config)
        .into_iter()
        .filter(|source| source.kind == "omp")
        .collect();
    assert_eq!(omp_sources.len(), 1);
    assert_eq!(omp_sources[0].display_name, "Oh My Pi");
    assert_eq!(
        omp_sources[0].root,
        dirs::home_dir().unwrap().join("omp-custom")
    );
    assert!(matches!(omp_sources[0].format, SourceFormat::Omp));
    // 同配置下 Pi 来源保留默认根，不受 omp 配置影响。
    let pi_sources: Vec<_> = configured_sources(&config)
        .into_iter()
        .filter(|source| source.kind == "pi")
        .collect();
    assert_eq!(pi_sources.len(), 1);
    assert_eq!(
        pi_sources[0].root,
        dirs::home_dir()
            .unwrap()
            .join(".pi")
            .join("agent")
            .join("sessions")
    );
}

#[test]
fn 受保护来源使用规范化后的路径身份匹配() {
    let home = dirs::home_dir().unwrap();
    let inherited = home.join(".codex").join("sessions");
    let configured = vec!["~/.codex/sessions".to_string(), "/custom-codex".to_string()];

    assert_eq!(
        describe_protected_source_roots(&configured, &[inherited]),
        vec!["~/.codex/sessions".to_string()]
    );

    let relative_name = "allsessions-protected-root-that-does-not-exist";
    let relative = vec![format!("./{relative_name}")];
    let absolute = std::env::current_dir().unwrap().join(relative_name);
    assert_eq!(
        describe_protected_source_roots(&relative, &[absolute]),
        relative
    );
}

#[test]
fn 配置空数组会停用对应来源() {
    let (roots, origin) = resolve_kind(
        Some(&Vec::new()),
        &["CODEX_SESSIONS_DIR"],
        vec![PathBuf::from("/fallback")],
    );
    assert_eq!(origin, "config");
    assert!(roots.is_empty());
}
#[test]
fn injected_context_is_detected() {
    assert!(is_synthetic_context("<environment_context>test"));
    assert!(is_synthetic_context("<apps_instructions>test"));
    assert!(is_synthetic_context("<plugins_instructions>test"));
    assert!(!is_synthetic_context("正常用户消息"));
}
#[test]
fn head_tail_keeps_boundaries() {
    let mut values = HeadTail::new(4);
    for value in 0..8 {
        values.push(value);
    }
    let (values, omitted, total) = values.finish(99);
    assert_eq!(values, vec![0, 1, 99, 6, 7]);
    assert_eq!((omitted, total), (4, 8));
}

#[test]
fn codex_summary_and_detail_are_streamed() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("session.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    for record in [
        json!({ "timestamp": "2026-01-01T00:00:00Z", "type": "session_meta", "payload": { "id": "codex-1", "cwd": "/tmp/project", "model_provider": "custom" } }),
        json!({ "timestamp": "2026-01-01T00:00:01Z", "type": "event_msg", "payload": { "type": "user_message", "message": "修复问题" } }),
        json!({ "timestamp": "2026-01-01T00:00:02Z", "type": "event_msg", "payload": { "type": "agent_message", "message": "已经完成" } }),
    ] {
        writeln!(file, "{}", record).unwrap();
    }
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let (summary, search) = parse_summary(&path, &source).unwrap();
    assert_eq!(summary["id"], "codex-1");
    assert_eq!(summary["message_count"], 2);
    assert!(search.contains("已经完成"));
    let detail = parse_detail(&path, &source).unwrap();
    assert_eq!(detail["conversation_messages"].as_array().unwrap().len(), 2);
}

#[test]
fn codex压缩rollout可被发现解析且优先未压缩副本() {
    let directory = tempdir().unwrap();
    let compressed = directory.path().join("rollout-compressed.jsonl.zst");
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
    for record in [
        json!({ "timestamp": "2026-01-01T00:00:00Z", "type": "session_meta", "payload": { "id": "codex-zst", "cwd": "/tmp/zst" } }),
        json!({ "timestamp": "2026-01-01T00:00:01Z", "type": "event_msg", "payload": { "type": "user_message", "message": "压缩会话" } }),
    ] {
        writeln!(encoder, "{}", record).unwrap();
    }
    std::fs::write(&compressed, encoder.finish().unwrap()).unwrap();

    let plain = directory.path().join("rollout-both.jsonl");
    let duplicate = directory.path().join("rollout-both.jsonl.zst");
    std::fs::write(
        &plain,
        json!({ "type": "session_meta", "payload": { "id": "codex-plain" } }).to_string(),
    )
    .unwrap();
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
    writeln!(
        encoder,
        "{}",
        json!({ "type": "session_meta", "payload": { "id": "codex-duplicate" } })
    )
    .unwrap();
    std::fs::write(&duplicate, encoder.finish().unwrap()).unwrap();

    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 2);
    let compressed_summary = store
        .summaries
        .iter()
        .find(|summary| summary["id"] == "codex-zst")
        .unwrap();
    assert_eq!(
        compressed_summary["file_path"].as_str(),
        Some(compressed.to_string_lossy().as_ref())
    );
    let plain_summary = store
        .summaries
        .iter()
        .find(|summary| summary["id"] == "codex-plain")
        .unwrap();
    assert_eq!(
        plain_summary["file_path"].as_str(),
        Some(plain.to_string_lossy().as_ref())
    );
    let detail = store.detail("codex:codex-zst").unwrap();
    assert_eq!(detail["conversation_messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        detail["summary"]["message_permanent_delete_supported"],
        false
    );
    assert!(detail["conversation_messages"][0]["_message_key"].is_string());
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    assert!(super::roots::source_matches_path(&source, &compressed));
    assert!(!super::roots::source_matches_path(
        &source,
        &directory.path().join("notes.txt")
    ));
}

#[test]
fn codex压缩与解压的分批事件会切换副本() {
    let directory = tempdir().unwrap();
    let plain = directory.path().join("rollout-switch.jsonl");
    let compressed = directory.path().join("rollout-switch.jsonl.zst");
    let contents = json!({"type":"session_meta","payload":{"id":"switch"}}).to_string();
    std::fs::write(&plain, &contents).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    std::fs::write(
        &compressed,
        zstd::stream::encode_all(contents.as_bytes(), 0).unwrap(),
    )
    .unwrap();
    store
        .refresh_paths(&BTreeSet::from([compressed.clone()]))
        .unwrap();
    assert_eq!(store.records["codex:switch"].path, plain);
    std::fs::remove_file(&plain).unwrap();
    store
        .refresh_paths(&BTreeSet::from([plain.clone()]))
        .unwrap();
    assert_eq!(store.records["codex:switch"].path, compressed);
    std::fs::write(&plain, contents).unwrap();
    store
        .refresh_paths(&BTreeSet::from([plain.clone()]))
        .unwrap();
    assert_eq!(store.records["codex:switch"].path, plain);
}

#[test]
fn codex压缩rollout拒绝超长解压行() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("rollout-large.jsonl.zst");
    let mut encoder = zstd::stream::Encoder::new(std::fs::File::create(&path).unwrap(), 0).unwrap();
    for _ in 0..33 {
        encoder.write_all(&vec![b' '; 1024 * 1024]).unwrap();
    }
    encoder.finish().unwrap();
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    assert!(
        parse_summary(&path, &source)
            .unwrap_err()
            .contains("32 MiB")
    );
    assert!(parse_detail(&path, &source).unwrap_err().contains("32 MiB"));
    std::fs::write(
        directory.path().join("rollout-healthy.jsonl"),
        json!({"type":"session_meta","payload":{"id":"healthy"}}).to_string(),
    )
    .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert!(store.records.contains_key("codex:healthy"));
    let diagnostics = store.diagnostics();
    assert_eq!(diagnostics["sources"]["codex"]["error_count"], 1);
    assert!(
        diagnostics["sources"]["codex"]["last_error"]
            .as_str()
            .unwrap()
            .contains("32 MiB")
    );
}

#[test]
fn codex整会话删除会备份两个匹配副本并保留其他会话() {
    let directory = tempdir().unwrap();
    let sources = directory.path().join("sources");
    std::fs::create_dir(&sources).unwrap();
    for (name, compressed_id) in [("same", "same"), ("different", "other"), ("unverified", "")] {
        let plain = sources.join(format!("rollout-{name}.jsonl"));
        let compressed = plain.with_extension("jsonl.zst");
        let contents = json!({"type":"session_meta","payload":{"id":name}}).to_string();
        std::fs::write(&plain, contents).unwrap();
        let contents = json!({"type":"session_meta","payload":{"id":compressed_id}}).to_string();
        std::fs::write(
            &compressed,
            zstd::stream::encode_all(contents.as_bytes(), 0).unwrap(),
        )
        .unwrap();
    }
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&sources)),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let backup_root = directory.path().join("backups");
    let backup = |kind: &str, id: &str, paths: &[PathBuf]| {
        crate::deletion_backup::create_at(&backup_root, "delete_session", kind, id, paths, None)
    };
    let error = store
        .delete_session_with_backup("codex:unverified", |_, _, _| {
            panic!("副本 ID 缺失时不应开始备份")
        })
        .unwrap_err();
    assert!(error.message.contains("ID"));
    assert!(sources.join("rollout-unverified.jsonl").exists());
    let error = store
        .delete_session_with_backup("codex:same", |_, _, _| Ok(json!({"copied_files":1})))
        .unwrap_err();
    assert_eq!(error.code, crate::error::ApiError::FILE_CHANGED);
    assert!(sources.join("rollout-same.jsonl").exists());
    assert!(sources.join("rollout-same.jsonl.zst").exists());

    let blocked_root = directory.path().join("blocked");
    std::fs::write(&blocked_root, "合成内容").unwrap();
    assert!(
        store
            .delete_session_with_backup("codex:same", |kind, id, paths| {
                crate::deletion_backup::create_at(
                    &blocked_root,
                    "delete_session",
                    kind,
                    id,
                    paths,
                    Some(crate::deletion_backup::SecretString::from(
                        "synthetic passphrase".to_owned(),
                    )),
                )
            })
            .is_err()
    );
    assert!(sources.join("rollout-same.jsonl").exists());
    assert!(sources.join("rollout-same.jsonl.zst").exists());

    let result = store
        .delete_session_with_backup("codex:same", backup)
        .unwrap();
    assert_eq!(result["deleted_files"], 2);
    assert_eq!(result["backup"]["copied_files"], 2);
    assert!(!sources.join("rollout-same.jsonl").exists());
    assert!(!sources.join("rollout-same.jsonl.zst").exists());

    let result = store
        .delete_session_with_backup("codex:different", backup)
        .unwrap();
    assert_eq!(result["deleted_files"], 1);
    assert!(sources.join("rollout-different.jsonl.zst").exists());
    store.refresh().unwrap();
    assert!(store.records.contains_key("codex:other"));
    assert!(!store.records.contains_key("codex:same"));
}

#[test]
fn codex_custom_tool_call归一化为工具调用与结果() {
    let mut tool_names = HashMap::new();
    let call = json!({
        "type": "response_item",
        "timestamp": "2026-01-01T00:00:01Z",
        "payload": {
            "type": "custom_tool_call",
            "name": "exec",
            "call_id": "call-1",
            "input": "const r=await Promise.allSettled([tools.exec_command({cmd:\"git status --short\"})])"
        }
    });
    let messages =
        super::parse::conversation_messages(&call, "2026-01-01T00:00:01Z", &mut tool_names);
    assert_eq!(messages.len(), 1);
    let mut message = messages[0].clone();
    assert_eq!(message["role"], "tool");
    assert_eq!(message["tool_kind"], "tool_call");
    assert_eq!(message["tool_name"], "exec");
    assert_eq!(message["tool_call_id"], "call-1");
    assert!(
        message["text"]
            .as_str()
            .unwrap()
            .contains("git status --short")
    );
    super::parse::annotate_activity(&mut message);
    assert_eq!(message["command_name"], "git");

    let output = json!({
        "type": "response_item",
        "timestamp": "2026-01-01T00:00:02Z",
        "payload": {
            "type": "custom_tool_call_output",
            "call_id": "call-1",
            "output": "工作区干净"
        }
    });
    let messages =
        super::parse::conversation_messages(&output, "2026-01-01T00:00:02Z", &mut tool_names);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "tool");
    assert_eq!(messages[0]["tool_kind"], "tool_result");
    assert_eq!(messages[0]["tool_name"], "exec");
    assert_eq!(messages[0]["text"], "工作区干净");
}

#[test]
fn 永久删除单条消息只移除对应原始记录() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("session.jsonl");
    let records = [
        json!({ "timestamp": "2026-01-01T00:00:00Z", "type": "session_meta", "payload": { "id": "codex-1", "cwd": "/tmp/project" } }),
        json!({ "timestamp": "2026-01-01T00:00:01Z", "type": "event_msg", "payload": { "type": "user_message", "message": "删除我" } }),
        json!({ "timestamp": "2026-01-01T00:00:02Z", "type": "event_msg", "payload": { "type": "agent_message", "message": "保留我" } }),
    ];
    std::fs::write(
        &path,
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let detail = parse_detail(&path, &source).unwrap();
    let delete_ref = detail["conversation_messages"][0]["_delete_ref"].clone();
    let retained_message_key = detail["conversation_messages"][1]["_message_key"].clone();

    delete_jsonl_message(&path, &delete_ref).unwrap();

    let updated = std::fs::read_to_string(&path).unwrap();
    assert!(!updated.contains("删除我"));
    assert!(updated.contains("保留我"));
    assert!(updated.contains("session_meta"));
    let reparsed = parse_detail(&path, &source).unwrap();
    assert_eq!(
        reparsed["conversation_messages"][0]["_message_key"],
        retained_message_key
    );
}

#[test]
fn 原始记录变化后拒绝使用旧消息标识删除() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("session.jsonl");
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-1\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"旧内容\"}}\n"
            ),
        )
        .unwrap();
    let detail = parse_detail(&path, &source).unwrap();
    let delete_ref = detail["conversation_messages"][0]["_delete_ref"].clone();
    std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-1\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"新内容\"}}\n"
            ),
        )
        .unwrap();

    assert!(delete_jsonl_message(&path, &delete_ref).is_err());
    assert!(std::fs::read_to_string(&path).unwrap().contains("新内容"));
}

#[test]
fn claude_tool_blocks_keep_tool_semantics() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("claude.jsonl");
    let record = json!({
        "timestamp": "2026-01-01T00:00:00Z", "type": "assistant", "sessionId": "claude-1", "cwd": "/tmp/project",
        "message": { "role": "assistant", "content": [
            { "type": "thinking", "thinking": "内部推理" },
            { "type": "tool_use", "id": "tool-1", "name": "Read", "input": { "path": "a.rs" } }
        ] }
    });
    std::fs::write(&path, format!("{record}\n")).unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: directory.path().into(),
        format: SourceFormat::Claude,
        archived: false,
    };
    let detail = parse_detail(&path, &source).unwrap();
    assert_eq!(detail["summary"]["model_provider"], "anthropic");
    assert_eq!(detail["summary"]["tool_count"], 1);
    assert_eq!(detail["conversation_messages"][1]["tool_name"], "Read");
    assert_eq!(
        detail["conversation_messages"][0]["synthetic_context"],
        true
    );
}

#[test]
fn claude标题事件优先自定义再ai并回退首条用户消息() {
    let directory = tempdir().unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: directory.path().into(),
        format: SourceFormat::Claude,
        archived: false,
    };
    let custom = directory.path().join("custom.jsonl");
    std::fs::write(
        &custom,
        [
            json!({"type":"ai-title","aiTitle":"AI 标题","sessionId":"custom"}).to_string(),
            json!({"type":"custom-title","customTitle":"自定义标题","sessionId":"custom"}).to_string(),
            json!({"type":"user","message":{"role":"user","content":"首条消息"},"sessionId":"custom"}).to_string(),
        ]
        .join("\n"),
    )
    .unwrap();
    let (summary, _) = parse_summary(&custom, &source).unwrap();
    assert_eq!(summary["title"], "自定义标题");

    let ai = directory.path().join("ai.jsonl");
    std::fs::write(
        &ai,
        [
            json!({"type":"ai-title","aiTitle":"AI 标题","sessionId":"ai"}).to_string(),
            json!({"type":"user","message":{"role":"user","content":"首条消息"},"sessionId":"ai"})
                .to_string(),
        ]
        .join("\n"),
    )
    .unwrap();
    let (summary, _) = parse_summary(&ai, &source).unwrap();
    assert_eq!(summary["title"], "AI 标题");

    let fallback = directory.path().join("fallback.jsonl");
    std::fs::write(
        &fallback,
        json!({"type":"user","message":{"role":"user","content":"首条消息"},"sessionId":"fallback"}).to_string(),
    )
    .unwrap();
    let (summary, _) = parse_summary(&fallback, &source).unwrap();
    assert_eq!(summary["title"], "首条消息");
}

#[test]
fn 删除混合记录中的文本时同步移除关联工具结果() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("claude.jsonl");
    let records = [
        json!({
            "timestamp": "2026-01-01T00:00:00Z", "type": "assistant", "sessionId": "claude-1",
            "message": { "role": "assistant", "content": [
                { "type": "text", "text": "删除这段说明" },
                { "type": "tool_use", "id": "tool-1", "name": "Read", "input": { "path": "a.rs" } }
            ] }
        }),
        json!({
            "timestamp": "2026-01-01T00:00:01Z", "type": "user", "sessionId": "claude-1",
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "tool-1", "content": "文件内容" }
            ] }
        }),
    ];
    std::fs::write(
        &path,
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: directory.path().into(),
        format: SourceFormat::Claude,
        archived: false,
    };
    let detail = parse_detail(&path, &source).unwrap();
    let delete_ref = detail["conversation_messages"][0]["_delete_ref"].clone();

    delete_jsonl_message(&path, &delete_ref).unwrap();

    let updated = std::fs::read_to_string(&path).unwrap();
    assert!(!updated.contains("删除这段说明"));
    assert!(!updated.contains("tool-1"));
    assert!(!updated.contains("文件内容"));
}

#[test]
fn 旧版历史变动更新索引且整组刷新补齐缺失索引() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("claude");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();
    std::fs::write(
        sessions.join("s1.json"),
        r#"{"sessionId":"s1","cwd":"/tmp/project","startedAt":1767225600000}"#,
    )
    .unwrap();
    let history = root.join("history.jsonl");
    let write = |text: &str| {
        std::fs::write(
            &history,
            json!({"sessionId":"s1","display":text,"timestamp":1767225601000_i64}).to_string(),
        )
        .unwrap()
    };
    write("旧版历史检索词");
    let config = crate::config::AppConfig {
        sources: claude_roots_config(std::slice::from_ref(&root)),
        ..Default::default()
    };
    let watched = watch_roots_for(&config.sources);
    assert_eq!(watched[&root], notify::RecursiveMode::NonRecursive);
    assert_eq!(
        watched[&root.join("sessions")],
        notify::RecursiveMode::Recursive
    );
    let cache = crate::cache::IndexCache::open_at(&directory.path().join("index.sqlite"));
    let mut store = SessionStore::with_index(&config, cache);
    store.refresh().unwrap();
    assert_eq!(message_hit_count(&store, "旧版历史检索词"), 1);
    write("更新后的历史检索词");
    let paths = BTreeSet::from([history]);
    assert!(store.refresh_paths(&paths).unwrap());
    assert_eq!(message_hit_count(&store, "旧版历史检索词"), 0);
    assert_eq!(message_hit_count(&store, "更新后的历史检索词"), 1);
    store
        .index_cache
        .search
        .invalidate("claude_code:s1")
        .unwrap();
    assert_eq!(message_hit_count(&store, "更新后的历史检索词"), 0);
    assert!(store.refresh_paths(&paths).unwrap());
    assert_eq!(message_hit_count(&store, "更新后的历史检索词"), 1);
}

#[test]
fn legacy_claude_metadata_reads_history() {
    let directory = tempdir().unwrap();
    let claude_root = directory.path().join(".claude");
    let sessions_root = claude_root.join("sessions");
    std::fs::create_dir_all(&sessions_root).unwrap();
    let path = sessions_root.join("s1.json");
    std::fs::write(
        &path,
        json!({
            "sessionId": "s1",
            "cwd": "/tmp/project",
            "startedAt": 1_767_225_600_000_i64
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
            claude_root.join("history.jsonl"),
            concat!(
                "{\"sessionId\":\"other\",\"display\":\"ignore\"}\n",
                "{\"sessionId\":\"s1\",\"timestamp\":1767225601000,\"display\":\"legacy prompt\",\"project\":\"/tmp/project\"}\n"
            ),
        )
        .unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: sessions_root,
        format: SourceFormat::Claude,
        archived: false,
    };

    let detail = parse_detail(&path, &source).unwrap();
    assert_eq!(detail["summary"]["legacy_format"], true);
    assert_eq!(detail["summary"]["timestamp"], "2026-01-01T00:00:00.000Z");
    assert_eq!(detail["summary"]["event_count"], 2);
    assert_eq!(detail["conversation_messages"][0]["text"], "legacy prompt");
    assert_eq!(detail["raw_events"].as_array().unwrap().len(), 2);

    assert_eq!(delete_legacy_session(&path, "s1").unwrap(), 2);
    assert!(!path.exists());
    let history = std::fs::read_to_string(claude_root.join("history.jsonl")).unwrap();
    assert!(history.contains("other"));
    assert!(!history.contains("legacy prompt"));
}

#[test]
fn large_detail_keeps_bounded_head_and_tail() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("large.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(
        file,
        "{}",
        json!({ "type": "session_meta", "payload": { "id": "large", "model_provider": "custom" } })
    )
    .unwrap();
    for index in 0..(DETAIL_EVENT_LIMIT + 200) {
        writeln!(file, "{}", json!({ "type": "event_msg", "payload": { "type": "user_message", "message": format!("message-{index}") } })).unwrap();
    }
    let source = Source {
        kind: "codex",
        display_name: "Codex",
        root: directory.path().into(),
        format: SourceFormat::Codex,
        archived: false,
    };
    let detail = parse_detail(&path, &source).unwrap();
    assert!(detail["conversation_messages"].as_array().unwrap().len() <= DETAIL_MESSAGE_LIMIT + 1);
    assert!(detail["raw_events"].as_array().unwrap().len() <= DETAIL_EVENT_LIMIT + 1);
    assert_eq!(detail["summary"]["detail_truncated"], true);
}

#[test]
fn search_matches_separated_terms() {
    assert!(search_query_matches(
        "Repair provider history safely",
        "repair safely"
    ));
    assert!(search_query_matches("请分析隐藏的子代理会话", "隐藏 会话"));
    assert!(!search_query_matches(
        "Repair history safely",
        "repair provider"
    ));
}

#[test]
fn error_and_result_records_keep_system_semantics() {
    let mut tools = HashMap::new();
    let codex_error = generic_conversation_message(
        &json!({ "type": "event_msg", "payload": { "type": "error", "message": "failed" } }),
        "",
        &mut tools,
    )
    .unwrap();
    assert_eq!(codex_error["role"], "system");
    assert_eq!(codex_error["is_error"], true);

    let claude_result = generic_conversation_message(
        &json!({ "type": "result", "subtype": "error_during_execution", "error": "boom" }),
        "",
        &mut tools,
    )
    .unwrap();
    assert_eq!(claude_result["role"], "system");
    assert_eq!(claude_result["text"], "boom");
    assert_eq!(claude_result["is_error"], true);
}

#[test]
fn file_change_refreshes_only_the_affected_session() {
    let directory = tempdir().unwrap();
    let first = directory.path().join("first.jsonl");
    let second = directory.path().join("second.jsonl");
    let session = |id: &str, message: &str| {
        format!(
            "{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": id, "model_provider": "custom" } }),
            json!({ "type": "event_msg", "payload": { "type": "user_message", "message": message } })
        )
    };
    std::fs::write(&first, session("first", "old first")).unwrap();
    std::fs::write(&second, session("second", "keep second")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().into()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    std::fs::write(&second, "not valid json\n").unwrap();
    std::fs::write(&first, session("first", "new first")).unwrap();

    store
        .refresh_paths(&BTreeSet::from([first.clone()]))
        .unwrap();

    assert!(store.records.contains_key("codex:second"));
    assert!(
        store.records["codex:first"]
            .search_text
            .contains("new first")
    );
}

#[test]
fn incremental_refresh_keeps_source_diagnostics_current() {
    let directory = tempdir().unwrap();
    let first = directory.path().join("first.jsonl");
    let second = directory.path().join("second.jsonl");
    let session = |id: &str| {
        format!(
            "{}\n",
            json!({ "type": "session_meta", "payload": { "id": id } })
        )
    };
    std::fs::write(&first, session("first")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().into()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(
        store.diagnostics()["sources"]["codex"]["discovered_files"],
        1
    );

    std::fs::write(&second, session("second")).unwrap();
    store
        .refresh_paths(&BTreeSet::from([second.clone()]))
        .unwrap();
    assert_eq!(
        store.diagnostics()["sources"]["codex"]["discovered_files"],
        2
    );

    std::fs::remove_file(&first).unwrap();
    store
        .refresh_paths(&BTreeSet::from([first.clone()]))
        .unwrap();
    let diagnostics = store.diagnostics();
    assert_eq!(diagnostics["sources"]["codex"]["discovered_files"], 1);
    assert_eq!(diagnostics["sources"]["codex"]["error_count"], 0);

    store
        .refresh_paths(&BTreeSet::from([directory.path().to_path_buf()]))
        .unwrap();
    assert_eq!(
        store.diagnostics()["sources"]["codex"]["discovered_files"],
        1
    );
}

#[test]
fn split_path_list_drops_empty_segments() {
    let joined = std::env::join_paths(["/a/b", "", "/c/d"]).unwrap();
    let paths = split_path_list(joined.as_os_str());
    let expected = vec![PathBuf::from("/a/b"), PathBuf::from("/c/d")];
    assert_eq!(paths, expected);

    let single = std::env::join_paths(["/only/one"]).unwrap();
    assert_eq!(split_path_list(single.as_os_str()).len(), 1);
}

#[test]
fn tilde_segments_expand_to_home() {
    let joined = std::env::join_paths(["~/codex/sessions"]).unwrap();
    let paths = split_path_list(joined.as_os_str());
    let home = dirs::home_dir().unwrap();
    assert_eq!(paths, vec![home.join("codex").join("sessions")]);
}

#[cfg(windows)]
#[test]
fn windows_backslash_tilde_expands_to_home() {
    let joined = std::env::join_paths(["~\\.codex"]).unwrap();
    let paths = split_path_list(joined.as_os_str());
    let home = dirs::home_dir().unwrap();
    assert_eq!(paths, vec![home.join(".codex")]);
}

#[cfg(windows)]
#[test]
fn same_file_with_different_path_case_is_indexed_once() {
    let first = tempdir().unwrap();
    std::fs::write(first.path().join("session.jsonl"), "{}\n").unwrap();
    let alternate = PathBuf::from(first.path().to_string_lossy().to_uppercase());
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[first.path().into(), alternate]),
        index_cache: IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };

    store.refresh().unwrap();

    assert_eq!(store.summaries.len(), 1);
}

#[test]
fn sources_from_paths_builds_one_source_per_root_in_order() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let missing = first.path().join("missing");
    let sources = sources_from_paths(
        &[first.path().into(), second.path().into(), missing.clone()],
        &[],
        &[],
        &[],
    );
    // 尚未创建的目录也要保留，等它出现后 refresh 才能重新发现
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0].root, first.path());
    assert_eq!(sources[1].root, second.path());
    assert_eq!(sources[2].root, missing);
    assert!(sources.iter().all(|source| source.kind == "codex"));
    assert!(sources.iter().all(|source| !source.archived));

    let archived_sources = sources_from_paths(&[], &[second.path().into()], &[], &[]);
    assert_eq!(archived_sources.len(), 1);
    assert_eq!(archived_sources[0].kind, "codex_archived");
    assert!(archived_sources[0].archived);
}

#[test]
fn sources_from_paths_registers_both_claude_layouts_per_root() {
    let with_projects = tempdir().unwrap();
    let projects = with_projects.path().join("projects");
    std::fs::create_dir_all(&projects).unwrap();
    let legacy = tempdir().unwrap();
    let legacy_sessions = legacy.path().join("sessions");
    std::fs::create_dir_all(&legacy_sessions).unwrap();

    let sources = sources_from_paths(
        &[],
        &[],
        &[with_projects.path().into(), legacy.path().into()],
        &[],
    );
    assert_eq!(sources.len(), 4);
    assert_eq!(sources[0].root, projects);
    assert_eq!(sources[1].root, with_projects.path().join("sessions"));
    assert_eq!(sources[2].root, legacy.path().join("projects"));
    assert_eq!(sources[3].root, legacy_sessions);
    assert!(sources.iter().all(|source| {
        source.kind == "claude_code" && matches!(source.format, SourceFormat::Claude)
    }));
}

#[test]
fn claude_modern_and_legacy_sessions_are_scanned_together() {
    let directory = tempdir().unwrap();
    let claude_root = directory.path().join(".claude");
    let projects_root = claude_root.join("projects");
    let sessions_root = claude_root.join("sessions");
    std::fs::create_dir_all(&projects_root).unwrap();
    std::fs::create_dir_all(&sessions_root).unwrap();
    std::fs::write(
            projects_root.join("modern.jsonl"),
            concat!(
                "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"modern\"},",
                "\"timestamp\":\"2026-08-20T01:00:00.000Z\",\"cwd\":\"/modern\",\"sessionId\":\"modern\"}\n"
            ),
        )
        .unwrap();
    std::fs::write(
        sessions_root.join("legacy.json"),
        json!({
            "sessionId": "legacy",
            "prompt": "legacy",
            "cwd": "/legacy",
            "startedAt": 1_766_016_000_000_i64,
            "entries":[{"type":"user","message":{"role":"user","content":[
                {"type":"text","text":"legacy"},
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}
            ]}}]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        sessions_root.join("modern.json"),
        json!({
            "sessionId": "modern",
            "prompt": "legacy duplicate",
            "cwd": "/legacy",
            "startedAt": 1_766_016_000_000_i64
        })
        .to_string(),
    )
    .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: crate::config::SourceRoots {
            claude: Some(vec![claude_root.to_string_lossy().into_owned()]),
            claude_cowork: Some(Vec::new()),
            codex: Some(Vec::new()),
            codex_archived: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(Vec::new()),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(Vec::new()),
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };

    store.refresh().unwrap();

    assert!(store.records.contains_key("claude_code:modern"));
    assert!(store.records.contains_key("claude_code:legacy"));
    assert_eq!(store.records.len(), 2);
    let detail = store.detail("claude_code:legacy").unwrap();
    let image = &detail["conversation_messages"][1]["attachments"][0]["locator"];
    assert_eq!(
        store.read_attachment("claude_code:legacy", image).unwrap()["data_url"],
        TEST_IMAGE
    );
    assert_eq!(
        store.records["claude_code:modern"].path,
        projects_root.join("modern.jsonl")
    );
}

#[test]
fn duplicate_session_id_across_roots_keeps_first_root() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let session = |message: &str| {
        format!(
            "{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": "dup", "model_provider": "custom" } }),
            json!({ "type": "event_msg", "payload": { "type": "user_message", "message": message } })
        )
    };
    std::fs::write(first.path().join("a.jsonl"), session("first root only")).unwrap();
    std::fs::write(second.path().join("b.jsonl"), session("second root copy")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[first.path().into(), second.path().into()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.records.len(), 1);
    let record = &store.records["codex:dup"];
    assert_eq!(record.source.root, first.path());
    assert!(record.search_text.contains("first root only"));
    assert!(!record.search_text.contains("second root copy"));
}

#[test]
fn 新版kimi读取回退历史并刷新元数据及去重迁移副本() {
    let directory = tempdir().unwrap();
    let modern = directory.path().join("new");
    let legacy = directory.path().join("old");
    let session = modern.join("sessions/wd_demo/ses_old-1");
    let agent = session.join("agents/main");
    std::fs::create_dir_all(&agent).unwrap();
    let old_session = legacy.join("sessions/hash/old-1");
    std::fs::create_dir_all(&old_session).unwrap();
    std::fs::write(old_session.join("wire.jsonl"),
        json!({"timestamp": 1787184000, "message": {"type": "TurnBegin", "payload": {"user_input": "旧副本"}}}).to_string()).unwrap();
    let state_path = session.join("state.json");
    let mut metadata = json!({"title": "新版会话", "custom": {"imported_from_kimi_cli": true, "kimi_cli_session_id": "old-1"}});
    std::fs::write(&state_path, metadata.to_string()).unwrap();
    let index_path = modern.join("session_index.jsonl");
    std::fs::write(
        &index_path,
        json!({"sessionId":"ses_old-1","workDir":"/work/kimi"}).to_string(),
    )
    .unwrap();
    let records = vec![
        json!({"type":"metadata","protocol_version":"1.5","created_at":1787184000000_i64}),
        json!({"type":"llm.request","provider":"moonshot","model":"kimi-test"}),
        json!({"type":"context.append_message","message":{"role":"user","id":"u1","content":[{"type":"text","text":"检查项目"}],"toolCalls":[]}}),
        json!({"type":"context.append_loop_event","event":{"type":"step.begin","uuid":"step1"}}),
        json!({"type":"context.append_loop_event","event":{"type":"content.part","stepUuid":"step1","part":{"type":"think","think":"先检查"}}}),
        json!({"type":"context.append_loop_event","event":{"type":"content.part","stepUuid":"step1","part":{"type":"text","text":"正在"}}}),
        json!({"type":"context.append_loop_event","event":{"type":"content.part","stepUuid":"step1","part":{"type":"text","text":"检查"}}}),
        json!({"type":"context.append_loop_event","event":{"type":"tool.call","stepUuid":"step1","toolCallId":"c1","name":"Bash","args":{"command":"pwd"}}}),
        json!({"type":"context.append_loop_event","event":{"type":"tool.result","toolCallId":"c1","result":{"output":"命令失败","isError":true}}}),
        json!({"type":"context.append_loop_event","event":{"type":"step.end","uuid":"step1","finishReason":"stop"}}),
        json!({"type":"context.append_message","message":{"role":"assistant","content":[{"type":"text","text":"第一条完整回复"}],"toolCalls":[]}}),
        json!({"type":"context.append_message","message":{"role":"assistant","content":[{"type":"text","text":"第二条完整回复"}],"toolCalls":[]}}),
        json!({"type":"context.append_message","message":{"role":"user","origin":{"kind":"injection","ownerPromptId":"u2"},"content":[{"type":"text","text":"撤回附带上下文"}],"toolCalls":[]}}),
        json!({"type":"context.append_message","message":{"role":"user","id":"u2","content":[{"type":"text","text":"撤回的问题"}],"toolCalls":[]}}),
        json!({"type":"context.append_message","message":{"role":"assistant","content":[{"type":"text","text":"撤回的回答"}],"toolCalls":[]}}),
        json!({"type":"context.undo","count":1}),
        json!({"type":"context.apply_compaction","summary":"历史摘要","compactedCount":4,"keptUserMessageCount":1}),
        json!({"type":"context.clear"}),
        json!({"type":"context.append_message","message":{"role":"user","content":[{"type":"text","text":"清空后撤回"}],"toolCalls":[]}}),
        json!({"type":"context.undo","count":1}),
        json!({"type":"context.append_message","message":{"role":"user","content":[{"type":"text","text":"继续工作"},{"type":"image_url","imageUrl":{"url":"blob:fixture"}}],"toolCalls":[]}}),
    ];
    let wire = records
        .into_iter()
        .enumerate()
        .map(|(i, mut record)| {
            record["time"] = json!(1787184000000_i64 + i as i64 * 1000);
            record.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let path = agent.join("wire.jsonl");
    std::fs::write(&path, &wire).unwrap();
    let child = session.join("agents/agent-0");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::write(child.join("wire.jsonl"), &wire).unwrap();
    let mut config = codex_roots_config(&[]);
    config.kimi = Some(vec![
        modern.to_string_lossy().into_owned(),
        legacy.to_string_lossy().into_owned(),
    ]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.records.len(), 2);
    let record = &store.records["kimi:old-1"];
    assert_eq!(record.path, path);
    assert_eq!(record.summary["id"], "ses_old-1");
    assert_eq!(record.summary["cwd"], "/work/kimi");
    assert_eq!(record.summary["title"], "新版会话");
    assert_eq!(record.summary["model_provider"], "moonshot");
    assert!(record.search_text.contains("正在检查"));
    assert!(!record.search_text.contains("撤回"));
    assert_eq!(
        store.records["kimi:ses_old-1:subagent:agent-0"].summary["hidden"],
        true
    );
    let mut exported = Vec::new();
    let detail = super::kimi::visit_detail(&path, &record.source, &mut |message| {
        exported.push(message.clone())
    })
    .unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(&exported, messages);
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == "第一条完整回复")
    );
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == "第二条完整回复")
    );
    assert!(messages.iter().any(|message| message["text"] == "检查项目"));
    assert!(
        messages
            .iter()
            .any(|message| message["text"] == "历史摘要" && message["synthetic_context"] == true)
    );
    assert!(
        messages.last().unwrap()["text"]
            .as_str()
            .unwrap()
            .contains("[image]")
    );
    let result = messages
        .iter()
        .find(|message| message["tool_kind"] == "tool_result")
        .unwrap();
    assert_eq!(result["tool_name"], "Bash");
    assert_eq!(result["is_error"], true);
    assert!(
        messages
            .iter()
            .all(|message| message["_delete_ref"].is_null())
    );
    assert!(
        detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "context.undo")
    );
    metadata["title"] = json!("改名后");
    std::fs::write(&state_path, metadata.to_string()).unwrap();
    std::fs::write(
        &index_path,
        json!({"sessionId":"ses_old-1","workDir":"/work/moved"}).to_string(),
    )
    .unwrap();
    store
        .refresh_paths(&BTreeSet::from([state_path, index_path]))
        .unwrap();
    let refreshed = store.summary_for_key("kimi:old-1").unwrap();
    assert_eq!(refreshed["title"], "改名后");
    assert_eq!(refreshed["cwd"], "/work/moved");
    assert_eq!(std::fs::read_to_string(path).unwrap(), wire);
}

#[test]
fn grok展示回放接入搜索刷新并保持只读() {
    let directory = tempdir().unwrap();
    let session = directory.path().join("sessions/encoded-project/grok-main");
    std::fs::create_dir_all(&session).unwrap();
    let meta_path = session.join("summary.json");
    let mut metadata = json!({"info":{"id":"grok-main","cwd":"/work/grok"},"generated_title":"Grok 项目检查","created_at":"2026-10-01T00:00:00Z","updated_at":"2026-10-01T00:01:00Z","current_model_id":"grok-code","session_kind":"fork","parent_session_id":"parent"});
    std::fs::write(&meta_path, metadata.to_string()).unwrap();
    let acp = |update: Value| json!({"timestamp":1790812800,"method":"session/update","params":{"sessionId":"grok-main","update":update}});
    let xai = |update: Value| json!({"timestamp":1790812800,"method":"_x.ai/session/update","params":{"sessionId":"grok-main","update":update}});
    let chunk =
        |tag: &str, text: &str| json!({"sessionUpdate":tag,"content":{"type":"text","text":text}});
    let records = vec![
        acp(
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"检查"},"_meta":{"promptIndex":0}}),
        ),
        acp(
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"项目"},"_meta":{"promptIndex":0}}),
        ),
        acp(chunk("agent_thought_chunk", "先查看目录")),
        acp(chunk("agent_message_chunk", "正在")),
        acp(chunk("agent_message_chunk", "检查")),
        acp(
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"后台上下文"},"_meta":{"hostTurn":true}}),
        ),
        acp(
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"撤回的问题"},"_meta":{"promptIndex":1}}),
        ),
        acp(chunk("agent_message_chunk", "撤回的回复")),
        xai(
            json!({"sessionUpdate":"rewind_marker","target_prompt_index":1,"created_at":"2026-10-01T00:00:00Z"}),
        ),
        acp(
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"执行命令"},"_meta":{"promptIndex":1}}),
        ),
        acp(
            json!({"sessionUpdate":"tool_call","toolCallId":"call-1","title":"Bash","status":"pending","rawInput":{"command":"pwd"}}),
        ),
        acp(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"in_progress","rawOutput":"中间输出"}),
        ),
        acp(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"failed","rawOutput":"权限不足"}),
        ),
        acp(chunk("agent_message_chunk", "命令失败")),
        xai(json!({"sessionUpdate":"turn_completed","prompt_id":"p1","stop_reason":"end_turn"})),
        acp(chunk("agent_message_chunk", "新的回复")),
        acp(
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"image","uri":"fixture.png","mimeType":"image/png"}}),
        ),
        xai(
            json!({"sessionUpdate":"compaction_checkpoint","checkpoint_id":"c1","prompt_index_at_compaction":2}),
        ),
    ];
    let wire = records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let path = session.join("updates.jsonl");
    std::fs::write(&path, &wire).unwrap();
    std::fs::write(session.join("fixture.png"), TEST_IMAGE_BYTES).unwrap();
    // 模型上下文不作为第二份会话，子代理仍在正常会话目录内。
    std::fs::write(session.join("chat_history.jsonl"), "不应读取").unwrap();
    let child = session.parent().unwrap().join("grok-child");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::write(child.join("summary.json"), json!({"info":{"id":"grok-child","cwd":"/work/grok"},"session_kind":"subagent","parent_session_id":"grok-main"}).to_string()).unwrap();
    std::fs::write(
        child.join("updates.jsonl"),
        json!({"sessionId":"grok-child","update":chunk("user_message_chunk","子任务")}).to_string(),
    )
    .unwrap();
    let mut config = codex_roots_config(&[]);
    config.grok = Some(vec![directory.path().to_string_lossy().into_owned()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.records.len(), 2);
    assert_eq!(store.records["grok:grok-main"].summary["hidden"], false);
    assert_eq!(store.records["grok:grok-child"].summary["hidden"], true);
    assert_eq!(store.records["grok:grok-main"].summary["cwd"], "/work/grok");
    assert_eq!(
        store.records["grok:grok-main"].summary["model_provider"],
        "unknown"
    );
    let detail = store.detail("grok:grok-main").unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["text"] == "检查项目"));
    assert!(messages.iter().any(|m| m["text"] == "正在检查"));
    assert!(messages.iter().any(|m| m["source_subtype"] == "thinking"));
    assert!(
        messages
            .iter()
            .any(|m| m["text"] == "后台上下文" && m["synthetic_context"] == true)
    );
    assert!(messages.iter().any(|m| m["text"] == "新的回复[image]"));
    let image_message = messages
        .iter()
        .find(|m| m["text"] == "新的回复[image]")
        .unwrap();
    let image = &image_message["attachments"][0]["locator"];
    assert_eq!(
        store.read_attachment("grok:grok-main", image).unwrap()["data_url"],
        TEST_IMAGE
    );
    assert!(
        !messages
            .iter()
            .any(|m| m["text"].as_str().unwrap_or_default().contains("撤回"))
    );
    let tools = messages
        .iter()
        .filter(|m| m["tool_call_id"] == "call-1")
        .collect::<Vec<_>>();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[1]["text"], "权限不足");
    assert_eq!(tools[1]["tool_name"], "Bash");
    assert_eq!(tools[1]["is_error"], true);
    assert!(
        messages
            .iter()
            .all(|m| m["_message_key"].is_string() && m["_delete_ref"].is_null())
    );
    assert!(
        detail["raw_events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "rewind_marker")
    );
    let workspace = crate::workspace::WorkspaceSnapshot::default();
    let hits = store
        .search(
            &HashMap::from([("q".into(), "正在检查".into())]),
            &workspace,
        )
        .unwrap();
    assert_eq!(hits["sessions"].as_array().unwrap().len(), 1);
    let removed = store
        .search(&HashMap::from([("q".into(), "撤回".into())]), &workspace)
        .unwrap();
    assert!(removed["sessions"].as_array().unwrap().is_empty());
    assert!(store.delete_session("grok:grok-main", None).is_err());
    let usage_path = session.join("usage.json");
    let totals = json!({"inputTokens":120,"cachedReadTokens":80,"cacheCreationTokens":10,"outputTokens":30,"reasoningTokens":21});
    let mut turn = totals.clone();
    turn["endedAt"] = json!("2026-10-01T00:01:00Z");
    turn["modelUsage"] = json!({"grok-4.7":totals});
    std::fs::write(
        &usage_path,
        json!({"sessionId":"grok-main","session":totals,"turns":[turn]}).to_string(),
    )
    .unwrap();
    store
        .refresh_paths(&BTreeSet::from([usage_path.clone()]))
        .unwrap();
    let usage_detail = store.detail("grok:grok-main").unwrap();
    assert_eq!(usage_detail["usage_event_count"], 1);
    let usage = &store.records["grok:grok-main"].summary["usage"];
    assert_eq!(usage_detail["summary"]["usage"], *usage);
    assert_eq!(
        usage["by_model"]["grok-4.7"]["totals"],
        json!({"input":30,"output":30,"cache_read":80,"cache_write":10})
    );
    let incomplete = json!({"sessionId":"grok-main","session":totals,"turns":[{"inputTokens":1}]});
    std::fs::write(&usage_path, incomplete.to_string()).unwrap();
    store
        .refresh_paths(&BTreeSet::from([usage_path.clone()]))
        .unwrap();
    let incomplete_detail = store.detail("grok:grok-main").unwrap();
    assert_eq!(
        incomplete_detail["summary"]["usage"]["undated"]["input"],
        30
    );
    assert_eq!(incomplete_detail["usage_event_count"], 0);
    std::fs::write(
        &usage_path,
        json!({"sessionId":"other","session":totals}).to_string(),
    )
    .unwrap();
    store.refresh_paths(&BTreeSet::from([usage_path])).unwrap();
    assert_eq!(
        store.detail("grok:grok-main").unwrap()["summary"]["usage"]["known"],
        false
    );
    metadata["generated_title"] = json!("改名后的 Grok");
    metadata["info"]["cwd"] = json!("/work/moved");
    std::fs::write(&meta_path, metadata.to_string()).unwrap();
    store.refresh_paths(&BTreeSet::from([meta_path])).unwrap();
    let refreshed = store.detail("grok:grok-main").unwrap();
    assert_eq!(refreshed["summary"]["title"], "改名后的 Grok");
    assert_eq!(refreshed["summary"]["cwd"], "/work/moved");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), wire);
    let rewind = xai(json!({"sessionUpdate":"rewind_marker","target_prompt_index":1}));
    std::fs::write(&path, format!("{wire}\n{rewind}\n")).unwrap();
    assert!(store.read_attachment("grok:grok-main", image).is_err());
}

#[test]
fn nested_roots_index_shared_file_once() {
    let outer = tempdir().unwrap();
    let nested = outer.path().join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let shared = nested.join("shared.jsonl");
    std::fs::write(
            &shared,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"shared\",\"model_provider\":\"custom\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"hello\"}}\n"
            ),
        )
        .unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[outer.path().into(), nested]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    assert_eq!(store.records.len(), 1);
    assert_eq!(store.records["codex:shared"].source.root, outer.path());
}

#[test]
fn facets_sources_dedupe_kinds_but_keep_all_roots() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let session = |id: &str| {
        format!(
            "{}\n",
            json!({ "type": "session_meta", "payload": { "id": id, "model_provider": "custom" } })
        )
    };
    std::fs::write(first.path().join("a.jsonl"), session("a")).unwrap();
    std::fs::write(second.path().join("b.jsonl"), session("b")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[first.path().into(), second.path().into()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let facets = store.facets(
        &HashMap::new(),
        &crate::workspace::WorkspaceSnapshot::default(),
    );
    let sources = facets["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["kind"], "codex");
    assert_eq!(facets["session_roots"].as_array().unwrap().len(), 2);
}

#[test]
fn 项目计数随显示开关变化() {
    let store = SessionStore {
        summaries: vec![
            json!({ "source_kind": "codex", "cwd": "/work/a", "last_timestamp": "2026-10-01T00:00:00Z" }),
            json!({ "source_kind": "codex", "cwd": "/work/a", "hidden": true, "hidden_reason": "subagent", "last_timestamp": "2026-10-02T00:00:00Z" }),
            json!({ "source_kind": "codex_archived", "cwd": "/work/a", "archived": true, "archive_source": "codex", "last_timestamp": "2026-10-03T00:00:00Z" }),
            json!({ "source_kind": "claude_code", "cwd": "/work/b", "last_timestamp": "2026-10-04T00:00:00Z" }),
        ].into_iter().map(std::sync::Arc::new).collect(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let workspace = crate::workspace::WorkspaceSnapshot::default();

    let visible = store.facets(&HashMap::new(), &workspace);
    // 来源栏与项目计数同口径：默认不含隐藏、归档会话；
    // claude_code 归一为诊断使用的 claude 键。
    assert_eq!(visible["source_counts"]["codex"], 1);
    assert_eq!(visible["source_counts"]["claude"], 1);
    assert!(visible["source_counts"].get("codex_archived").is_none());
    let alpha = visible["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["path"] == "/work/a")
        .unwrap();
    assert_eq!(alpha["count"], 1);
    assert_eq!(alpha["source_counts"]["codex"], 1);
    assert_eq!(
        alpha["source_last_timestamps"]["codex"],
        "2026-10-01T00:00:00Z"
    );

    let all = store.facets(
        &HashMap::from([
            ("show_hidden".to_string(), "true".to_string()),
            ("show_codex_archived".to_string(), "true".to_string()),
        ]),
        &workspace,
    );
    assert_eq!(all["source_counts"]["codex"], 2);
    assert_eq!(all["source_counts"]["codex_archived"], 1);
    let alpha = all["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["path"] == "/work/a")
        .unwrap();
    assert_eq!(alpha["count"], 3);
    assert_eq!(alpha["source_counts"]["codex"], 2);
    assert_eq!(alpha["source_counts"]["codex_archived"], 1);
    assert_eq!(
        alpha["source_last_timestamps"]["codex"],
        "2026-10-02T00:00:00Z"
    );
}

#[test]
fn refresh_paths_attributes_shared_file_to_first_declared_root() {
    let outer = tempdir().unwrap();
    let nested = outer.path().join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let shared = nested.join("shared.jsonl");
    let session = |message: &str| {
        format!(
            "{}\n{}\n",
            json!({ "type": "session_meta", "payload": { "id": "shared", "model_provider": "custom" } }),
            json!({ "type": "event_msg", "payload": { "type": "user_message", "message": message } })
        )
    };
    std::fs::write(&shared, session("before")).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[outer.path().into(), nested.clone()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    std::fs::write(&shared, session("after")).unwrap();
    store
        .refresh_paths(&BTreeSet::from([shared.clone()]))
        .unwrap();
    assert_eq!(store.records.len(), 1);
    let record = &store.records["codex:shared"];
    assert_eq!(record.source.root, outer.path());
    assert!(record.search_text.contains("after"));
}

#[test]
fn 热启动直接装载上次扫描留下的会话列表() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("warm.jsonl");
    std::fs::write(
        &path,
        json!({"type":"session_meta","payload":{"id":"warm","cwd":"/p"},"timestamp":"2026-01-01T00:00:00Z"}).to_string(),
    )
    .unwrap();
    let cache_directory = tempdir().unwrap();
    let cache_path = cache_directory.path().join("cache.sqlite");
    let build_store = || SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::open_at(&cache_path),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut store = build_store();
    store.refresh().unwrap();
    assert_eq!(store.summaries.len(), 1);

    // 模拟重启：同缓存库上的全新 store，热启动应立即有列表，
    // 且 scanning() 仍为 true（首次全量扫描尚未完成）。
    let mut warmed = build_store();
    warmed.warm_from_cache();
    assert_eq!(warmed.summaries.len(), 1);
    assert!(warmed.scanning());
    assert_eq!(warmed.summaries[0]["_key"], json!("codex:warm"));
    // 热记录携带来源与路径，详情可按需读取。
    assert!(warmed.detail("codex:warm").is_ok());

    // 上次运行后删除的文件不进热列表。
    std::fs::remove_file(&path).unwrap();
    let mut after_delete = build_store();
    after_delete.warm_from_cache();
    assert!(after_delete.summaries.is_empty());
}

#[test]
fn 热启动按当前根目录过滤缓存并保留来源归属() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let empty = tempdir().unwrap();
    let cache_directory = tempdir().unwrap();
    let cache_path = cache_directory.path().join("cache.sqlite");
    for (root, id) in [(first.path(), "first"), (second.path(), "second")] {
        std::fs::write(
            root.join("warm.jsonl"),
            json!({"type":"session_meta","payload":{"id":id,"cwd":"/p"},"timestamp":"2026-01-01T00:00:00Z"}).to_string(),
        )
        .unwrap();
    }
    let build_store = |roots: &[PathBuf]| SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(roots),
        index_cache: crate::cache::IndexCache::open_at(&cache_path),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let roots = [first.path().to_path_buf(), second.path().to_path_buf()];
    let mut initial = build_store(&roots);
    initial.refresh_metadata().unwrap();

    let mut warmed = build_store(&roots);
    warmed.warm_from_cache();
    assert_eq!(warmed.records.len(), 2);
    assert_eq!(warmed.records["codex:first"].source.root, first.path());
    assert_eq!(warmed.records["codex:second"].source.root, second.path());

    let mut changed = build_store(&[second.path().to_path_buf()]);
    changed.warm_from_cache();
    assert_eq!(changed.records.len(), 1);
    assert!(changed.records.contains_key("codex:second"));

    let mut replaced = build_store(&[empty.path().to_path_buf()]);
    replaced.warm_from_cache();
    assert!(replaced.records.is_empty());

    #[cfg(unix)]
    {
        let alias = empty.path().join("alias");
        std::os::unix::fs::symlink(second.path(), &alias).unwrap();
        let mut aliased = build_store(std::slice::from_ref(&alias));
        aliased.warm_from_cache();
        assert_eq!(aliased.records.len(), 1);
        assert_eq!(aliased.records["codex:second"].source.root, alias);
    }
}

#[test]
fn 媒体内容块使用占位而不是原始_json() {
    let claude = json!({"type":"user","message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAA"}}]}});
    let messages = super::parse::conversation_messages(&claude, "", &mut HashMap::new());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["text"], "[image]");

    let codex = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,AAA"}]}});
    let messages = super::parse::conversation_messages(&codex, "", &mut HashMap::new());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["text"], "[image]");

    assert_eq!(
        super::parse::extract_text(&json!({"inlineData":{"mimeType":"image/png","data":"AAA"}}))
            .as_deref(),
        Some("[image]")
    );
    assert_eq!(
        super::parse::extract_text(&json!({"fileData":{"fileUri":"file:///a.pdf"}})).as_deref(),
        Some("[file] file:///a.pdf")
    );
}

#[test]
fn 图片附件只保留定位信息并按需读取() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("image.jsonl");
    let png = "QUJD";
    let content = [
        json!({"type":"session_meta","payload":{"id":"image-session"}}).to_string(),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"text","text":"看这张图"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}
        ]}})
        .to_string(),
    ]
    .join("\n");
    std::fs::write(&path, content).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("codex:image-session").unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(messages[0]["text"], "看这张图");
    let image = messages
        .iter()
        .find(|message| message["text"] == "[image]")
        .unwrap();
    let attachment = &image["attachments"][0];
    assert_eq!(attachment["kind"], "image");
    let locator = &attachment["locator"];
    assert_eq!(locator["line_number"], 2);
    assert_eq!(locator["path"], json!(["message", "content", 1]));

    let result = store
        .read_attachment("codex:image-session", locator)
        .unwrap();
    assert_eq!(result["media_type"], "image/png");
    assert_eq!(result["data_url"], format!("data:image/png;base64,{png}"));
    assert_eq!(result["bytes"], 3);

    // 搜索索引只含占位，不包含 base64。
    let search = super::search_text_from_detail(&detail);
    assert!(search.contains("[image]"));
    assert!(!search.contains(png));

    // 原文变化后拒绝旧定位。
    let mut stale = locator.clone();
    stale["record_fingerprint"] = json!("stale");
    assert!(
        store
            .read_attachment("codex:image-session", &stale)
            .unwrap_err()
            .message
            .contains("变化")
    );

    // 体积上限在解码前按 base64 长度计算。
    let record = store.records.get("codex:image-session").unwrap();
    assert!(
        super::attachment::read_image_with_limit(record, locator, 2)
            .unwrap_err()
            .contains("上限")
    );
}

#[test]
fn codex_新版图片回放可读取且撤回后定位失效() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let path = root.join("images.jsonl");
    let project = tempdir().unwrap();
    std::fs::write(project.path().join("fixture.png"), TEST_IMAGE_BYTES).unwrap();
    let cwd = project.path().to_path_buf();
    #[cfg(unix)]
    let cwd = {
        let alias = root.join("project-alias");
        std::os::unix::fs::symlink(&cwd, &alias).unwrap();
        alias
    };
    let records = [
        json!({"type":"session_meta","payload":{"id":"v2-images","cwd":cwd}}),
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"UserMessage","id":"u1","content":[{"type":"text","text":"图片问题"},
                {"type":"local_image","path":"fixture.png"},{"type":"image","image_url":TEST_IMAGE}]
        }}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"图片问题"},{"type":"input_image","image_url":TEST_IMAGE},
            {"type":"input_image","image_url":TEST_IMAGE}
        ]}}),
    ];
    let wire = records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, &wire).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[root.to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let key = "codex:v2-images";
    store.refresh().unwrap();
    let detail = store.detail(key).unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    let images = messages[0]["attachments"].as_array().unwrap();
    assert_eq!(images.len(), 2);
    for image in images {
        assert_eq!(
            store.read_attachment(key, &image["locator"]).unwrap()["data_url"],
            TEST_IMAGE
        );
    }
    let rewind = json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}});
    std::fs::write(&path, format!("{wire}\n{rewind}\n")).unwrap();
    assert!(store.read_attachment(key, &images[0]["locator"]).is_err());
}

#[test]
fn 文件图片只接受范围内的普通文件() {
    use super::attachment::LocalImageRoot::Storage;
    use super::attachment::read_local_image;
    let directory = tempdir().unwrap();
    let root = directory.path().join("gallery");
    std::fs::create_dir(&root).unwrap();
    let outside = directory.path().join("outside.png");
    std::fs::write(&outside, TEST_IMAGE_BYTES).unwrap();
    let inside = root.join("inside.png");
    std::fs::write(&inside, TEST_IMAGE_BYTES).unwrap();
    let missing = directory.path().join("missing");
    let storage = [Storage(&root)];
    assert_eq!(
        read_local_image("inside.png", &[Storage(&missing), Storage(&root)], 32).unwrap()["data_url"],
        TEST_IMAGE,
    );
    assert!(read_local_image("inside.png", &storage, 4).is_err());
    assert!(read_local_image("../outside.png", &storage, 32).is_err());
    assert!(read_local_image(outside.to_str().unwrap(), &storage, 32).is_err());
    assert!(read_local_image("https://example.com/inside.png", &storage, 32).is_err());
    let uri = url::Url::from_file_path(&root).unwrap();
    assert!(read_local_image(&format!("{uri}/%2e%2e/gallery/inside.png"), &storage, 32).is_err());
    #[cfg(unix)]
    {
        use super::attachment::LocalImageRoot::Project;
        std::os::unix::fs::symlink(&outside, root.join("link.png")).unwrap();
        assert!(read_local_image("link.png", &storage, 32).is_err());
        let alias = directory.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(read_local_image("inside.png", &[Storage(&alias)], 32).is_err());
        let alias_image = alias.join("inside.png");
        let real_image = inside.canonicalize().unwrap();
        for name in [alias_image.as_path(), real_image.as_path()] {
            assert_eq!(
                read_local_image(name.to_str().unwrap(), &[Project(&alias)], 32).unwrap()["data_url"],
                TEST_IMAGE,
            );
        }
        assert!(read_local_image("link.png", &[Project(&alias)], 32).is_err());
        let dangling = directory.path().join("dangling");
        std::os::unix::fs::symlink(&missing, &dangling).unwrap();
        for first in [Project(&dangling), Storage(&alias)] {
            assert_eq!(
                read_local_image("inside.png", &[first, Storage(&root)], 32).unwrap()["data_url"],
                TEST_IMAGE,
            );
        }
    }
}

#[test]
fn copilot_cli_读取同会话图片资产与工具图片() {
    let directory = tempdir().unwrap();
    let folder = directory.path().join("session-state/fixture");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("events.jsonl");
    let lines = [
        json!({"type":"session.start","data":{"sessionId":"fixture"}}),
        json!({"type":"session.binary_asset","data":{"type":"image","assetId":"fixture-image",
            "mimeType":"image/png","byteLength":8,"data":"iVBORw0KGgo="}}),
        json!({"type":"user.message","data":{"content":"","attachments":[
            {"type":"blob","mimeType":"image/png","assetId":"fixture-image","byteLength":8}
        ]}}),
        json!({"type":"tool.execution_complete","data":{"success":true,"toolCallId":"fixture-call",
            "result":{"content":"工具截图","contents":[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="}]}}}),
    ];
    let write = |records: &[Value]| {
        std::fs::write(
            &path,
            records
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
    };
    write(&lines);
    let mut config = codex_roots_config(&[]);
    config.copilot = Some(vec![
        folder.parent().unwrap().to_string_lossy().into_owned(),
    ]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let key = "copilot:fixture";
    let detail = store.detail(key).unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert_eq!(messages[0]["text"], "[image]");
    assert_eq!(messages[1]["text"], "工具截图");
    for message in messages {
        assert_eq!(
            store
                .read_attachment(key, &message["attachments"][0]["locator"])
                .unwrap()["data_url"],
            TEST_IMAGE
        );
    }
    assert!(!super::search_text_from_detail(&detail).contains("iVBORw0K"));
    let mut replaced = lines;
    replaced[1]["data"]["byteLength"] = json!(10);
    write(&replaced);
    assert!(
        store
            .read_attachment(key, &messages[0]["attachments"][0]["locator"])
            .is_err()
    );
}

#[test]
fn codex压缩会话图片可按需回读() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("image.jsonl.zst");
    let png = "QUJD";
    let content = [
        json!({"type":"session_meta","payload":{"id":"zst-image"}}).to_string(),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"text","text":"看这张图"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}
        ]}})
        .to_string(),
    ]
    .join("\n");
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), 0).unwrap();
    encoder.write_all(content.as_bytes()).unwrap();
    std::fs::write(&path, encoder.finish().unwrap()).unwrap();

    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("codex:zst-image").unwrap();
    let image = detail["conversation_messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "[image]")
        .unwrap();
    let result = store
        .read_attachment("codex:zst-image", &image["attachments"][0]["locator"])
        .unwrap();
    assert_eq!(result["data_url"], format!("data:image/png;base64,{png}"));
}

#[test]
fn 新版kimi图片按真实记录定位并回读() {
    let directory = tempdir().unwrap();
    let agent = directory
        .path()
        .join("sessions/work/image-session/agents/main");
    std::fs::create_dir_all(&agent).unwrap();
    let data_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl1sAAAAASUVORK5CYII=";
    let image = json!({"type":"image_url","imageUrl":{"url":data_url}});
    let records = [
        json!({"type":"metadata","protocol_version":"1.5"}),
        json!({"type":"context.append_message","message":{"role":"user","content":[image.clone()]}}),
        json!({"type":"context.append_message","message":{"role":"assistant","content":[image.clone()]}}),
        json!({"type":"context.append_message","message":{"role":"tool","content":[image.clone()],"toolCallId":"old-call"}}),
        json!({"type":"context.append_loop_event","event":{"type":"step.begin","uuid":"step1"}}),
        json!({"type":"context.append_loop_event","event":{"type":"content.part","stepUuid":"step1","part":image.clone()}}),
        json!({"type":"context.append_loop_event","event":{"type":"tool.call","stepUuid":"step1","toolCallId":"c1","name":"Image","args":{}}}),
        json!({"type":"context.append_loop_event","event":{"type":"tool.result","toolCallId":"c1","result":{"output":[image]}}}),
        json!({"type":"context.append_loop_event","event":{"type":"step.end","uuid":"step1","finishReason":"stop"}}),
    ];
    let path = agent.join("wire.jsonl");
    std::fs::write(
        &path,
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let mut config = codex_roots_config(&[]);
    config.kimi = Some(vec![directory.path().to_string_lossy().into_owned()]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config,
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let key = "kimi:image-session";
    let detail = store.detail(key).unwrap();
    let locators = detail["conversation_messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["attachments"].as_array().into_iter().flatten())
        .map(|attachment| &attachment["locator"])
        .collect::<Vec<_>>();
    let expected = [
        (2, json!(["message", "content", 0])),
        (3, json!(["message", "content", 0])),
        (4, json!(["message", "content", 0])),
        (6, json!(["event", "part"])),
        (8, json!(["event", "result", "output", 0])),
    ];
    assert_eq!(locators.len(), expected.len());
    for (locator, (line, content_path)) in locators.iter().zip(expected) {
        assert_eq!(locator["line_number"], line);
        assert_eq!(locator["path"], content_path);
        assert_eq!(
            locator["record_fingerprint"],
            super::json_fingerprint(&records[line as usize - 1])
        );
        let result = store.read_attachment(key, locator).unwrap();
        assert_eq!(result["data_url"], data_url);
        let mut stale = (*locator).clone();
        stale["record_fingerprint"] = json!("stale");
        assert!(
            store
                .read_attachment(key, &stale)
                .unwrap_err()
                .message
                .contains("变化")
        );
    }
}

#[test]
fn 图片附件拒绝_svg_与远程地址() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("unsafe.jsonl");
    let content = [
        json!({"type":"session_meta","payload":{"id":"unsafe-image"}}).to_string(),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"image","source":{"type":"base64","media_type":"image/svg+xml","data":"QUJD"}}
        ]}})
        .to_string(),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"input_image","image_url":"https://example.com/a.png"}
        ]}})
        .to_string(),
    ]
    .join("\n");
    std::fs::write(&path, content).unwrap();
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(&[directory.path().to_path_buf()]),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let detail = store.detail("codex:unsafe-image").unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    let svg = messages
        .iter()
        .find(|message| message["attachments"][0]["locator"]["line_number"] == 2)
        .unwrap();
    assert!(
        store
            .read_attachment("codex:unsafe-image", &svg["attachments"][0]["locator"])
            .unwrap_err()
            .message
            .contains("SVG")
    );
    let remote = messages
        .iter()
        .find(|message| message["attachments"][0]["locator"]["line_number"] == 3)
        .unwrap();
    assert!(
        store
            .read_attachment("codex:unsafe-image", &remote["attachments"][0]["locator"])
            .unwrap_err()
            .message
            .contains("内嵌")
    );
}

#[test]
fn 旧版_claude_详情截断但索引保留完整消息() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("legacy.json");
    let entries = (0..810)
        .map(|index| {
            json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": format!("消息 {index}")}]
                }
            })
        })
        .collect::<Vec<_>>();
    let value = json!({"sessionId": "legacy-1", "entries": entries});
    std::fs::write(&path, value.to_string()).unwrap();
    let source = Source {
        kind: "claude_code",
        display_name: "Claude Code",
        root: directory.path().into(),
        format: SourceFormat::Claude,
        archived: false,
    };

    let detail =
        super::claude_legacy::visit_legacy_claude_detail(&path, &source, value, &mut |_| {})
            .unwrap();
    let messages = detail["conversation_messages"].as_array().unwrap();
    assert!(messages.len() <= DETAIL_MESSAGE_LIMIT + 1);
    assert!(
        detail["truncation"]["messages"]["omitted"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        messages
            .iter()
            .any(|message| message["is_truncation_marker"] == true)
    );

    let (_, search) = super::claude_legacy::parse_legacy_claude_summary(&path, &source).unwrap();
    assert!(search.contains("消息 400"));
}

#[test]
fn 系统与开发者角色统一按上下文处理() {
    for role in ["system", "developer"] {
        let message = super::message_value(role, "指令", "", "test", "text", false);
        assert_eq!(message["synthetic_context"], true, "{role}");
    }
    let user = super::message_value("user", "普通消息", "", "test", "text", false);
    assert_eq!(user["synthetic_context"], false);
    let assistant = super::message_value("assistant", "回答", "", "test", "text", false);
    assert_eq!(assistant["synthetic_context"], false);
}

#[test]
fn codex历史解析按文件指纹复用且文件变化后失效() {
    use super::codex_history::Catalog;

    let directory = tempdir().unwrap();
    let root = directory.path().join("sessions");
    std::fs::create_dir_all(&root).unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let generation = "22222222-2222-4222-8222-222222222222";
    // 真实的分页链：首段以线程号命名，后续段以「线程号_世代号」命名。
    let prefix = root.join(format!("rollout-2026-01-01T00-00-00-{thread}.jsonl"));
    let newest = root.join(format!(
        "rollout-2026-01-02T00-00-00-{thread}_{generation}.jsonl"
    ));
    let lines = |records: &[Value]| {
        records
            .iter()
            .map(|record| format!("{record}\r\n"))
            .collect::<String>()
    };
    let header = |ordinal: u64, base: Value| json!({"ordinal":ordinal,"type":"session_meta","payload":{"id":thread,"history_mode":"paginated","history_base":base}});
    let record = |ordinal: u64, text: &str| json!({"ordinal":ordinal,"type":"event_msg","payload":{"type":"user_message","message":text}});
    let prefix_text = lines(&[header(0, Value::Null), record(1, "历史前缀消息")]);
    std::fs::write(&prefix, &prefix_text).unwrap();
    std::fs::write(
        &newest,
        lines(&[
            header(
                2,
                json!({"thread_id":thread,"end_ordinal_exclusive":2,"end_byte_offset":prefix_text.len()}),
            ),
            record(3, "最新消息"),
        ]),
    )
    .unwrap();
    let cache_path = directory.path().join("index.db");
    let build_store = || SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&root)),
        index_cache: crate::cache::IndexCache::open_at(&cache_path),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut store = build_store();
    store.refresh_metadata().unwrap();
    // 不带缓存的解析作为对照。
    let uncached = |path: &std::path::Path| {
        Catalog::new(&store.sources)
            .history_cached(
                &crate::cache::IndexCache::disabled(),
                path,
                &std::fs::metadata(path).unwrap(),
            )
            .unwrap()
            .expect("分页转录应有历史引用")
            .stamp()
    };
    let stamp = |cache: &crate::cache::IndexCache| {
        Catalog::new(&store.sources)
            .history_cached(cache, &newest, &std::fs::metadata(&newest).unwrap())
            .unwrap()
            .expect("分页转录应有历史引用")
            .stamp()
    };
    assert!(store.index_cache.get_codex_history(&newest).is_some());
    assert_eq!(stamp(&store.index_cache), uncached(&newest));

    // 篡改缓存里的行数：随后的结果跟着变，证明确实复用了缓存而没有重读文件。
    let mut tampered: Value =
        serde_json::from_str(&store.index_cache.get_codex_history(&newest).unwrap()).unwrap();
    let count = &mut tampered["history"]["segments"][0]["lines"];
    *count = json!(count.as_u64().unwrap() + 1);
    store
        .index_cache
        .put_codex_history(&newest, &tampered.to_string());
    let tampered = stamp(&store.index_cache);
    assert_ne!(tampered, uncached(&newest));
    // 重新打开缓存库仍能复用。
    let reopened = crate::cache::IndexCache::open_at(&cache_path);
    assert_eq!(stamp(&reopened), tampered);

    // 历史段文件变化后指纹对不上，回到重新解析，缓存恢复为真实结果。
    let grown_prefix = || format!("{prefix_text}{}", lines(&[record(2, "前缀之后的记录")]));
    std::fs::write(&prefix, grown_prefix()).unwrap();
    // 调用方传入的始终是刚取到的文件指纹，所以每次核对都重新取。
    let resolve = |cache: &crate::cache::IndexCache| {
        Catalog::new(&store.sources)
            .history_cached(cache, &newest, &std::fs::metadata(&newest).unwrap())
            .unwrap()
            .expect("分页转录应有历史引用")
    };
    assert_eq!(resolve(&reopened).stamp(), uncached(&newest));
    assert_ne!(resolve(&reopened).stamp(), tampered);

    // 带错误的解析结果不缓存：历史段缺失时如实报错，补回后下一次解析即恢复。
    std::fs::remove_file(&prefix).unwrap();
    assert!(resolve(&reopened).error.is_some());
    std::fs::write(&prefix, grown_prefix()).unwrap();
    assert!(resolve(&reopened).error.is_none());

    // 转录自身变化同样让缓存失效。只往尾部追加并不会改变历史引用，新旧结果
    // 等价；这里改写首行的历史引用，让前缀边界前移一行，沿用旧结果会少读。
    let before = resolve(&reopened).stamp();
    std::fs::write(
        &newest,
        lines(&[
            header(
                3,
                json!({"thread_id":thread,"end_ordinal_exclusive":3,"end_byte_offset":grown_prefix().len()}),
            ),
            record(4, "历史引用更新后的最新消息"),
        ]),
    )
    .unwrap();
    assert_ne!(resolve(&reopened).stamp(), before);
    assert_eq!(resolve(&reopened).stamp(), uncached(&newest));

    // 原前缀仍在，但出现优先级更高的未压缩副本。
    let packed = prefix.with_added_extension("zst");
    let prefix_bytes = std::fs::read(&prefix).unwrap();
    std::fs::write(
        &packed,
        zstd::stream::encode_all(prefix_bytes.as_slice(), 0).unwrap(),
    )
    .unwrap();
    std::fs::remove_file(&prefix).unwrap();
    assert_eq!(resolve(&reopened).paths().next(), Some(packed.as_path()));
    std::fs::write(&prefix, prefix_bytes).unwrap();
    assert_eq!(resolve(&reopened).paths().next(), Some(prefix.as_path()));
    assert_eq!(resolve(&reopened).stamp(), uncached(&newest));
}

#[test]
fn 共享日志按会话预览且发布后无需查询即补建短词() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("gemini");
    let logs = root.join("tmp/project/logs.json");
    std::fs::create_dir_all(logs.parent().unwrap()).unwrap();
    let entries = (0..257).map(|id| {
        json!({"sessionId":format!("g{id}"),"messageId":1,"type":"user","message":"测试预览 error"})
    }).collect::<Vec<_>>();
    std::fs::write(&logs, serde_json::to_vec(&entries).unwrap()).unwrap();
    let mut sources = codex_roots_config(&[]);
    sources.gemini = Some(vec![root.to_string_lossy().into_owned()]);
    let config = crate::config::AppConfig {
        sources,
        ..Default::default()
    };
    let db = dir.path().join("cache.db");
    let open = || SessionStore::with_index(&config, crate::cache::IndexCache::open_at(&db));
    let mut working = open();
    working.refresh().unwrap();
    assert_eq!(working.records.len(), 257);
    let mut live = open();
    live.warm_batch(true);
    assert_eq!(live.records.len(), 128);
    for summary in &working.summaries[..128] {
        assert!(live.records.contains_key(summary["_key"].as_str().unwrap()));
    }
    live.warm_from_cache();
    assert_eq!(live.records.len(), 257);
    let reader = rusqlite::Connection::open(&db).unwrap();
    let ready = || {
        reader
            .query_row("select count(*) from search_short_ready_v1", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(ready(), 0);
    live.finish_publication(working);
    let start = std::time::Instant::now();
    while ready() == 0 {
        assert!(start.elapsed() < std::time::Duration::from_secs(15));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // 保持前台读取快照，后台必须能独立提交剩余批次，快照内不能漏读或重复命中。
    live.index_cache
        .search
        .read_snapshot(|snapshot| {
            let before = snapshot.query_hits("预览", |_, _| true)?;
            assert_eq!(before.len(), 257);
            while ready() != 257 {
                assert!(start.elapsed() < std::time::Duration::from_secs(15));
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(before, snapshot.query_hits("预览", |_, _| true)?);
            Ok(())
        })
        .unwrap();
    let ws = crate::workspace::WorkspaceSnapshot::default();
    let mut query = HashMap::from([("q".into(), "error".into()), ("limit".into(), "128".into())]);
    let mut seen = BTreeSet::new();
    loop {
        let page = live.search(&query, &ws).unwrap();
        assert_eq!(page["total"], 257);
        for row in page["sessions"].as_array().unwrap() {
            assert!(seen.insert(row["_key"].as_str().unwrap().to_owned()));
            assert!(row["search_snippet"].as_str().unwrap().contains("error"));
        }
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        query.insert("cursor".into(), cursor.into());
    }
    assert_eq!(seen.len(), 257);
    std::fs::write(&logs, "[]").unwrap();
    live.warm_batch(true);
    assert!(live.records.is_empty());
}

#[test]
fn 大文件追加与全量结果一致且覆写和回退会丢弃检查点() {
    for (claude, paginated) in [(false, false), (false, true), (true, false)] {
        let dir = tempdir().unwrap();
        let root = dir.path().join("root");
        let logs = if claude {
            root.join("projects")
        } else {
            root.clone()
        };
        std::fs::create_dir_all(&logs).unwrap();
        let config = crate::config::AppConfig {
            sources: if claude {
                claude_roots_config(&[root])
            } else {
                codex_roots_config(&[root])
            },
            ..Default::default()
        };
        let file = logs.join("active.jsonl");
        let paths = BTreeSet::from([file.clone()]);
        let line = |text: &str| {
            let event = if claude {
                json!({"sessionId":"active","type":"user","message":{"role":"user","content":text}})
            } else {
                json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
            };
            format!("{event}\n")
        };
        let mut content = if claude {
            String::new()
        } else if paginated {
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{"id":"active","history_mode":"paginated","history_base":null}})
            )
        } else {
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{"id":"active"}})
            )
        };
        content.push_str(&line("原始前缀词"));
        content.push_str(&format!(
            "{}\n",
            json!({"type":"padding","padding":"x".repeat(140_000)})
        ));
        std::fs::write(&file, &content).unwrap();
        let db = dir.path().join("cache.db");
        let open = || SessionStore::with_index(&config, crate::cache::IndexCache::open_at(&db));
        let mut store = open();
        store.refresh().unwrap();
        let compare = |store: &SessionStore| {
            let mut oracle =
                SessionStore::with_index(&config, crate::cache::IndexCache::disabled());
            oracle.refresh().unwrap();
            let key = oracle.records.keys().next().unwrap();
            assert_eq!(store.records[key].summary, oracle.records[key].summary);
            assert_eq!(
                store.records[key].search_text,
                oracle.records[key].search_text
            );
            for text in ["原始前缀词", "替换前缀词", "追加检索词", "最后一条消息"]
            {
                let q = HashMap::from([("q".to_string(), text.to_string())]);
                let ws = crate::workspace::WorkspaceSnapshot::default();
                assert_eq!(
                    store.search(&q, &ws).unwrap(),
                    oracle.search(&q, &ws).unwrap()
                );
            }
        };
        if paginated {
            content.push_str("{\"type\":\"compacted\",\"payload\":{\"message\":\"压缩摘要\"}}\n");
        }
        content.push_str(&line("追加检索词"));
        std::fs::write(&file, &content).unwrap();
        let mut next = open();
        next.inherit_append(&mut store);
        assert!(next.inherit_refresh_metadata(&store));
        let scope = next.refresh_paths_metadata(&paths).unwrap().unwrap();
        assert_eq!(next.index_cache.append.pending_start(&file), Some(1));
        next.rebuild_search_index_scoped(&scope, |_, _| Ok(()))
            .unwrap();
        assert_eq!(message_hit_count(&next, "追加检索词"), 1);
        compare(&next);
        content = content.replace("原始前缀词", "替换前缀词");
        content.push_str(&line("最后一条消息"));
        std::fs::write(&file, &content).unwrap();
        next.refresh_paths(&paths).unwrap();
        compare(&next);
        if !claude {
            content.push_str(&format!(
                "{}\n",
                json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}})
            ));
            std::fs::write(&file, &content).unwrap();
            next.refresh_paths(&paths).unwrap();
            compare(&next);
        }
        std::fs::write(&file, line("截断后唯一消息")).unwrap();
        next.refresh_paths(&paths).unwrap();
        compare(&next);
    }
}

#[test]
fn 持久指纹命中不加载正文且发布后保留未变详情() {
    let dir = tempdir().unwrap();
    let config = crate::config::AppConfig {
        sources: codex_roots_config(&[dir.path().into()]),
        ..Default::default()
    };
    let db = dir.path().join("cache.db");
    let open = || SessionStore::with_index(&config, crate::cache::IndexCache::open_at(&db));
    let write = |id: &str, text: &str| {
        let path = dir.path().join(format!("{id}.jsonl"));
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":id}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
            ),
        )
        .unwrap();
        path
    };
    write("first", "不变会话专有词");
    write("second", "旧内容");
    open().refresh().unwrap();
    let mut store = open();
    store.refresh_metadata().unwrap();
    assert!(store.records["codex:first"].search_text.is_empty());
    assert!(
        !store
            .rebuild_search_index_with_progress(|_, _| Ok(()))
            .unwrap()
    );
    store.detail("codex:first").unwrap();
    store.detail("codex:second").unwrap();
    let mut working = open();
    working.inherit_refresh_metadata(&store);
    assert!(std::sync::Arc::ptr_eq(
        &store.records["codex:first"],
        &working.records["codex:first"]
    ));
    let scope = working
        .refresh_paths_metadata(&BTreeSet::from([write("second", "新增变动内容")]))
        .unwrap()
        .unwrap();
    store.publish_scoped(&working, &scope);
    working
        .rebuild_search_index_scoped(&scope, |_, _| Ok(()))
        .unwrap();
    store.finish_publication(working);
    assert!(matches!(
        store.prepare_detail("codex:first").unwrap(),
        super::DetailRead::Cached(_)
    ));
    assert!(matches!(
        store.prepare_detail("codex:second").unwrap(),
        super::DetailRead::Pending(_)
    ));
    assert_eq!(message_hit_count(&store, "不变会话专有词"), 1);
    assert_eq!(message_hit_count(&store, "新增变动内容"), 1);
}

#[test]
fn 局部刷新只重扫受影响来源且与全量刷新结果一致() {
    let directory = tempdir().unwrap();
    let codex_root = directory.path().join("codex");
    let claude_root = directory.path().join(".claude");
    let claude_sessions = claude_root.join("sessions");
    std::fs::create_dir_all(&codex_root).unwrap();
    std::fs::create_dir_all(&claude_sessions).unwrap();
    let codex_session = |id: &str| {
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":id}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":format!("{id}专有词")}})
        )
    };
    for id in ["alpha", "beta"] {
        std::fs::write(codex_root.join(format!("{id}.jsonl")), codex_session(id)).unwrap();
    }
    let claude_path = claude_sessions.join("gamma.json");
    let claude_session = |texts: &[&str]| {
        json!({"sessionId":"gamma","entries": texts
            .iter()
            .map(|text| json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":text}]}}))
            .collect::<Vec<_>>()})
        .to_string()
    };
    std::fs::write(&claude_path, claude_session(&["初始提问"])).unwrap();
    let mut config = codex_roots_config(std::slice::from_ref(&codex_root));
    config.claude = Some(vec![claude_root.to_string_lossy().into_owned()]);
    let build_store = |cache: crate::cache::IndexCache| SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: config.clone(),
        index_cache: cache,
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut store = build_store(crate::cache::IndexCache::open_at(
        &directory.path().join("index.db"),
    ));
    store.refresh().unwrap();
    let search = |store: &SessionStore, text: &str| message_hit_count(store, text);
    assert_eq!(search(&store, "初始提问"), 1);

    // Claude 文件变化；与此同时 Codex 目录出现了新文件，局部刷新不应扫到它。
    std::fs::write(&claude_path, claude_session(&["初始提问", "追加提问"])).unwrap();
    std::fs::write(codex_root.join("delta.jsonl"), codex_session("delta")).unwrap();
    let scope = store
        .refresh_paths_metadata(&BTreeSet::from([claude_path.clone()]))
        .unwrap()
        .expect("来源有变化");
    let super::IndexScope::Keys(keys) = &scope else {
        panic!("局部刷新应返回会话范围");
    };
    assert_eq!(keys, &BTreeSet::from(["claude_code:gamma".to_string()]));
    assert!(!store.records.contains_key("codex:delta"));
    assert!(
        store
            .rebuild_search_index_scoped(&scope, |_, _| Ok(()))
            .unwrap()
    );
    assert_eq!(search(&store, "追加提问"), 1);

    std::fs::write(&claude_path, claude_session(&["初始提问", "同批更新"])).unwrap();
    let scope = store
        .refresh_paths_metadata(&BTreeSet::from([
            claude_path,
            codex_root.join("delta.jsonl"),
        ]))
        .unwrap()
        .unwrap();
    let super::IndexScope::Keys(keys) = &scope else {
        panic!("局部刷新应返回会话范围");
    };
    assert_eq!(
        keys,
        &BTreeSet::from(["claude_code:gamma".into(), "codex:delta".into()])
    );
    assert!(
        store
            .rebuild_search_index_scoped(&scope, |_, _| Ok(()))
            .unwrap()
    );
    assert_eq!(search(&store, "同批更新"), 1);
    assert_eq!(search(&store, "delta专有词"), 1);
    assert_eq!(search(&store, "追加提问"), 0);

    // 与不带缓存的全量刷新对照：重扫过的 Claude 记录完全一致；未受牵连的
    // Codex 记录保持原样。
    let mut oracle = build_store(crate::cache::IndexCache::disabled());
    oracle.refresh_metadata().unwrap();
    for key in [
        "claude_code:gamma",
        "codex:alpha",
        "codex:beta",
        "codex:delta",
    ] {
        assert_eq!(store.records[key].summary, oracle.records[key].summary);
        assert_eq!(
            store.records[key].search_text,
            oracle.records[key].search_text
        );
    }
    assert_eq!(store.records.len(), oracle.records.len());
}

#[test]
fn codex局部刷新覆盖同格式的全部根目录() {
    let directory = tempdir().unwrap();
    let sessions = directory.path().join("sessions");
    let archive = directory.path().join("archived_sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let generation = "22222222-2222-4222-8222-222222222222";
    let archived = "33333333-3333-4333-8333-333333333333";
    let rollout = |root: &std::path::Path, stamp: &str, file_id: &str, id: &str| {
        let path = root.join(format!("rollout-{stamp}-{file_id}.jsonl"));
        std::fs::write(
            &path,
            format!("{}\n", json!({"type":"session_meta","payload":{"id":id}})),
        )
        .unwrap();
        path
    };
    rollout(&archive, "2026-01-01T00-00-00", archived, archived);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: {
            let mut config = codex_roots_config(std::slice::from_ref(&sessions));
            config.codex_archived = Some(vec![archive.to_string_lossy().into_owned()]);
            config
        },
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh_metadata().unwrap();
    assert_eq!(store.records.len(), 1);

    // 带世代后缀的转录触发 Codex 格式的整组刷新：归档目录里同时出现的新文件
    // 也应被发现，两个根目录的去重结果与全量刷新一致。
    let newest = rollout(
        &sessions,
        "2026-01-03T00-00-00",
        &format!("{thread}_{generation}"),
        thread,
    );
    rollout(
        &archive,
        "2026-01-02T00-00-00",
        "44444444-4444-4444-8444-444444444444",
        "44444444-4444-4444-8444-444444444444",
    );
    let scope = store
        .refresh_paths_metadata(&BTreeSet::from([newest]))
        .unwrap()
        .expect("来源有变化");
    assert!(matches!(scope, super::IndexScope::Keys(_)));
    assert!(store.records.contains_key(&format!("codex:{thread}")));
    assert!(
        store
            .records
            .contains_key("codex_archived:44444444-4444-4444-8444-444444444444")
    );
    let scoped = store
        .records
        .iter()
        .map(|(key, record)| (key.clone(), record.summary.clone()))
        .collect::<HashMap<_, _>>();
    store.refresh_metadata().unwrap();
    let full = store
        .records
        .iter()
        .map(|(key, record)| (key.clone(), record.summary.clone()))
        .collect::<HashMap<_, _>>();
    assert_eq!(scoped, full);
}

#[test]
fn codex回退到已有摘要的副本后切换全文索引() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("sessions");
    std::fs::create_dir(&root).unwrap();
    let thread = "11111111-1111-4111-8111-111111111111";
    let generation = "22222222-2222-4222-8222-222222222222";
    let older = root.join(format!("rollout-2026-01-01T00-00-00-{thread}.jsonl"));
    let newer = root.join(format!(
        "rollout-2026-01-02T00-00-00-{thread}_{generation}.jsonl"
    ));
    for (path, content) in [(&older, "旧副本正文"), (&newer, "新副本正文")] {
        std::fs::write(
            path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":thread}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":content}})
            ),
        )
        .unwrap();
    }
    let config = crate::config::AppConfig {
        sources: codex_roots_config(&[root]),
        ..Default::default()
    };
    let mut store = SessionStore::with_index(
        &config,
        crate::cache::IndexCache::open_at(&directory.path().join("index.db")),
    );
    store.refresh().unwrap();
    let key = format!("codex:{thread}");
    assert_eq!(store.records[&key].path, newer);
    assert_eq!(message_hit_count(&store, "新副本正文"), 1);

    std::fs::remove_file(&newer).unwrap();
    assert!(store.refresh_paths(&BTreeSet::from([newer])).unwrap());
    assert_eq!(store.records[&key].path, older);
    assert_eq!(message_hit_count(&store, "旧副本正文"), 1);
    assert_eq!(message_hit_count(&store, "新副本正文"), 0);
}

#[test]
fn 热启动不带检索文本时索引核对按路径补齐且不重建未变会话() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("codex");
    std::fs::create_dir_all(&root).unwrap();
    let session = |id: &str, texts: &[&str]| {
        let mut content = format!("{}\n", json!({"type":"session_meta","payload":{"id":id}}));
        for text in texts {
            content.push_str(&format!(
                "{}\n",
                json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
            ));
        }
        std::fs::write(root.join(format!("{id}.jsonl")), content).unwrap();
        root.join(format!("{id}.jsonl"))
    };
    let first = session("first", &["首个会话开场白", "首个会话专有词"]);
    session("second", &["另一会话开场白", "另一会话专有词"]);
    let cache_path = directory.path().join("index.db");
    let build_store = || SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&root)),
        index_cache: crate::cache::IndexCache::open_at(&cache_path),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    let mut built = build_store();
    built.refresh().unwrap();
    assert!(!built.records["codex:first"].search_text.is_empty());
    let mut warmed = build_store();
    warmed.warm_from_cache();
    assert!(warmed.records["codex:first"].search_text.is_empty());
    // 指纹对不上时按路径补齐检索文本再比对：未变化的会话不会被重复重建。
    assert!(
        !warmed
            .rebuild_search_index_with_progress(|_, _| Ok(()))
            .unwrap()
    );
    let search = |store: &SessionStore, text: &str| message_hit_count(store, text);
    assert_eq!(search(&warmed, "首个会话专有词"), 1);
    assert_eq!(search(&warmed, "另一会话专有词"), 1);

    // 沿用热记录的增量刷新同样只核对变化的文件，未变化的会话保持已建索引。
    session(
        "first",
        &["首个会话开场白", "首个会话专有词", "热启动后新增词"],
    );
    let scope = warmed
        .refresh_paths_metadata(&BTreeSet::from([first]))
        .unwrap()
        .expect("文件有变化");
    let super::IndexScope::Keys(keys) = &scope else {
        panic!("增量刷新应返回会话范围");
    };
    assert_eq!(keys, &BTreeSet::from(["codex:first".to_string()]));
    assert!(
        warmed
            .rebuild_search_index_scoped(&scope, |_, _| Ok(()))
            .unwrap()
    );
    assert_eq!(search(&warmed, "热启动后新增词"), 1);
    assert_eq!(search(&warmed, "另一会话专有词"), 1);
}

#[test]
fn 索引核对只重建列出的会话且不影响其余会话() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("codex");
    std::fs::create_dir_all(&root).unwrap();
    let session = |id: &str, texts: &[&str]| {
        let mut content = format!("{}\n", json!({"type":"session_meta","payload":{"id":id}}));
        for text in texts {
            content.push_str(&format!(
                "{}\n",
                json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
            ));
        }
        std::fs::write(root.join(format!("{id}.jsonl")), content).unwrap();
        root.join(format!("{id}.jsonl"))
    };
    let first = session("first", &["首会话开场白", "首会话专有词"]);
    session("second", &["次会话开场白", "次会话专有词"]);
    let mut store = SessionStore {
        summaries: Vec::new(),
        records: HashMap::new(),
        sources: Vec::new(),
        sources_config: codex_roots_config(std::slice::from_ref(&root)),
        index_cache: crate::cache::IndexCache::disabled(),
        detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
        scan_diagnostics: ScanDiagnostics::default(),
    };
    store.refresh().unwrap();
    let search = |store: &SessionStore, text: &str| message_hit_count(store, text);
    assert_eq!(search(&store, "次会话专有词"), 1);
    // 模拟未变化会话的索引条目缺失：局部核对不该碰它，全量核对负责补齐。
    store.index_cache.search.invalidate("codex:second").unwrap();
    assert_eq!(search(&store, "次会话专有词"), 0);
    session("first", &["首会话开场白", "首会话专有词", "首会话新增词"]);
    let scope = store
        .refresh_paths_metadata(&BTreeSet::from([first]))
        .unwrap()
        .expect("来源有变化");
    let super::IndexScope::Keys(keys) = &scope else {
        panic!("增量刷新应返回会话范围");
    };
    assert_eq!(keys, &BTreeSet::from(["codex:first".to_string()]));
    assert!(
        store
            .rebuild_search_index_scoped(&scope, |_, _| Ok(()))
            .unwrap()
    );
    assert_eq!(search(&store, "首会话新增词"), 1);
    assert_eq!(search(&store, "次会话专有词"), 0);
    assert!(
        store
            .rebuild_search_index_with_progress(|_, _| Ok(()))
            .unwrap()
    );
    assert_eq!(search(&store, "次会话专有词"), 1);
}

#[test]
fn 局部刷新使用新建内存索引时保留其余会话的搜索结果() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("codex");
    std::fs::create_dir(&root).unwrap();
    let write = |id: &str, content: &str| {
        let path = root.join(format!("{id}.jsonl"));
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                json!({"type":"session_meta","payload":{"id":id}}),
                json!({"type":"event_msg","payload":{"type":"user_message","message":content}})
            ),
        )
        .unwrap();
        path
    };
    let config = crate::config::AppConfig {
        sources: codex_roots_config(std::slice::from_ref(&root)),
        ..Default::default()
    };
    write("first", "初始正文");
    write("second", "未变会话正文");
    let mut live = SessionStore::with_index(&config, crate::cache::IndexCache::disabled());
    live.refresh().unwrap();
    assert_eq!(message_hit_count(&live, "未变会话正文"), 1);

    let changed = write("first", "更新后的正文");
    let mut working = SessionStore::with_index(&config, crate::cache::IndexCache::disabled());
    assert!(!working.inherit_refresh_metadata(&live));
    let scope = working
        .refresh_paths_metadata(&BTreeSet::from([changed]))
        .unwrap();
    assert!(matches!(&scope, Some(super::IndexScope::Keys(keys)) if keys.len() == 1));
    working.rebuild_search_index().unwrap();
    assert_eq!(message_hit_count(&working, "更新后的正文"), 1);
    assert_eq!(message_hit_count(&working, "未变会话正文"), 1);
}

/// 只统计消息正文级的命中：标题、路径等摘要字段的命中不算，用来确认结果
/// 确实来自消息索引而不是摘要字段。
fn message_hit_count(store: &SessionStore, text: &str) -> usize {
    let result = store
        .search(
            &HashMap::from([("q".into(), text.into())]),
            &crate::workspace::WorkspaceSnapshot::default(),
        )
        .unwrap();
    result["sessions"]
        .as_array()
        .map(|sessions| {
            sessions
                .iter()
                .filter(|item| {
                    item["search_hits"]
                        .as_array()
                        .is_some_and(|hits| hits.iter().any(|hit| hit["ordinal"].is_i64()))
                })
                .count()
        })
        .unwrap_or(0)
}
