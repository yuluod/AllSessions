use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU8, Ordering},
    },
};

/// 连接包一层内部互斥锁后可以放进 Arc 跨线程共享：
/// 搜索请求在会话锁之外拿 Arc 执行耗时的全文查询，
/// 与会话锁内的索引构建互不阻塞。
pub struct SearchIndex(Mutex<Connection>, AtomicU8);

const IDLE: u8 = 0;
const RUNNING: u8 = 1;
const RESCAN: u8 = 2;

pub struct SearchSnapshot<'a>(&'a Connection);

/// 消息级结构化筛选：按消息角色与工具名收窄全文命中。
/// `roles` 为空表示不过滤；`tool` 做小写包含匹配。
#[derive(Default, Clone)]
pub struct SearchFilters {
    pub roles: Vec<String>,
    pub tool: Option<String>,
    pub exact_tool: Option<String>,
    pub command: Option<String>,
    activity_from: Option<String>,
    activity_to: Option<String>,
}

impl SearchFilters {
    pub fn from_query(query: &std::collections::HashMap<String, String>) -> Self {
        let roles = query
            .get("role")
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|role| matches!(*role, "user" | "assistant" | "tool"))
                    .map(String::from)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let tool = query
            .get("tool")
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let exact_tool = query
            .get("exact_tool")
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let command = query
            .get("command")
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        Self {
            roles,
            tool,
            exact_tool,
            command,
            activity_from: query
                .get("activity_from")
                .filter(|value| !value.is_empty())
                .cloned(),
            activity_to: query
                .get("activity_to")
                .filter(|value| !value.is_empty())
                .cloned(),
        }
    }

    pub fn activity_only(&self) -> bool {
        self.exact_tool.is_some() || self.command.is_some()
    }

    /// 返回 `where` 之后的追加条件与绑定参数；`alias` 为消息表别名或空串。
    fn clause(&self, alias: &str) -> (String, Vec<String>) {
        let column = |name: &str| {
            if alias.is_empty() {
                name.to_string()
            } else {
                format!("{alias}.{name}")
            }
        };
        let mut conditions = Vec::new();
        let mut values = Vec::new();
        if !self.roles.is_empty() {
            let placeholders = self.roles.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            conditions.push(format!("{} in ({placeholders})", column("role")));
            values.extend(self.roles.iter().cloned());
        }
        if let Some(tool) = &self.tool {
            conditions.push(format!("instr({}, ?) > 0", column("tool_name")));
            values.push(tool.clone());
        }
        for (field, expected) in [
            ("tool_name", &self.exact_tool),
            ("command_name", &self.command),
        ] {
            if let Some(value) = expected {
                conditions.push(format!("{} = ?", column(field)));
                values.push(value.clone());
            }
        }
        if self.activity_only() {
            conditions.push(format!("{} = 1", column("is_tool_call")));
        }
        for (operator, expected) in [(">=", &self.activity_from), ("<=", &self.activity_to)] {
            if let Some(date) = expected {
                conditions.push(format!("{} {operator} ?", column("activity_date")));
                values.push(date.clone());
            }
        }
        if conditions.is_empty() {
            (String::new(), values)
        } else {
            (format!(" and {}", conditions.join(" and ")), values)
        }
    }
}

struct Candidate {
    ordinal: i64,
    field: String,
    message_key: String,
    score: f64,
    id: i64,
    // 命中词（正则模式下为实际匹配到的文本），用于生成摘要。
    term: String,
}

#[derive(Debug)]
pub enum RefreshError {
    Source(String),
    Database(String),
}

impl SearchIndex {
    pub fn read_snapshot<T>(
        &self,
        read: impl FnOnce(&SearchSnapshot<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let db = self.lock()?;
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        let result = read(&SearchSnapshot(&tx))?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(result)
    }
    fn lock(&self) -> Result<MutexGuard<'_, Connection>, String> {
        self.0.lock().map_err(|_| "搜索索引状态已损坏".to_string())
    }

