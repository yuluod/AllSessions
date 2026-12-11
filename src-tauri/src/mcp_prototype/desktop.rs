mod clients;

use std::{
    sync::{Mutex, mpsc},
    thread::{self, JoinHandle},
};

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{ActivityRange, DEFAULT_HTTP_PORT, SessionTools, http};
use crate::{backend::BackendState, error::ApiError};

#[derive(Default)]
pub(crate) struct DesktopMcp {
    running: Mutex<Option<Running>>,
}

struct Running {
    range: ActivityRange,
    stop: oneshot::Sender<()>,
    worker: JoinHandle<Result<(), String>>,
}

impl Running {
    fn spawn(range: ActivityRange, tools: SessionTools, port: u16) -> Result<(Self, u16), String> {
        let (ready, started) = mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("allsessions-mcp".into())
            .spawn(move || {
                let runtime = http::runtime().inspect_err(|error| {
                    let _ = ready.send(Err(error.clone()));
                })?;
                runtime.block_on(async {
                    let (listener, address) = http::listen(port).await.inspect_err(|error| {
                        let _ = ready.send(Err(error.clone()));
                    })?;
                    if ready.send(Ok(address.port())).is_err() {
                        return Ok(());
                    }
                    let server = tokio::spawn(http::serve_connections(listener, address, tools));
                    let _ = stopped.await;
                    server.abort();
                    match server.await {
                        Err(error) if error.is_cancelled() => Ok(()),
                        Err(error) => Err(format!("MCP 服务异常结束：{error}")),
                        Ok(result) => result,
                    }
                })
            })
            .map_err(|error| format!("无法创建 MCP 服务线程：{error}"))?;
        let port = started.recv().map_err(|_| "MCP 服务启动时异常退出")??;
        Ok((
            Self {
                range,
                stop,
                worker,
            },
            port,
        ))
    }

    fn stop(self) -> Result<(), String> {
        let _ = self.stop.send(());
        self.worker.join().map_err(|_| "MCP 服务线程异常退出")?
    }
}

impl DesktopMcp {
    pub(crate) fn request(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        backend: &BackendState,
    ) -> Result<Value, ApiError> {
        let mut running = self.running.lock().map_err(|_| "无法读取 MCP 服务状态")?;
        let url = http::address(DEFAULT_HTTP_PORT);
        if running
            .as_ref()
            .is_some_and(|service| service.worker.is_finished())
            && let Some(service) = running.take()
        {
            service.stop()?;
        }
        match (method, path) {
            ("GET", "/api/mcp") => Ok(json!({
                "url": url,
                "range": running.as_ref().map(|service| &service.range),
                "default_range": ActivityRange::default(),
                "clients": clients::catalog_with_detection(&url, &backend.available_sources())?,
            })),
            ("POST", "/api/mcp/start") => {
                let range = read_range(body)?;
                if let Some(service) = running.as_ref() {
                    if service.range != range {
                        return Err(ApiError::invalid("请先停止 MCP 服务，再修改时间范围"));
                    }
                } else {
                    let tools = backend.mcp_tools(range.clone());
                    *running = Some(Running::spawn(range, tools, DEFAULT_HTTP_PORT)?.0);
                }
                Ok(json!({ "range": running.as_ref().map(|service| &service.range) }))
            }
            ("POST", "/api/mcp/stop") => {
                if let Some(service) = running.take() {
                    service.stop()?;
                }
                Ok(json!({ "range": null }))
            }
            ("POST", "/api/mcp/config") => clients::configure(body, &url).map_err(ApiError::from),
            ("POST", "/api/mcp/config/batch") => {
                clients::configure_batch(body, &url).map_err(ApiError::from)
            }
            _ => Err(ApiError::invalid("未知的 MCP 配置操作")),
        }
    }
}

fn read_range(body: &Value) -> Result<ActivityRange, ApiError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StartRequest {
        #[serde(default)]
        range: ActivityRange,
    }
    let request: StartRequest =
        serde::Deserialize::deserialize(body).map_err(|_| ApiError::invalid("MCP 时间范围无效"))?;
    request.range.current_query().map_err(ApiError::invalid)?;
    Ok(request.range)
}

#[cfg(test)]
#[test]
fn 桌面启动请求默认最近七天且拒绝无效日期() {
    assert_eq!(read_range(&json!({})).unwrap(), ActivityRange::default());
    for invalid in [
        json!({"project":"/fixture/old-scope"}),
        json!({"range":{"kind":"custom", "from":"2026-12-01", "to":""}}),
        json!({"range":{"kind":"custom", "from":"2026-12-02", "to":"2026-12-01"}}),
        json!({"range":{"kind":"custom", "from":"2026-02-30", "to":"2026-12-01"}}),
    ] {
        assert!(read_range(&invalid).is_err());
    }
}

#[cfg(test)]
#[test]
fn 桌面服务启动后可立即连接并在停止后释放端口() {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
        time::Duration,
    };

    let root = tempfile::tempdir().unwrap();
    let tools = super::tests::fixture(root.path());
    let (service, port) = Running::spawn(ActivityRange::default(), tools, 0).unwrap();
    let address = (Ipv4Addr::LOCALHOST, port);
    let other = tempfile::tempdir().unwrap();
    let tools = super::tests::fixture(other.path());
    assert!(Running::spawn(ActivityRange::default(), tools, port).is_err());

    let mut connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    write!(connection,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    ).unwrap();
    let mut response = String::new();
    connection.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.contains("search_sessions"));

    service.stop().unwrap();
    assert!(TcpStream::connect(address).is_err());
    let again = tempfile::tempdir().unwrap();
    let tools = super::tests::fixture(again.path());
    let (restarted, _) = Running::spawn(ActivityRange::default(), tools, port).unwrap();
    restarted.stop().unwrap();
}
