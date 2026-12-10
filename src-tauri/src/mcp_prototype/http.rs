use std::{
    convert::Infallible,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HOST, HeaderMap, HeaderValue, ORIGIN},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::{
    client::legacy::Client,
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use serde_json::Value;
use tokio::{
    net::TcpListener,
    runtime::{Builder, Runtime},
    sync::Semaphore,
    time::{sleep, timeout},
};

use super::{
    DEFAULT_HTTP_PROTOCOL, HTTP_PROTOCOL_VERSIONS, LEGACY_STDIO_PROTOCOL, MAX_REQUEST_BYTES,
    Protocol, SessionTools, dispatch, rpc_error, serve_stdio,
};

const ENDPOINT: &str = "/mcp";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const BRIDGE_TIMEOUT: Duration = Duration::from_secs(120);
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_CONNECTIONS: usize = 32;

struct Server {
    tools: Mutex<SessionTools>,
    authority: String,
    origin: String,
}

pub(super) fn serve(tools: SessionTools, port: u16) -> Result<(), String> {
    runtime()?.block_on(async {
        let (listener, address) = listen(port).await?;
        serve_connections(listener, address, tools).await
    })
}

pub(super) fn address(port: u16) -> String {
    format!("http://127.0.0.1:{port}{ENDPOINT}")
}

pub(super) async fn listen(port: u16) -> Result<(TcpListener, SocketAddr), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|error| format!("无法监听 127.0.0.1:{port}：{error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    Ok((listener, address))
}

pub(super) async fn serve_connections(
    listener: TcpListener,
    address: SocketAddr,
    tools: SessionTools,
) -> Result<(), String> {
    let server = Arc::new(Server {
        tools: Mutex::new(tools),
        authority: address.to_string(),
        origin: format!("http://{address}"),
    });
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    eprintln!("AllSessions MCP 已监听 {}{ENDPOINT}", server.origin);
    loop {
        let permit = Arc::clone(&connections)
            .acquire_owned()
            .await
            .map_err(|error| error.to_string())?;
        let (stream, _) = match listener.accept().await {
            Ok(connection) => connection,
            Err(error) => {
                drop(permit);
                eprintln!("AllSessions MCP：接受连接失败，稍后重试：{error}");
                sleep(ACCEPT_RETRY_DELAY).await;
                continue;
            }
        };
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request| {
                let server = Arc::clone(&server);
                async move { Ok::<_, Infallible>(handle(request, server).await) }
            });
            if let Err(error) = http1::Builder::new()
                .keep_alive(false)
                .timer(TokioTimer::new())
                .header_read_timeout(READ_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .await
            {
                eprintln!("AllSessions MCP：HTTP 连接失败：{error}");
            }
        });
    }
}

pub(super) fn bridge(port: u16) -> Result<(), String> {
    let address = address(port);
    let runtime = runtime()?;
    let client = Client::builder(TokioExecutor::new()).build_http();
    let mut protocol = DEFAULT_HTTP_PROTOCOL;
    serve_stdio(|mut request| {
        let legacy_initialize = request["method"] == "initialize"
            && request["params"]["protocolVersion"] == LEGACY_STDIO_PROTOCOL;
        if legacy_initialize {
            request["params"]["protocolVersion"] = Value::from(DEFAULT_HTTP_PROTOCOL);
        }
        let response = runtime.block_on(async {
            let outgoing = Request::post(&address)
                .header(CONTENT_TYPE, "application/json")
                .header(hyper::header::ACCEPT, "application/json, text/event-stream")
                .header(PROTOCOL_HEADER, protocol)
                .body(Full::new(Bytes::from(request.to_string())))
                .map_err(|error| error.to_string())?;
            timeout(BRIDGE_TIMEOUT, async {
                let response = client
                    .request(outgoing)
                    .await
                    .map_err(|error| format!("无法转发请求至 {address}：{error}"))?;
                match response.status() {
                    StatusCode::ACCEPTED if request.get("id").is_none() => return Ok(None),
                    StatusCode::OK => {}
                    status => return Err(format!("MCP 服务返回 HTTP {status}")),
                }
                let body = response
                    .into_body()
                    .collect()
                    .await
                    .map_err(|error| error.to_string())?;
                let mut reply: Value = serde_json::from_slice(&body.to_bytes())
                    .map_err(|error| format!("无法解析 MCP 服务响应：{error}"))?;
                if request["method"] == "initialize"
                    && let Some(negotiated) = HTTP_PROTOCOL_VERSIONS
                        .into_iter()
                        .find(|version| reply["result"]["protocolVersion"] == *version)
                {
                    protocol = negotiated;
                    if legacy_initialize && negotiated == DEFAULT_HTTP_PROTOCOL {
                        reply["result"]["protocolVersion"] = Value::from(LEGACY_STDIO_PROTOCOL);
                    }
                }
                Ok(Some(reply))
            })
            .await
            .map_err(|_| format!("等待 MCP 服务 {address} 超时"))?
        });
        match response {
            Ok(reply) => reply,
            Err(error) => {
                eprintln!("AllSessions MCP：桥接失败：{error}");
                request.get("id").map(|id| rpc_error(id, -32000, &error))
            }
        }
    })
}