    pub fn open(path: Option<&Path>) -> Result<Self, String> {
        let db = match path {
            Some(path) => Connection::open(path),
            None => Connection::open_in_memory(),
        }
        .map_err(|e| e.to_string())?;
        db.execute_batch("create table if not exists search_sessions_v1(key text primary key, fingerprint text not null);
            create table if not exists search_messages_v1(id integer primary key, session_key text not null, ordinal integer not null, text text not null, payload text not null);
            create index if not exists search_messages_session_v1 on search_messages_v1(session_key, ordinal);
            create virtual table if not exists search_fts_v1 using fts5(text, content='search_messages_v1', content_rowid='id', tokenize='trigram');
            drop trigger if exists search_insert_v1;
            create trigger if not exists search_delete_v1 after delete on search_messages_v1 begin insert into search_fts_v1(search_fts_v1,rowid,text) values('delete',old.id,old.text); end;").map_err(|e| e.to_string())?;
        let has_metadata: bool = db.query_row("select exists(select 1 from pragma_table_info('search_messages_v1') where name='role')", [], |r| r.get(0)).map_err(|e|e.to_string())?;
        if !has_metadata {
            // 派生索引升级后重建，不迁移整份消息正文。
            db.execute_batch("begin; alter table search_messages_v1 add column role text not null default 'assistant'; alter table search_messages_v1 add column message_key text not null default ''; delete from search_messages_v1; delete from search_sessions_v1; commit;").map_err(|e|e.to_string())?;
        }
        let has_tool_name: bool = db.query_row("select exists(select 1 from pragma_table_info('search_messages_v1') where name='tool_name')", [], |r| r.get(0)).map_err(|e|e.to_string())?;
        if !has_tool_name {
            // 工具名列同样属于派生数据，缺列时清空索引等待重建。
            db.execute_batch("begin; alter table search_messages_v1 add column tool_name text not null default ''; delete from search_messages_v1; delete from search_sessions_v1; commit;").map_err(|e|e.to_string())?;
        }
        let has_command: bool = db.query_row("select exists(select 1 from pragma_table_info('search_messages_v1') where name='command_name')", [], |r| r.get(0)).map_err(|e|e.to_string())?;
        if !has_command {
            db.execute_batch("begin; alter table search_messages_v1 add column command_name text not null default ''; alter table search_messages_v1 add column is_tool_call integer not null default 0; delete from search_messages_v1; delete from search_sessions_v1; commit;").map_err(|e|e.to_string())?;
        }
        let has_activity_date: bool = db.query_row("select exists(select 1 from pragma_table_info('search_messages_v1') where name='activity_date')", [], |r| r.get(0)).map_err(|e|e.to_string())?;
        if !has_activity_date {
            db.execute_batch("begin; alter table search_messages_v1 add column activity_date text not null default ''; delete from search_messages_v1; delete from search_sessions_v1; commit;").map_err(|e|e.to_string())?;
        }
        db.execute_batch("create table if not exists search_short_v1(token text not null, message_id integer not null, primary key(token,message_id)) without rowid;
            create index if not exists search_short_message_v1 on search_short_v1(message_id);
            create table if not exists search_short_ready_v1(session_key text primary key);
            create table if not exists search_short_progress_v1(session_key text primary key, next_ordinal integer not null);
            create trigger if not exists search_short_progress_delete_v1 after delete on search_sessions_v1 begin delete from search_short_progress_v1 where session_key=old.key; end;
            create trigger if not exists search_short_delete_v1 after delete on search_messages_v1 begin delete from search_short_v1 where message_id=old.id; delete from search_short_ready_v1 where session_key=old.session_key; end;
            create trigger if not exists search_short_session_delete_v1 after delete on search_sessions_v1 begin delete from search_short_ready_v1 where session_key=old.key; end;").map_err(|e| e.to_string())?;
        Ok(Self(Mutex::new(db), AtomicU8::new(IDLE)))
    }

    /// 未经过桌面刷新流程的查询也能触发补齐。
    pub(crate) fn request_short_index(self: &Arc<Self>, query: &str) {
        if terms(query)
            .iter()
            .any(|term| !term.is_empty() && term.chars().count() < 3 && term.chars().all(is_han))
        {
            self.schedule_short_index();
        }
    }

    pub(crate) fn schedule_short_index(self: &Arc<Self>) {
        // 发布新索引时若已有任务，收尾前再查一轮，避免遗漏正在写入的会话。
        if self
            .1
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                Some(if state == IDLE { RUNNING } else { RESCAN })
            })
            != Ok(IDLE)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            let work = || -> Result<(), String> {
                let Some(index) = weak.upgrade() else {
                    return Ok(());
                };
                let path = index
                    .lock()?
                    .path()
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned);
                // 文件库使用独立连接，内存库只能在原连接上分批执行。
                let mut writer = path
                    .map(|path| {
                        Connection::open_with_flags(
                            path,
                            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                        )
                    })
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let keys = match &writer {
                    Some(db) => missing_short_keys(db)?,
                    None => missing_short_keys(&*index.lock()?)?,
                };
                drop(index);
                for key in keys {
                    loop {
                        let Some(index) = weak.upgrade() else {
                            return Ok(());
                        };
                        let done = if let Some(db) = writer.as_mut() {
                            short_batch(db, &key)?
                        } else {
                            short_batch(&mut *index.lock()?, &key)?
                        };
                        drop(index);
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        if done {
                            break;
                        }
                    }
                }
                Ok(())
            };
            loop {
                if let Err(error) = work() {
                    eprintln!("后台补齐短词索引失败：{error}");
                }
                let Some(index) = weak.upgrade() else { break };
                if index
                    .1
                    .compare_exchange(RUNNING, IDLE, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    break;
                }
                index.1.store(RUNNING, Ordering::Release);
            }
        });
    }

    #[cfg(test)]
    pub fn refresh(
        &self,
        key: &str,
        fingerprint: &str,
        parse: impl FnOnce(&mut dyn FnMut(&Value)) -> Result<(), String>,
    ) -> Result<bool, RefreshError> {
        self.refresh_from(key, fingerprint, None, false, parse)
    }

    /// 只有事务中的旧版本与解析检查点完全一致才允许追加。
    pub(crate) fn refresh_from(
        &self,
        key: &str,
        fingerprint: &str,
        append: Option<(&str, i64, &[Value])>,
        small_scope: bool,
        parse: impl FnOnce(&mut dyn FnMut(&Value)) -> Result<(), String>,
    ) -> Result<bool, RefreshError> {
        let db = self.lock().map_err(RefreshError::Database)?;
        let old = SearchSnapshot(&db)
            .revision(key)
            .map_err(RefreshError::Database)?;
        if old.as_deref() == Some(fingerprint) {
            return Ok(false);
        }
        let tx = db
            .unchecked_transaction()
            .map_err(|e| RefreshError::Database(e.to_string()))?;
        let had_short = tx
            .execute(
                "delete from search_short_ready_v1 where session_key=?1",
                [key],
            )
            .map_err(|e| RefreshError::Database(e.to_string()))?;
        let current = SearchSnapshot(&tx)
            .revision(key)
            .map_err(RefreshError::Database)?;
        let append = append.filter(|(base, _, _)| current.as_deref() == Some(*base));
        if append.is_none() {
            tx.execute(
                "delete from search_short_progress_v1 where session_key=?1",
                [key],
            )
            .map_err(|e| RefreshError::Database(e.to_string()))?;
            tx.execute("delete from search_messages_v1 where session_key=?1", [key])
                .map_err(|e| RefreshError::Database(e.to_string()))?;
        }
        let first = append.map_or(0, |(_, start, _)| start);
        let mut ordinal = first;
        let mut bytes = 0usize;
        let mut failure = None;
        let mut insert = tx.prepare("insert into search_messages_v1(session_key,ordinal,text,payload,role,message_key,tool_name,command_name,is_tool_call,activity_date) values(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)").map_err(|e|RefreshError::Database(e.to_string()))?;
        let mut write = |message: &Value| {
            if failure.is_some() {
                return;
            }
            let text = message["text"].as_str().unwrap_or_default();
            bytes += text.len();
            let mut payload = message.clone();
            crate::sessions::annotate_activity(&mut payload);
            payload.as_object_mut().map(|o| o.remove("_delete_ref"));
            if message["synthetic_context"] != true
                && !text.is_empty()
                && let Err(error) = insert.execute(params![
                    key,
                    ordinal,
                    text.to_lowercase(),
                    payload.to_string(),
                    message["role"].as_str().unwrap_or("assistant"),
                    message["_message_key"].as_str().unwrap_or_default(),
                    message["tool_name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase(),
                    crate::sessions::tool_call_command(message).unwrap_or_default(),
                    crate::sessions::is_tool_call(message),
                    crate::sessions::local_date_key(
                        message["timestamp"].as_str().unwrap_or_default()
                    )
                    .unwrap_or_default()
                ])
            {
                failure = Some(error.to_string());
            }
            ordinal += 1;
        };
        let parsed = if let Some((_, _, messages)) = append {
            messages.iter().for_each(write);
            Ok(())
        } else {
            parse(&mut write)
        };
        drop(insert);
        if let Some(error) = failure {
            return Err(RefreshError::Database(error));
        }
        parsed.map_err(RefreshError::Source)?;
        // 一条批量语句写入全文索引，避免每条消息触发 FTS 保存点和刷盘。
        tx.execute("insert into search_fts_v1(rowid,text) select id,text from search_messages_v1 where session_key=?1 and ordinal>=?2",params![key,first]).map_err(|e|RefreshError::Database(e.to_string()))?;
        tx.execute("insert into search_sessions_v1 values(?1,?2) on conflict(key) do update set fingerprint=excluded.fingerprint", params![key,fingerprint]).map_err(|e| RefreshError::Database(e.to_string()))?;
        if append.is_some() && had_short != 0 {
            index_short_from(&tx, key, first).map_err(RefreshError::Database)?;
        } else if small_scope && append.is_none() && bytes <= 8192 && ordinal <= 32 {
            index_short_from(&tx, key, 0).map_err(RefreshError::Database)?;
        }
        tx.commit()
            .map_err(|e| RefreshError::Database(e.to_string()))?;
        Ok(true)
    }

    /// 会话当前是否已按该指纹建过索引。
    pub fn is_indexed_with(&self, key: &str, fingerprint: &str) -> Result<bool, String> {
        self.read_snapshot(|snapshot| Ok(snapshot.revision(key)?.as_deref() == Some(fingerprint)))
    }

    pub fn invalidate(&self, key: &str) -> Result<(), String> {
        let db = self.lock()?;
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute("delete from search_messages_v1 where session_key=?1", [key])
            .map_err(|e| e.to_string())?;
        tx.execute("delete from search_sessions_v1 where key=?1", [key])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// 清理不再活跃的会话索引，返回删除数（用于判断是否需要广播变更）。
    pub fn prune(&self, active: &BTreeSet<String>) -> Result<usize, String> {
        let db = self.lock()?;
        let mut stmt = db
            .prepare("select key from search_sessions_v1")
            .map_err(|e| e.to_string())?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        let stale = keys
            .into_iter()
            .filter(|key| !active.contains(key))
            .collect::<Vec<_>>();
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        for key in &stale {
            tx.execute(
                "delete from search_messages_v1 where session_key=?1",
                [&key],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("delete from search_sessions_v1 where key=?1", [&key])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(stale.len())
    }

    #[cfg(test)]
    fn hits(&self, query: &str) -> Result<BTreeMap<String, Vec<Value>>, String> {
        self.query_hits(query, |_, _| true)
    }

    #[cfg(test)]
    fn query_hits(
        &self,
        query: &str,
        include: impl Fn(&str, &str) -> bool,
    ) -> Result<BTreeMap<String, Vec<Value>>, String> {
        self.read_snapshot(|snapshot| snapshot.query_hits(query, include))
    }

    #[cfg(test)]
    fn hydrate_hit(&self, hit: &mut Value) -> Result<(), String> {
        self.read_snapshot(|snapshot| snapshot.hydrate_hit(hit, plain_snippet))
    }
}

fn is_han(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x2ffff | 0x30000..=0x323af)
}

fn short_tokens(text: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let mut previous = None;
    for ch in text.chars() {
        if is_han(ch) {
            tokens.insert(ch.to_string());
            if let Some(before) = previous {
                tokens.insert(format!("{before}{ch}"));
            }
            previous = Some(ch);
        } else {
            previous = None;
        }
    }
    tokens
}

#[cfg(test)]
fn backfill_short(db: &Connection, key: &str) -> Result<(), String> {
    let ready: bool = db
        .query_row(
            "select exists(select 1 from search_short_ready_v1 where session_key=?1)",
            [key],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if ready {
        return Ok(());
    }
    index_short_from(db, key, 0)
}

fn missing_short_keys(db: &Connection) -> Result<Vec<String>, String> {
    let mut stmt = db.prepare("select key from search_sessions_v1 where key not in (select session_key from search_short_ready_v1)").map_err(|e|e.to_string())?;
    stmt.query_map([], |r| r.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
}

fn short_batch(db: &mut Connection, key: &str) -> Result<bool, String> {
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    // 与前台替换、追加和清理串行核对进度。部分倒排在就绪前不参与查询。
    let first = tx.query_row("select coalesce(p.next_ordinal,0) from search_sessions_v1 s left join search_short_progress_v1 p on p.session_key=s.key where s.key=?1 and not exists(select 1 from search_short_ready_v1 where session_key=?1)", [&key], |r|r.get::<_,i64>(0)).optional().map_err(|e|e.to_string())?;
    let done = match first {
        Some(first) => write_short_rows(&tx, key, first, true)?,
        None => true,
    };
    tx.commit().map_err(|e| e.to_string())?;
    Ok(done)
}

fn index_short_from(db: &Connection, key: &str, first: i64) -> Result<(), String> {
    write_short_rows(db, key, first, false).map(|_| ())
}

fn write_short_rows(db: &Connection, key: &str, first: i64, bounded: bool) -> Result<bool, String> {
    let mut read = db
        .prepare("select id,ordinal,text from search_messages_v1 where session_key=?1 and ordinal>=?2 order by ordinal")
        .map_err(|e| e.to_string())?;
    let mut insert = db
        .prepare("insert or ignore into search_short_v1(token,message_id) values(?1,?2)")
        .map_err(|e| e.to_string())?;
    let mut rows = read.query(params![key, first]).map_err(|e| e.to_string())?;
    let mut count = 0;
    let mut bytes = 0;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        crate::request_control::check()?;
        if bounded && (count >= 64 || bytes >= 64 * 1024) {
            let next: i64 = row.get(1).map_err(|e| e.to_string())?;
            db.execute(
                "insert or replace into search_short_progress_v1 values(?1,?2)",
                params![key, next],
            )
            .map_err(|e| e.to_string())?;
            return Ok(false);
        }
        let id: i64 = row.get(0).map_err(|e| e.to_string())?;
        let text: String = row.get(2).map_err(|e| e.to_string())?;
        count += 1;
        bytes += text.len();
        for token in short_tokens(&text) {
            insert
                .execute(params![token, id])
                .map_err(|e| e.to_string())?;
        }
    }
    db.execute(
        "delete from search_short_progress_v1 where session_key=?1",
        [key],
    )
    .map_err(|e| e.to_string())?;
    db.execute("insert into search_short_ready_v1 values(?1)", [key])
        .map_err(|e| e.to_string())?;
    Ok(true)
}

impl SearchSnapshot<'_> {
    #[cfg(test)]
    pub fn query_hits(
        &self,
        query: &str,
        include: impl Fn(&str, &str) -> bool,
    ) -> Result<BTreeMap<String, Vec<Value>>, String> {
        self.query_hits_filtered(query, &SearchFilters::default(), include)
    }

    pub fn query_hits_filtered(
        &self,
        query: &str,
        filters: &SearchFilters,
        include: impl Fn(&str, &str) -> bool,
    ) -> Result<BTreeMap<String, Vec<Value>>, String> {
        let db = self.0;
        let mut hits: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut query_terms = terms(query);
        if query_terms.is_empty() && filters.activity_only() {
            query_terms.insert(String::new());
        }
        for term in query_terms {
            let mut candidates: std::collections::HashMap<String, Vec<Candidate>> =
                std::collections::HashMap::new();
            let indexed = term.chars().count() >= 3;
            let short_indexed = !term.is_empty() && !indexed && term.chars().all(is_han);
            let (sql, alias) = if indexed {
                (
                    "select m.session_key,m.ordinal,m.role,m.message_key,-bm25(search_fts_v1),m.id from search_fts_v1 join search_messages_v1 m on m.id=search_fts_v1.rowid where search_fts_v1 match ?1{CLAUSE}".to_string(),
                    "m",
                )
            } else if short_indexed {
                // 未补齐的会话仍查正文；已补齐的只查倒排表，同一快照内不会漏读。
                (
                    "select session_key,ordinal,role,message_key,0.0,id from search_messages_v1 where id in (select message_id from search_short_v1 where token=?1) and session_key in (select session_key from search_short_ready_v1){CLAUSE} union all select m.session_key,m.ordinal,m.role,m.message_key,0.0,m.id from search_messages_v1 m where m.session_key in (select key from search_sessions_v1 where key not in (select session_key from search_short_ready_v1)) and instr(m.text,?1)>0{CLAUSE2} order by id".to_string(),
                    "",
                )
            } else {
                (
                    "select session_key,ordinal,role,message_key,0.0,id from search_messages_v1 where instr(text,?1)>0{CLAUSE}".to_string(),
                    "",
                )
            };
            let (clause, clause_values) = filters.clause(alias);
            let sql = sql
                .replace("{CLAUSE2}", &clause)
                .replace("{CLAUSE}", &clause);
            let parameter = if indexed {
                format!("\"{}\"", term.replace('"', "\"\""))
            } else {
                term.clone()
            };
            // union 查询的两条分支各需一份筛选参数。
            let mut bind_values = vec![parameter];
            bind_values.extend(clause_values.iter().cloned());
            if short_indexed {
                bind_values.extend(clause_values.iter().cloned());
            }
            let mut stmt = db.prepare_cached(&sql).map_err(|e| e.to_string())?;
            let mut rows = stmt
                .query(params_from_iter(bind_values))
                .map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                crate::request_control::check()?;
                let key = row
                    .get_ref(0)
                    .map_err(|e| e.to_string())?
                    .as_str()
                    .map_err(|e| e.to_string())?;
                let field = row
                    .get_ref(2)
                    .map_err(|e| e.to_string())?
                    .as_str()
                    .map_err(|e| e.to_string())?;
                let score: f64 = row.get(4).map_err(|e| e.to_string())?;
                let score = score
                    + if field == "user" {
                        2.0
                    } else if field == "tool" {
                        0.0
                    } else {
                        1.0
                    };
                // 大多数高频命中会被丢弃；筛选通过前借用 SQLite 字段，避免逐行分配。
                if candidates
                    .get(key)
                    .is_some_and(|best| best.len() == 2 && best[1].score >= score)
                {
                    continue;
                }
                let message_key = row
                    .get_ref(3)
                    .map_err(|e| e.to_string())?
                    .as_str()
                    .map_err(|e| e.to_string())?;
                if !include(key, message_key) {
                    continue;
                }
                let best = candidates.entry(key.to_owned()).or_default();
                best.push(Candidate {
                    ordinal: row.get(1).map_err(|e| e.to_string())?,
                    field: field.to_owned(),
                    message_key: message_key.to_owned(),
                    score,
                    id: row.get(5).map_err(|e| e.to_string())?,
                    term: term.clone(),
                });
                best.sort_by(|a, b| b.score.total_cmp(&a.score));
                best.truncate(2);
            }
            for (key, best) in candidates {
                hits.entry(key).or_default().extend(best.into_iter().map(|hit| {
                    json!({"field":hit.field,"ordinal":hit.ordinal,"message_key":hit.message_key,"term":hit.term,"score":hit.score,"_rowid":hit.id})
                }));
            }
        }
        Ok(hits)
    }

    /// 正则模式：不走倒排表，逐行扫描消息正文并按正则匹配。
    /// 索引正文已小写化，调用方需以 `(?i)` 等方式保证大小写语义。
    pub fn query_regex(
        &self,
        pattern: &regex::Regex,
        filters: &SearchFilters,
        include: impl Fn(&str, &str) -> bool,
    ) -> Result<BTreeMap<String, Vec<Value>>, String> {
        let db = self.0;
        let (clause, clause_values) = filters.clause("");
        let sql = format!(
            "select session_key,ordinal,role,message_key,text,id from search_messages_v1 where 1=1{clause}"
        );
        let mut stmt = db.prepare_cached(&sql).map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(params_from_iter(clause_values))
            .map_err(|e| e.to_string())?;
        let mut candidates: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
        let mut hits: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            crate::request_control::check()?;
            let key = row
                .get_ref(0)
                .map_err(|e| e.to_string())?
                .as_str()
                .map_err(|e| e.to_string())?;
            let field = row
                .get_ref(2)
                .map_err(|e| e.to_string())?
                .as_str()
                .map_err(|e| e.to_string())?;
            let message_key = row
                .get_ref(3)
                .map_err(|e| e.to_string())?
                .as_str()
                .map_err(|e| e.to_string())?;
            if !include(key, message_key) {
                continue;
            }
            let text: String = row.get(4).map_err(|e| e.to_string())?;
            let Some(matched) = pattern.find(&text) else {
                continue;
            };
            let score: f64 = if field == "user" {
                2.0
            } else if field == "tool" {
                0.0
            } else {
                1.0
            };
            if candidates
                .get(key)
                .is_some_and(|best| best.len() == 2 && best[1].score >= score)
            {
                continue;
            }
            let best = candidates.entry(key.to_owned()).or_default();
            best.push(Candidate {
                ordinal: row.get(1).map_err(|e| e.to_string())?,
                field: field.to_owned(),
                message_key: message_key.to_owned(),
                score,
                id: row.get(5).map_err(|e| e.to_string())?,
                term: matched.as_str().to_owned(),
            });
            best.sort_by(|a, b| b.score.total_cmp(&a.score));
            best.truncate(2);
        }
        for (key, best) in candidates {
            hits.entry(key).or_default().extend(best.into_iter().map(|hit| {
                json!({"field":hit.field,"ordinal":hit.ordinal,"message_key":hit.message_key,"term":hit.term,"score":hit.score,"_rowid":hit.id})
            }));
        }
        Ok(hits)
    }

    pub fn hydrate_hit(
        &self,
        hit: &mut Value,
        format_snippet: impl Fn(&str, &str) -> (String, Option<usize>),
    ) -> Result<(), String> {
        let Some(id) = hit.get("_rowid").and_then(Value::as_i64) else {
            return Ok(());
        };
        let payload: String = self
            .0
            .prepare_cached("select payload from search_messages_v1 where id=?1")
            .and_then(|mut stmt| stmt.query_row([id], |r| r.get(0)))
            .map_err(|e| e.to_string())?;
        let message: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
        let (snippet, match_offset) = format_snippet(
            message["text"].as_str().unwrap_or_default(),
            hit["term"].as_str().unwrap_or_default(),
        );
        hit["snippet"] = json!(snippet);
        if let Some(offset) = match_offset {
            hit["_match_offset"] = json!(offset);
        }
        hit.as_object_mut().unwrap().remove("_rowid");
        Ok(())
    }
}

