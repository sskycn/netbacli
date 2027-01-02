use super::Gateway;
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use netba_build::Result;
use std::{
    convert::Infallible,
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

type Body = UnsyncBoxBody<Bytes, hyper::Error>;
struct Proxy {
    gateway: Gateway,
    client: Client<HttpConnector, Incoming>,
}

fn error(code: StatusCode, msg: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(msg.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = code;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn token(headers: &HeaderMap, key: header::HeaderName, token: &str) -> bool {
    headers
        .get_all(key)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| v.trim().eq_ignore_ascii_case(token))
}

fn clean(headers: &mut HeaderMap, upgrade: bool) {
    let fields: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| name.trim().parse::<header::HeaderName>().ok())
        .collect();
    for name in fields {
        headers.remove(name);
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
    if upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
}

impl Proxy {
    async fn forward(
        &self,
        mut req: Request<Incoming>,
        peer: SocketAddr,
        permit: Arc<OwnedSemaphorePermit>,
    ) -> Response<Body> {
        let uri = req.uri();
        if req.method() == Method::CONNECT
            || uri.authority().is_some()
            || !uri.path().starts_with('/')
        {
            return error(
                StatusCode::BAD_REQUEST,
                "Expected a local origin-form request",
            );
        }
        let Some(host) = req.headers().get(header::HOST).cloned() else {
            return error(StatusCode::BAD_REQUEST, "Missing Host");
        };
        if self.gateway.address.ip().is_loopback()
            && !host
                .to_str()
                .ok()
                .and_then(|v| v.parse::<hyper::http::uri::Authority>().ok())
                .is_some_and(|a| {
                    a.host().eq_ignore_ascii_case("localhost")
                        || a.host()
                            .trim_matches(['[', ']'])
                            .parse::<std::net::IpAddr>()
                            .is_ok_and(|ip| ip.is_loopback())
                })
        {
            return error(StatusCode::FORBIDDEN, "Expected a loopback Host");
        }
        let Some(route) = self.gateway.routes.iter().find(|r| r.matches(uri.path())) else {
            return error(StatusCode::NOT_FOUND, "No development route");
        };
        let Some(upstream) = route.address else {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Project excluded from this session",
            );
        };
        if !route.available.as_ref().is_some_and(|state| state.ready()) {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Development service not ready",
            );
        }
        let upgrade = token(req.headers(), header::CONNECTION, "upgrade");
        if upgrade
            && (!route.websocket
                || req.method() != Method::GET
                || !token(req.headers(), header::UPGRADE, "websocket"))
        {
            return error(StatusCode::BAD_REQUEST, "Unsupported upgrade on this route");
        }
        let Ok(target) = Uri::builder()
            .scheme("http")
            .authority(upstream.to_string())
            .path_and_query(route.forward(uri))
            .build()
        else {
            return error(StatusCode::BAD_REQUEST, "Invalid request path");
        };
        *req.uri_mut() = target;
        let headers = req.headers_mut();
        clean(headers, upgrade);
        headers.remove("forwarded");
        headers.remove("x-forwarded-port");
        headers.insert(header::HOST, host.clone());
        headers.insert("x-forwarded-host", host);
        headers.insert("x-forwarded-proto", HeaderValue::from_static("http"));
        headers.insert("x-forwarded-for", peer.ip().to_string().parse().unwrap());
        let downstream = upgrade.then(|| hyper::upgrade::on(&mut req));
        let mut response = match timeout(Duration::from_secs(60), self.client.request(req)).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => return error(StatusCode::BAD_GATEWAY, "Development server unavailable"),
            Err(_) => return error(StatusCode::GATEWAY_TIMEOUT, "Development server timed out"),
        };
        let switching = response.status() == StatusCode::SWITCHING_PROTOCOLS;
        if switching {
            let Some(downstream) = downstream else {
                return error(StatusCode::BAD_GATEWAY, "Unexpected upgrade");
            };
            if !token(response.headers(), header::UPGRADE, "websocket")
                || !token(response.headers(), header::CONNECTION, "upgrade")
            {
                return error(StatusCode::BAD_GATEWAY, "Invalid WebSocket upgrade");
            }
            let upstream = hyper::upgrade::on(&mut response);
            tokio::spawn(async move {
                let _permit = permit;
                // Hyper's upgraded streams include any bytes read alongside
                // the handshake. Forward all frames, including HMR subprotocols.
                if let (Ok(client), Ok(server)) = (downstream.await, upstream.await) {
                    let _ = tokio::io::copy_bidirectional(
                        &mut TokioIo::new(client),
                        &mut TokioIo::new(server),
                    )
                    .await;
                }
            });
        }
        clean(response.headers_mut(), switching);
        response.map(BodyExt::boxed_unsync)
    }
}

impl Gateway {
    pub fn run(self, listener: TcpListener, stop: &AtomicBool) -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?
            .block_on(self.serve(listener, stop))
    }

    async fn serve(self, listener: TcpListener, stop: &AtomicBool) -> Result<()> {
        let server = tokio::net::TcpListener::from_std(listener)?;
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(3)));
        connector.set_nodelay(true);
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(8)
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(Duration::from_secs(15))
            .build(connector);
        let proxy = Arc::new(Proxy {
            gateway: self,
            client,
        });
        let slots = Arc::new(Semaphore::new(256));
        while !stop.load(Ordering::Relaxed) {
            let Ok(conn) = timeout(Duration::from_millis(100), server.accept()).await else {
                continue;
            };
            let (socket, peer) = match conn {
                Ok(connection) => connection,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            let Ok(permit) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let _ = socket.set_nodelay(true);
            let proxy = proxy.clone();
            let permit = Arc::new(permit);
            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    let proxy = proxy.clone();
                    let permit = permit.clone();
                    async move { Ok::<_, Infallible>(proxy.forward(req, peer, permit).await) }
                });
                let _ = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(15))
                    .serve_connection(TokioIo::new(socket), service)
                    .with_upgrades()
                    .await;
            });
        }
        Ok(())
    }
}
