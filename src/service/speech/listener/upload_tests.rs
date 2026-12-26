use super::*;
use axum::body::Bytes;
use hyper::body::Frame;
use std::{
    future::ready,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::time::{Instant, Interval, interval_at, sleep};

struct Paced {
    ticks: Interval,
    chunks: std::vec::IntoIter<Bytes>,
}

fn paced(seconds: u64, chunks: Vec<Bytes>) -> Body {
    let period = Duration::from_secs(seconds);
    Body::new(Paced {
        ticks: interval_at(Instant::now() + period, period),
        chunks: chunks.into_iter(),
    })
}

impl hyper::body::Body for Paced {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        if self.chunks.len() == 0 {
            return Poll::Ready(None);
        }
        std::task::ready!(self.ticks.poll_tick(cx));
        Poll::Ready(self.chunks.next().map(|chunk| Ok(Frame::data(chunk))))
    }
}

#[tokio::test(start_paused = true)]
async fn slow_wav_gets_a_fresh_processing_budget() {
    let wav = Bytes::from_static(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x02\0\0\0\0\0");
    let body = paced(4, vec![wav.slice(..44), wav.slice(44..)]);
    let received = handle_body(body, |bytes| async move {
        sleep(Duration::from_secs(4)).await;
        bytes
    })
    .await
    .unwrap();
    assert_eq!(received.as_slice(), wav.as_ref());
}

#[tokio::test(start_paused = true)]
async fn empty_frames_do_not_extend_a_stall() {
    let start = Instant::now();
    let body = paced(
        4,
        vec![
            Bytes::from_static(b"a"),
            Bytes::new(),
            Bytes::new(),
            Bytes::new(),
        ],
    );
    assert_eq!(
        handle_body(body, ready).await,
        Err(StatusCode::GATEWAY_TIMEOUT)
    );
    assert_eq!(start.elapsed(), Duration::from_secs(14));
}

#[tokio::test(start_paused = true)]
async fn steady_drip_hits_total_limit() {
    let start = Instant::now();
    let body = paced(4, vec![Bytes::from_static(b"a"); 30]);
    assert_eq!(
        handle_body(body, ready).await,
        Err(StatusCode::GATEWAY_TIMEOUT)
    );
    assert_eq!(start.elapsed(), Duration::from_secs(90));
}

#[tokio::test(start_paused = true)]
async fn oversized_stream_is_rejected_without_content_length() {
    let body = paced(
        1,
        vec![Bytes::from(vec![0; BODY_LIMIT]), Bytes::from_static(b"x")],
    );
    assert_eq!(
        handle_body(body, ready).await,
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    );
}

#[tokio::test(start_paused = true)]
async fn processing_still_times_out_after_five_seconds() {
    let start = Instant::now();
    assert_eq!(
        handle_body(Body::empty(), |_| sleep(Duration::from_secs(6))).await,
        Err(StatusCode::GATEWAY_TIMEOUT)
    );
    assert_eq!(start.elapsed(), Duration::from_secs(5));
}