impl SearchIndex {
    pub fn context(&self, key: &str, ordinal: i64, query: &str) -> Result<Vec<Value>, String> {
        let db = self.lock()?;
        SearchSnapshot(&db).context(key, ordinal, Some(query))
    }

    #[cfg(feature = "mcp-prototype")]
    pub(crate) fn context_for_revision(
        &self,
        key: &str,
        ordinal: i64,
        revision: &str,
    ) -> Result<Option<Vec<Value>>, String> {
        self.read_snapshot(|snapshot| {
            if snapshot.revision(key)?.as_deref() != Some(revision) {
                return Ok(None);
            }
            snapshot.context(key, ordinal, None).map(Some)
        })
    }
}

impl SearchSnapshot<'_> {
    pub(crate) fn revision(&self, key: &str) -> Result<Option<String>, String> {
        self.0
            .prepare_cached("select fingerprint from search_sessions_v1 where key=?1")
            .and_then(|mut stmt| stmt.query_row([key], |row| row.get(0)).optional())
            .map_err(|error| error.to_string())
    }

    fn context(&self, key: &str, ordinal: i64, query: Option<&str>) -> Result<Vec<Value>, String> {
        let mut stmt = self.0.prepare_cached("select payload,ordinal from search_messages_v1 where session_key=?1 and ordinal between ?2 and ?3 order by ordinal").map_err(|e|e.to_string())?;
        let rows = stmt
            .query_map(
                params![key, ordinal.saturating_sub(2), ordinal.saturating_add(2)],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(|e| e.to_string())?;
        rows.map(|row| {
            let (payload, index) = row.map_err(|e| e.to_string())?;
            let mut value: Value = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
            value["search_ordinal"] = json!(index);
            if let Some(query) = query
                && let Some(text) = value["text"].as_str()
                && text.chars().count() > 64_000
            {
                value["text"] = json!(text_window(text, query, 64_000));
                value["text_truncated"] = json!(true);
            }
            Ok(value)
        })
        .collect()
    }
}

