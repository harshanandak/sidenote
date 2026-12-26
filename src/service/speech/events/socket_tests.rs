use super::super::{listener::authorize, routes::PIECE_PATH};
use super::*;
use axum::{middleware, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::advance,
};

async fn connect(router: Router) -> TcpStream {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, router, |_| Ok(())));
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let peer = socket.connect(address).await.unwrap();
    peer.set_nodelay(true).unwrap();
    peer
}

async fn settle() {
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
}

async fn request(method: &str, count: usize) -> (tempfile::TempDir, TcpStream) {
    let dir = tempfile::tempdir().unwrap();
    let root = Arc::new(dir.path().to_owned());
    let clients = root.join("local/mcp");
    let bearer = format!("finch.{}", "a".repeat(64));
    let revision = blake3::hash(bearer.as_bytes()).to_hex().to_string();
    crate::core::store_io::write(
        &clients.join("clients.json"),
        &serde_json::json!({"speech:finch": revision}),
    )
    .unwrap();
    let hosts = Arc::new(vec!["finch".to_owned()]);
    let slots = Arc::new(tokio::sync::Semaphore::new(8));
    let router = Router::new()
        .route(
            PIECE_PATH,
            get(|| async { "snapshot" }).put(|body: Bytes| async move { body }),
        )
        .layer(middleware::from_fn(move |request, next| {
            authorize(root.clone(), hosts.clone(), slots.clone(), request, next)
        }));
    let mut peer = connect(router).await;
    let headers = format!(
        "{method} /v1/sessions/nest/pieces/wing HTTP/1.1\r\nHost: finch\r\nAuthorization: Bearer {bearer}\r\nContent-Length: {count}\r\n\r\n"
    );
    peer.write_all(headers.as_bytes()).await.unwrap();
    settle().await;
    (dir, peer)
}

async fn upload(chunks: usize) {
    let (_dir, mut peer) = request("PUT", chunks).await;
    for _ in 0..chunks {
        advance(Duration::from_secs(4)).await;
        peer.write_all(b"x").await.unwrap();
        settle().await;
    }
    let mut response = String::new();
    peer.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with(&"x".repeat(chunks)));
}

#[tokio::test(start_paused = true)]
async fn upload_survives_the_request_deadline() {
    upload(3).await;
}

#[tokio::test(start_paused = true)]
async fn upload_can_start_its_response_after_sixty_seconds() {
    upload(22).await;
}

#[tokio::test(start_paused = true)]
async fn other_requests_still_get_five_seconds_for_body_and_work() {
    let (_dir, mut peer) = request("GET", 3).await;
    advance(Duration::from_secs(4)).await;
    peer.write_all(b"x").await.unwrap();
    settle().await;
    assert_eq!(
        peer.try_read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    advance(Duration::from_secs(1)).await;
    let mut status = [0; 12];
    peer.read_exact(&mut status).await.unwrap();
    assert_eq!(&status, b"HTTP/1.1 504");
}

struct Flood(Arc<AtomicUsize>);
impl Drop for Flood {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Relaxed);
    }
}
impl hyper::body::Body for Flood {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::from_static(
            &[b'x'; 16384],
        )))))
    }
}

/// Waits until the peer takes nothing more. A delayed TCP acknowledgement can free room up to
/// 200 ms later, so the count has to hold for longer than that.
async fn stalled_frames(frames: &AtomicUsize) -> usize {
    let (mut last, mut quiet) = (0, 0);
    while quiet < 15 {
        std::thread::sleep(Duration::from_millis(20));
        settle().await;
        let sent = frames.load(Ordering::Relaxed);
        quiet = if sent > 1 && sent == last {
            quiet + 1
        } else {
            0
        };
        last = sent;
    }
    last
}

#[tokio::test(start_paused = true)]
async fn blocked_event_stream_is_dropped_after_sixty_seconds() {
    let frames = Arc::new(AtomicUsize::new(0));
    let counter = frames.clone();
    let router = Router::new().route(
        "/events",
        get(
            move |Extension(connection): Extension<Connection>| async move {
                let _ = connection.0.set(Limit::Streaming);
                (
                    [("content-type", "text/event-stream")],
                    Body::new(Flood(counter)),
                )
            },
        ),
    );
    let mut peer = connect(router).await;
    peer.write_all(b"GET /events HTTP/1.1\r\nHost: finch\r\n\r\n")
        .await
        .unwrap();
    let stalled = stalled_frames(&frames).await;
    advance(Duration::from_secs(59)).await;
    settle().await;
    assert_eq!(frames.load(Ordering::Relaxed), stalled);
    advance(Duration::from_secs(1)).await;
    settle().await;
    assert_eq!(frames.load(Ordering::Relaxed), 0);
}