pub(super) fn runtime() -> Result<Runtime, String> {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("无法启动 MCP 运行时：{error}"))
}

async fn handle(request: Request<Incoming>, server: Arc<Server>) -> Response<Full<Bytes>> {
    let mut hosts = request.headers().get_all(HOST).iter();
    if hosts.next().is_none_or(|host| host != &server.authority)
        || hosts.next().is_some()
        || request.uri().authority().is_some()
        || request
            .headers()
            .get_all(ORIGIN)
            .iter()
            .any(|origin| origin != &server.origin)
    {
        return reply(StatusCode::FORBIDDEN, "请求来源不受信任");
    }
    if request.uri().path() != ENDPOINT {
        return reply(StatusCode::NOT_FOUND, "服务路径为 /mcp");
    }
    if request.method() != Method::POST {
        let mut response = reply(StatusCode::METHOD_NOT_ALLOWED, "请使用 POST 请求");
        response
            .headers_mut()
            .insert(ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let protocol = match protocol_version(request.headers()) {
        Ok(version) => version,
        Err(error) => return reply(StatusCode::BAD_REQUEST, error),
    };
    if !request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return reply(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "请求体须为 application/json",
        );
    }

    let body = Limited::new(request.into_body(), MAX_REQUEST_BYTES as usize);
    let bytes = match timeout(READ_TIMEOUT, body.collect()).await {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(error)) if error.is::<LengthLimitError>() => {
            return reply(StatusCode::PAYLOAD_TOO_LARGE, "MCP 请求超过 64 KiB");
        }
        Ok(Err(_)) => return reply(StatusCode::BAD_REQUEST, "无法读取请求体"),
        Err(_) => return reply(StatusCode::REQUEST_TIMEOUT, "读取请求体超时"),
    };
    let request = match serde_json::from_slice(&bytes) {
        Ok(request) => request,
        Err(_) => {
            return json_reply(
                StatusCode::BAD_REQUEST,
                rpc_error(&serde_json::Value::Null, -32700, "JSON 解析失败"),
            );
        }
    };
    // 文件扫描和 SQLite 查询使用阻塞线程，同一项目的索引由所有连接共用。
    match tokio::task::spawn_blocking(move || {
        let mut tools = server.tools.lock().map_err(|_| "无法锁定项目索引")?;
        Ok::<_, &str>(dispatch(&request, &mut tools, Protocol::Http(protocol)))
    })
    .await
    {
        Ok(Ok(Some(value))) => json_reply(StatusCode::OK, value),
        Ok(Ok(None)) => reply(StatusCode::ACCEPTED, ""),
        Ok(Err(error)) => reply(StatusCode::INTERNAL_SERVER_ERROR, error),
        Err(error) => {
            eprintln!("AllSessions MCP：请求处理失败：{error}");
            reply(StatusCode::INTERNAL_SERVER_ERROR, "请求处理失败")
        }
    }
}

fn protocol_version(headers: &HeaderMap) -> Result<&'static str, &'static str> {
    let mut values = headers.get_all(PROTOCOL_HEADER).iter();
    let Some(value) = values.next() else {
        return Ok(DEFAULT_HTTP_PROTOCOL);
    };
    if values.next().is_some() {
        return Err("MCP 协议版本请求头重复");
    }
    HTTP_PROTOCOL_VERSIONS
        .into_iter()
        .find(|version| value == *version)
        .ok_or("不支持的 MCP 协议版本")
}

#[cfg(test)]
#[test]
fn 协议请求头支持默认值并拒绝无效或重复版本() {
    let mut headers = HeaderMap::new();
    assert_eq!(protocol_version(&headers), Ok(DEFAULT_HTTP_PROTOCOL));
    headers.insert(PROTOCOL_HEADER, HeaderValue::from_static("2025-11-25"));
    assert_eq!(protocol_version(&headers), Ok("2025-11-25"));
    headers.append(PROTOCOL_HEADER, HeaderValue::from_static("2025-11-25"));
    assert!(protocol_version(&headers).is_err());
    headers.insert(PROTOCOL_HEADER, HeaderValue::from_static("invalid"));
    assert!(protocol_version(&headers).is_err());
}

fn json_reply(status: StatusCode, value: serde_json::Value) -> Response<Full<Bytes>> {
    let mut response = reply(status, value.to_string());
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

fn reply(status: StatusCode, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