pub fn terms(query: &str) -> BTreeSet<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

pub fn snippet(text: &str, query: &str) -> String {
    text_window(text, query, 180)
}

pub(crate) fn plain_snippet(text: &str, query: &str) -> (String, Option<usize>) {
    (snippet(text, query), None)
}

fn text_window(text: &str, query: &str, limit: usize) -> String {
    text_window_at(text, match_offset(text, query), 45, limit)
}

pub(crate) fn match_offset(text: &str, query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let Some(offset) = text.to_lowercase().find(&query.to_lowercase()) else {
        return 0;
    };
    let mut lower_end = 0;
    for (index, ch) in text.char_indices() {
        lower_end += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if offset < lower_end {
            return index;
        }
    }
    0
}

pub(crate) fn text_window_at(text: &str, offset: usize, leading: usize, limit: usize) -> String {
    let start = text[..offset]
        .char_indices()
        .rev()
        .take(leading)
        .last()
        .map_or(if leading == 0 { offset } else { 0 }, |(index, _)| index);
    let end = text[start..]
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| start + index);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        &text[start..end],
        if end < text.len() { "…" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 短词分批中断可续建且替换后不会跳过新前缀() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("partial.sqlite");
        let index = SearchIndex::open(Some(&path)).unwrap();
        let write = |visit: &mut dyn FnMut(&Value)| {
            for i in 0..90 {
                visit(&json!({"text": if i < 64 { "开头" } else { "末尾" }}));
            }
            Ok(())
        };
        for key in ["resume", "replace"] {
            index.refresh(key, "1", write).unwrap();
            assert!(!short_batch(&mut index.lock().unwrap(), key).unwrap());
        }
        assert_eq!(index.hits("末尾").unwrap().len(), 2);
        drop(index);
        let index = SearchIndex::open(Some(&path)).unwrap();
        assert!(short_batch(&mut index.lock().unwrap(), "resume").unwrap());
        index
            .refresh("replace", "2", |visit| {
                visit(&json!({"text":"替代"}));
                Ok(())
            })
            .unwrap();
        assert!(short_batch(&mut index.lock().unwrap(), "replace").unwrap());
        assert_eq!(index.hits("替代").unwrap()["replace"].len(), 1);
        assert_eq!(index.hits("开头").unwrap().len(), 1);
        assert_eq!(index.hits("末尾").unwrap()["resume"].len(), 2);
    }

    #[test]
    fn 短词补齐前后结果一致且缓存命中不重解析() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("short.sqlite");
        let index = Arc::new(SearchIndex::open(Some(&path)).unwrap());
        for key in ["a", "b", "empty"] {
            index
                .refresh(key, "1", |visit| {
                    if key != "empty" {
                        for text in ["修复修复搜索", "修 复", "𠮷修复", "error 修复"]
                        {
                            visit(&json!({"text":text,"role":"user"}));
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }
        let expected = index.hits("修复 修 𠮷").unwrap();
        let ready = || {
            index
                .lock()
                .unwrap()
                .query_row("select count(*) from search_short_ready_v1", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(ready(), 0);
        index.request_short_index("修复");
        let start = std::time::Instant::now();
        while index.1.load(Ordering::Acquire) != IDLE {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(ready(), 3);
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        index
            .lock()
            .unwrap()
            .execute_batch("delete from search_short_v1; delete from search_short_ready_v1;")
            .unwrap();
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        index.refresh("a", "1", |_| panic!("不得重解析")).unwrap();
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        index.refresh("b", "1", |_| panic!("不得重解析")).unwrap();
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        assert!(
            index
                .refresh("a", "broken", |v| {
                    v(&json!({"text":"不应保存"}));
                    Err("模拟解析失败".into())
                })
                .is_err()
        );
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        drop(index);
        let index = SearchIndex::open(Some(&path)).unwrap();
        assert_eq!(expected, index.hits("修复 修 𠮷").unwrap());
        index
            .refresh("empty", "2", |v| {
                v(&json!({"text":"新增"}));
                Ok(())
            })
            .unwrap();
        assert!(index.hits("新增").unwrap().contains_key("empty"));
        index.invalidate("a").unwrap();
        assert!(!index.hits("修复").unwrap().contains_key("a"));
        index.prune(&BTreeSet::new()).unwrap();
        assert!(index.hits("修复").unwrap().is_empty());
        assert_eq!(
            index
                .lock()
                .unwrap()
                .query_row("select count(*) from search_short_v1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn 短词已就绪只追加新行且索引版本不符时完整替换() {
        let index = SearchIndex::open(None).unwrap();
        index
            .refresh("key", "first", |visitor| {
                visitor(&json!({"text":"初始消息"}));
                Ok(())
            })
            .unwrap();
        backfill_short(&index.lock().unwrap(), "key").unwrap();
        let tail = [json!({"text":"后续消息"})];
        index
            .refresh_from("key", "second", Some(("first", 1, &tail)), false, |_| {
                panic!("不应解析前缀")
            })
            .unwrap();
        assert_eq!(index.hits("消息").unwrap()["key"].len(), 2);
        assert_eq!(
            index
                .lock()
                .unwrap()
                .query_row("select count(*) from search_short_ready_v1", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
        index
            .refresh_from(
                "key",
                "third",
                Some(("first", 1, &tail)),
                false,
                |visitor| {
                    visitor(&json!({"text":"全量重建"}));
                    Ok(())
                },
            )
            .unwrap();
        assert!(index.hits("消息").unwrap().is_empty());
        assert_eq!(index.hits("重建").unwrap()["key"].len(), 1);
    }

    #[test]
    fn 短词按相邻汉字去重不跨标点() {
        let tokens = short_tokens("修复修复，搜 索");
        assert!(tokens.contains("修复"));
        assert!(!tokens.contains("搜索"));
        assert!(!tokens.contains("复搜"));
        assert_eq!(tokens.len(), 6);
    }

    #[test]
    #[ignore = "真实数据样本复制到临时库，测量短词索引"]
    fn 短词真实样本对照() {
        let path = std::env::var("ALLSESSIONS_BENCH_INDEX").unwrap();
        let source =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let index = SearchIndex::open(Some(&directory.path().join("sample.sqlite"))).unwrap();
        {
            let db = index.lock().unwrap();
            let tx = db.unchecked_transaction().unwrap();
            let mut stmt = source.prepare("select id,session_key,ordinal,text,role,message_key from search_messages_v1 order by id limit 10000").unwrap();
            let mut rows = stmt.query([]).unwrap();
            let mut insert = tx.prepare("insert into search_messages_v1(id,session_key,ordinal,text,payload,role,message_key) values(?1,?2,?3,?4,'{}',?5,?6)").unwrap();
            while let Some(row) = rows.next().unwrap() {
                insert
                    .execute(params![
                        row.get::<_, i64>(0).unwrap(),
                        row.get::<_, String>(1).unwrap(),
                        row.get::<_, i64>(2).unwrap(),
                        row.get::<_, String>(3).unwrap(),
                        row.get::<_, String>(4).unwrap(),
                        row.get::<_, String>(5).unwrap()
                    ])
                    .unwrap();
            }
            drop(insert);
            tx.execute("insert into search_sessions_v1 select distinct session_key,'1' from search_messages_v1", []).unwrap();
            tx.commit().unwrap();
        }
        let mut expected = Vec::new();
        for term in ["修复", "的"] {
            for _ in 0..3 {
                let start = std::time::Instant::now();
                let hits = index.hits(term).unwrap();
                eprintln!("补齐前 {term}：{:?}", start.elapsed());
                if expected.len() < 2 && !expected.iter().any(|(t, _)| *t == term) {
                    expected.push((term, hits));
                }
            }
        }
        let before = std::fs::metadata(directory.path().join("sample.sqlite"))
            .unwrap()
            .len();
        let start = std::time::Instant::now();
        {
            let db = index.lock().unwrap();
            let keys = db
                .prepare("select key from search_sessions_v1")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            for key in keys {
                let tx = db.unchecked_transaction().unwrap();
                backfill_short(&tx, &key).unwrap();
                tx.commit().unwrap();
            }
        }
        let after = std::fs::metadata(directory.path().join("sample.sqlite"))
            .unwrap()
            .len();
        eprintln!(
            "补齐耗时 {:?}，新增字节 {}",
            start.elapsed(),
            after - before
        );
        for (term, expected) in expected {
            for _ in 0..3 {
                let start = std::time::Instant::now();
                let hits = index.hits(term).unwrap();
                eprintln!("补齐后 {term}：{:?}", start.elapsed());
                assert_eq!(hits, expected);
            }
        }
    }

    #[test]
    #[ignore = "需指定真实索引路径，只读测量，不修改索引"]
    fn 真实索引只读检索基线() {
        let path =
            std::env::var("ALLSESSIONS_BENCH_INDEX").expect("需指定 ALLSESSIONS_BENCH_INDEX");
        let db =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let index = SearchIndex(Mutex::new(db), AtomicU8::new(IDLE));
        for term in ["error", "修复", "的", "allsessions", "error 修复"] {
            for run in 1..=3 {
                let started = std::time::Instant::now();
                let hits = index.hits(term).unwrap();
                eprintln!(
                    "检索 {term} 第{run}轮：{}ms，{}个会话",
                    started.elapsed().as_millis(),
                    hits.len()
                );
            }
        }
    }

    #[test]
    #[ignore = "手动性能测量，不以耗时作为通过条件"]
    fn 索引性能基线() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("benchmark.sqlite");
        let index = SearchIndex::open(Some(&path)).unwrap();
        let started = std::time::Instant::now();
        for session in 0..100 {
            index.refresh(&session.to_string(), "1", |visit| {
                for message in 0..100 {
                    visit(&json!({"role":"user", "_message_key":message.to_string(), "text":"error 修复搜索性能 ".repeat(30)}));
                }
                Ok(())
            }).unwrap();
        }
        eprintln!("首次索引（100 会话 / 10000 消息）：{:?}", started.elapsed());
        drop(index);
        let started = std::time::Instant::now();
        let index = SearchIndex::open(Some(&path)).unwrap();
        for session in 0..100 {
            index
                .refresh(&session.to_string(), "1", |_| {
                    panic!("缓存命中不应解析正文")
                })
                .unwrap();
        }
        eprintln!("重开并复用索引：{:?}", started.elapsed());
        let started = std::time::Instant::now();
        index.refresh("0", "2", |visit| {
            for message in 0..101 {
                visit(&json!({"role":"user", "_message_key":message.to_string(), "text":"error 修复搜索性能 ".repeat(30)}));
            }
            Ok(())
        }).unwrap();
        eprintln!("单会话更新：{:?}", started.elapsed());
        for term in ["error", "修复"] {
            let started = std::time::Instant::now();
            assert_eq!(index.hits(term).unwrap().len(), 100);
            eprintln!("查询 {term}：{:?}", started.elapsed());
        }
    }

    #[test]
    fn 后台复用行号时搜索快照仍返回原始片段() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.sqlite");
        let reader = SearchIndex::open(Some(&path)).unwrap();
        reader
            .lock()
            .unwrap()
            .execute_batch("pragma journal_mode=wal")
            .unwrap();
        let writer = SearchIndex::open(Some(&path)).unwrap();
        writer
            .refresh("s", "1", |v| {
                v(&json!({"text":"old match","_message_key":"old"}));
                Ok(())
            })
            .unwrap();
        reader
            .read_snapshot(|snapshot| {
                let mut hits = snapshot.query_hits("match", |_, _| true)?;
                writer
                    .refresh("s", "2", |v| {
                        v(&json!({"text":"new content","_message_key":"new"}));
                        Ok(())
                    })
                    .unwrap();
                let hit = &mut hits.get_mut("s").unwrap()[0];
                snapshot.hydrate_hit(hit, plain_snippet)?;
                assert_eq!(hit["snippet"], "old match");
                Ok(())
            })
            .unwrap();
        assert!(reader.hits("match").unwrap().is_empty());
        assert_eq!(
            reader.hits("content").unwrap()["s"][0]["message_key"],
            "new"
        );
    }

    #[test]
    fn 高频查询只保留有界候选且不加载正文() {
        let index = SearchIndex::open(None).unwrap();
        index.refresh("s", "1", |visit| {
            for i in 0..2000 {
                visit(&json!({"text":"error 正文".repeat(200),"role":"user","_message_key":format!("m{i}")}));
            }
            Ok(())
        }).unwrap();
        let start = std::time::Instant::now();
        let hits = index.hits("error").unwrap();
        eprintln!("查询耗时：{:?}", start.elapsed());
        assert!(hits["s"].len() <= 2);
        assert!(hits["s"][0].get("snippet").is_none());
    }

    #[test]
    fn 轻量候选保持角色排序同分顺序和删除过滤() {
        let index = SearchIndex::open(None).unwrap();
        index
            .refresh("s", "1", |visit| {
                for (key, role) in [
                    ("tool", "tool"),
                    ("assistant", "assistant"),
                    ("removed", "user"),
                    ("first", "user"),
                    ("second", "user"),
                    ("third", "user"),
                ] {
                    visit(&json!({"text":"修复 error", "role":role, "_message_key":key}));
                }
                Ok(())
            })
            .unwrap();
        for term in ["修复", "error"] {
            let hits = index.query_hits(term, |_, key| key != "removed").unwrap();
            assert_eq!(
                hits["s"]
                    .iter()
                    .map(|hit| hit["message_key"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                vec!["first", "second"]
            );
        }
    }

    #[test]
    fn 候选截取前排除已移除消息且保留每个词() {
        let index = SearchIndex::open(None).unwrap();
        index.refresh("s", "1", |visit| {
            for i in 0..20 {
                visit(&json!({"text":if i==19 {"error 稀有词"}else{"error"},"role":"user","_message_key":format!("m{i}")}));
            }
            Ok(())
        }).unwrap();
        let hits = index
            .query_hits("error 稀有词", |key, message| {
                key == "s" && message == "m19"
            })
            .unwrap();
        assert_eq!(hits["s"].len(), 2);
        assert!(hits["s"].iter().all(|hit| hit["message_key"] == "m19"));
        assert!(index.query_hits("error", |_, _| false).unwrap().is_empty());
    }

    #[test]
    fn 数据库错误不应被归为单会话解析错误() {
        let index = SearchIndex::open(None).unwrap();
        index
            .lock()
            .unwrap()
            .execute_batch("pragma query_only=on")
            .unwrap();
        assert!(matches!(
            index.refresh("s", "1", |_| Ok(())),
            Err(RefreshError::Database(_))
        ));
    }

    #[test]
    fn 旧索引升级清除派生数据后可重建() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.sqlite");
        {
            let index = SearchIndex::open(Some(&path)).unwrap();
            index
                .refresh("s", "1", |v| {
                    v(&json!({"text":"old"}));
                    Ok(())
                })
                .unwrap();
            index.lock().unwrap().execute_batch("alter table search_messages_v1 drop column role; alter table search_messages_v1 drop column message_key;").unwrap();
        }
        let index = SearchIndex::open(Some(&path)).unwrap();
        assert!(index.hits("old").unwrap().is_empty());
        index
            .refresh("s", "1", |v| {
                v(&json!({"text":"new"}));
                Ok(())
            })
            .unwrap();
        assert_eq!(index.hits("new").unwrap()["s"].len(), 1);
    }

    #[test]
    fn 超长消息只加载命中附近且索引可重新打开() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("search.sqlite");
        {
            let index = SearchIndex::open(Some(&path)).unwrap();
            index.refresh("s", "1", |visit| {
                visit(&json!({"text":format!("{}target{}", "前".repeat(100_000), "后".repeat(100_000))}));
                Ok(())
            }).unwrap();
        }
        let index = SearchIndex::open(Some(&path)).unwrap();
        assert_eq!(index.hits("target").unwrap()["s"].len(), 1);
        let messages = index.context("s", 0, "target").unwrap();
        let text = messages[0]["text"].as_str().unwrap();
        assert!(text.contains("target"));
        assert!(text.chars().count() <= 64_002);
        assert_eq!(messages[0]["text_truncated"], true);
    }

    #[test]
    fn 中文短词代码和大小写均可检索并定位() {
        let index = SearchIndex::open(None).unwrap();
        index.refresh("session", "1", |visit| {
            for i in 0..1200 {
                visit(&json!({"text":if i==650 {"修复更新 useEffect( HTTP_404".to_string()}else{"普通消息".repeat(50)},"role":"user","_message_key":format!("m{i}")}));
            }
            Ok(())
        }).unwrap();
        for query in ["更新", "修", "useEffect(", "http_404", "修复更新"] {
            let mut hits = index.hits(query).unwrap();
            assert_eq!(hits["session"][0]["ordinal"], 650);
            index
                .hydrate_hit(&mut hits.get_mut("session").unwrap()[0])
                .unwrap();
            assert!(
                hits["session"][0]["snippet"]
                    .as_str()
                    .unwrap()
                    .contains("HTTP_404")
            );
        }
        assert_eq!(index.context("session", 650, "更新").unwrap().len(), 5);
        assert!(index.hits("\" OR *").is_ok());
    }

    #[test]
    fn 增量更新回滚和清理不会留下旧命中() {
        let index = SearchIndex::open(None).unwrap();
        index
            .refresh("s", "1", |v| {
                v(&json!({"text":"before","role":"user"}));
                Ok(())
            })
            .unwrap();
        index
            .refresh("s", "1", |_| panic!("指纹未变不应重读来源"))
            .unwrap();
        assert!(
            index
                .refresh("s", "2", |v| {
                    v(&json!({"text":"broken"}));
                    Err("解析失败".into())
                })
                .is_err()
        );
        assert!(!index.hits("before").unwrap().is_empty());
        index
            .refresh("s", "2", |v| {
                v(&json!({"text":"after","role":"assistant"}));
                Ok(())
            })
            .unwrap();
        assert!(index.hits("before").unwrap().is_empty());
        assert!(!index.hits("after").unwrap().is_empty());
        index.prune(&BTreeSet::new()).unwrap();
        assert!(index.hits("after").unwrap().is_empty());
    }

    #[test]
    fn 摘要保留原文并处理小写展开字符() {
        let text = format!("{}İ MyComponent HTTP 404 更新", "前文".repeat(60));
        let result = snippet(&text, "mycomponent");
        assert!(result.contains("MyComponent HTTP 404"));
        assert!(result.starts_with('…'));
    }
}
