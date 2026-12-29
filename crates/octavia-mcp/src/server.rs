use super::*;
use axum::{
    body::{Body, HttpBody},
    extract::Request,
    http::{request::Parts, StatusCode},
    middleware::{self, Next},
    response::Response,
    Router,
};
use rmcp::{
    service::RequestContext,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    RoleServer, ServerHandler,
};
use std::collections::HashMap;
type Ctx = RequestContext<RoleServer>;
type Rpc<T> = Result<T, ErrorData>;
fn invalid(e: impl ToString) -> ErrorData {
    ErrorData::invalid_params(e.to_string(), None)
}
struct Session {
    engine: Engine,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        for task in self.tasks.get_mut().values() {
            task.abort()
        }
    }
}
// Dropping an unread HTTP/1 body can close the socket during the client's
// upload, so it sees a broken pipe instead of the 401. Discard frames without
// buffering them, and bound the work even for slow or oversized requests.
async fn discard_body(mut body: Body, mut remaining: usize) {
    while let Some(Ok(frame)) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await
    {
        if let Some(data) = frame.data_ref() {
            let Some(left) = remaining.checked_sub(data.len()) else {
                break;
            };
            remaining = left;
        }
    }
}

pub fn router(engine: Engine, remote: bool) -> Router {
    let auth = engine.auth.clone();
    let mut config = StreamableHttpServerConfig::default();
    if remote {
        config = config.disable_allowed_hosts()
    }
    let body_limit = config.max_request_body_bytes;
    let service = StreamableHttpService::new(
        move || {
            Ok(Session {
                engine: engine.clone(),
                tasks: Default::default(),
            })
        },
        LocalSessionManager::default().into(),
        config,
    );
    Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn(move |mut req: Request, next: Next| {
            let auth = auth.clone();
            async move {
                let header = req
                    .headers()
                    .get("authorization")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or_default();
                let Some(token) = auth.lookup(header).await else {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        discard_body(req.into_body(), body_limit),
                    )
                    .await;
                    return Err(StatusCode::UNAUTHORIZED);
                };
                req.extensions_mut().insert(token);
                Ok::<Response, StatusCode>(next.run(req).await)
            }
        }))
}
const RESOURCES: [&str; 5] = [
    "node/health",
    "alarms/active",
    "events/recent",
    "config/current",
    "plugins",
];
impl Engine {
    async fn resource(&self, uri: &str) -> Result<Value> {
        let lock = self.node.lock().await;
        let node = lock.as_ref().context("shutting down")?;
        let path = uri
            .split('?')
            .next()
            .and_then(|s| s.strip_prefix("octavia://"))
            .context("invalid URI")?;
        Ok(match path {
            "node/health" => node.health().await?,
            "alarms/active" => json!(node.core.alarms()),
            "events/recent" => json!(node
                .core
                .recent_events(None)
                .into_iter()
                .map(event)
                .collect::<Vec<_>>()),
            "config/current" => json!(node.doc),
            "plugins" => node.plugins(),
            _ => {
                let id = path
                    .strip_prefix("devices/")
                    .and_then(|s| s.strip_suffix("/live"))
                    .context("unknown resource")?;
                let device = node
                    .devices()
                    .find(|d| d.id == id)
                    .context("unknown device")?;
                let mut points = JsonObject::new();
                for p in &device.points {
                    points.insert(p.id.clone(), node.latest(&p.id)?);
                }
                Value::Object(points)
            }
        })
    }
}
impl ServerHandler for Session {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_resources_subscribe()
                .build(),
        )
    }
    async fn list_tools(&self, _: Option<PaginatedRequestParams>, _: Ctx) -> Rpc<ListToolsResult> {
        Ok(ListToolsResult::with_all_items(
            self.engine.tools.iter().map(|s| s.tool.clone()).collect(),
        ))
    }
    async fn call_tool(&self, r: CallToolRequestParams, ctx: Ctx) -> Rpc<CallToolResponse> {
        let token = ctx
            .extensions
            .get::<Parts>()
            .and_then(|p| p.extensions.get::<Token>())
            .cloned()
            .ok_or_else(|| invalid("missing identity"))?;
        let engine = self.engine.clone();
        let result = tokio::spawn(async move {
            engine
                .invoke(
                    token,
                    r.name.to_string(),
                    Value::Object(r.arguments.unwrap_or_default()),
                )
                .await
        })
        .await
        .map_err(invalid)?;
        Ok(match result {
            Ok(v) => CallToolResult::structured(v),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]),
        }
        .into())
    }
    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: Ctx,
    ) -> Rpc<ListResourcesResult> {
        let lock = self.engine.node.lock().await;
        let node = lock.as_ref().ok_or_else(|| invalid("shutdown"))?;
        let paths = RESOURCES
            .map(String::from)
            .into_iter()
            .chain(node.devices().map(|d| format!("devices/{}/live", d.id)));
        Ok(ListResourcesResult::with_all_items(
            paths
                .map(|p| Resource::new(format!("octavia://{p}"), p))
                .collect(),
        ))
    }
    async fn read_resource(
        &self,
        r: ReadResourceRequestParams,
        _: Ctx,
    ) -> Rpc<ReadResourceResponse> {
        let data = self.engine.resource(&r.uri).await.map_err(invalid)?;
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(data.to_string(), r.uri).with_mime_type("application/json")
        ])
        .into())
    }
    async fn unsubscribe(&self, r: UnsubscribeRequestParams, _: Ctx) -> Rpc<()> {
        if let Some(task) = self.tasks.lock().await.remove(&r.uri) {
            task.abort()
        }
        Ok(())
    }
    async fn subscribe(&self, r: SubscribeRequestParams, ctx: Ctx) -> Rpc<()> {
        let uri = r.uri;
        let engine = self.engine.clone();
        let mut last = engine.resource(&uri).await.map_err(invalid)?;
        let live = uri.starts_with("octavia://devices/");
        let health = uri == "octavia://node/health";
        let interval = uri
            .split_once('?')
            .map(|(_, q)| {
                q.strip_prefix("minIntervalMs=")
                    .unwrap_or_default()
                    .parse::<u64>()
            })
            .transpose()
            .map_err(invalid)?
            .unwrap_or(1000)
            .max(250);
        let key = uri.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(if health {
                    5000
                } else if live {
                    interval
                } else {
                    250
                }))
                .await;
                let Ok(data) = engine.resource(&uri).await else {
                    break;
                };
                let mut update = ResourceUpdatedNotificationParam::new(uri.clone());
                if live {
                    let Some(mut delta) = data.as_object().cloned() else {
                        break;
                    };
                    delta.retain(|id, s| {
                        s["quality"] != last[id]["quality"] || s["value"] != last[id]["value"]
                    });
                    if delta.is_empty() {
                        continue;
                    }
                    let mut meta = NotificationMetaObject::default();
                    meta.insert("points".into(), Value::Object(delta));
                    update.meta = Some(meta)
                } else if !health && data == last {
                    continue;
                }
                last = data;
                if ctx.peer.notify_resource_updated(update).await.is_err() {
                    break;
                }
            }
        });
        if let Some(old) = self.tasks.lock().await.insert(key, task) {
            old.abort()
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream},
    };

    async fn read_headers(socket: &mut BufReader<TcpStream>) -> Result<String> {
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            ensure!(socket.read_line(&mut headers).await? > 0, "unexpected EOF");
        }
        Ok(headers)
    }

    #[tokio::test]
    async fn c1_06_bad_token_keeps_post_connection_alive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine =
            Engine::start(dir.path().into(), vec![dir.path().join("plugins")], false).await?;
        let app = router(engine.clone(), false);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let mut socket = BufReader::new(TcpStream::connect(addr).await?);
        socket.get_ref().set_nodelay(true)?;
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let chunk = format!("{:x}\r\n{body}\r\n0\r\n\r\n", body.len());
        tokio::time::timeout(Duration::from_secs(10), async {
            for i in 0..100 {
                // Force headers to arrive first on the fresh socket, then reuse it
                // for ordinary chunked POSTs like Dart's HttpClient sends.
                let expect = if i == 0 { "Expect: 100-continue\r\n" } else { "" };
                let headers = format!("POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer wrong\r\nTransfer-Encoding: chunked\r\n{expect}\r\n");
                socket.write_all(headers.as_bytes()).await?;
                if i == 0 {
                    let interim = read_headers(&mut socket).await?;
                    ensure!(interim.starts_with("HTTP/1.1 100 "), "early response: {interim}");
                }
                socket.write_all(chunk.as_bytes()).await?;
                let response = read_headers(&mut socket).await?;
                ensure!(response.starts_with("HTTP/1.1 401 "), "POST {i}: {response}");
            }
            Ok::<_, anyhow::Error>(())
        }).await??;
        server.abort();
        engine.shutdown().await;
        Ok(())
    }
}
