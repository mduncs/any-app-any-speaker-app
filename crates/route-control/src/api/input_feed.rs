//! Explicit, local, one-consumer PCM stream. There is no socket or polling
//! task beyond the existing authenticated API; no work until POST.
use super::*;
use crate::{InputFeed, Output};
use audio_types::{InputFeedSink, OutputId, OutputInfo};
use axum::body::{Body, Bytes};
use tokio::time::Instant;

const RATE: u32 = 16_000;
const BYTES: usize = (RATE as usize / 100) * 2; // 10 ms signed 16-bit mono

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    source_machine_id: String,
}

struct Reader {
    id: String,
    live: Arc<AtomicBool>,
    queue: mpsc::Receiver<[u8; BYTES]>,
    changes: watch::Receiver<ModelState>,
    shutdown: watch::Receiver<bool>,
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}

pub(super) async fn open(
    State(service): State<Arc<Service>>,
    Json(request): Json<Request>,
) -> Result<Response, ControlError> {
    let id = format!(
        "input-feed:{}",
        storage::random_hex().map_err(ControlError::engine)?
    );
    let live = Arc::new(AtomicBool::new(true));
    let flag = live.clone();
    // Fixed storage on the media path. Never wait for an HTTP client or
    // build a stale speech backlog; a stalled reader ends this session.
    let (send, queue) = mpsc::channel(16);
    let (mut packet, mut used) = ([0u8; BYTES], 0);
    let write = Box::new(move |samples: &[f32]| {
        for sample in samples {
            let pcm = (sample * 32_768.).round() as i16;
            packet[used..used + 2].copy_from_slice(&pcm.to_le_bytes());
            used += 2;
            if used == BYTES {
                used = 0;
                if send.try_send(packet).is_err() {
                    flag.store(false, Ordering::Release);
                    break;
                }
            }
        }
    });
    let source = request.source_machine_id;
    service
        .update(|c| {
            c.input_peer(&source)?;
            let own = &c.state.this_machine_id;
            let name = "Audio reader (no speaker)";
            c.backend
                .offer_input_feed(InputFeedSink {
                    output: OutputInfo {
                        id: OutputId(id.clone()),
                        display_name: name.into(),
                        is_default: false,
                        is_virtual: true,
                        sample_rate: RATE,
                        channels: 1,
                    },
                    live: live.clone(),
                    write,
                })
                .map_err(|e| ControlError::invalid(e.to_string()))?;
            c.state.input_feeds.retain(|f| f.output.machine_id != *own);
            c.state.input_feeds.push(InputFeed {
                source_machine_id: source,
                output: Output {
                    id: id.clone(),
                    name: name.into(),
                    machine_id: own.clone(),
                    is_default: false,
                    is_virtual: true,
                    sample_rate: RATE,
                    level_left: 0.,
                    level_right: 0.,
                },
            });
            Ok(())
        })
        .await?;
    let reader = Reader {
        id: id.clone(),
        live,
        queue,
        changes: service.changes.subscribe(),
        shutdown: service.shutdown_complete.subscribe(),
    };
    let stream = futures_util::stream::unfold(reader, |mut reader| async move {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if !reader.live.load(Ordering::Acquire)
                || *reader.shutdown.borrow()
                || !reader
                    .changes
                    .borrow()
                    .input_feeds
                    .iter()
                    .any(|f| f.output.id == reader.id)
            {
                return None;
            }
            tokio::select! {
                data = reader.queue.recv() => {
                    let data = data?;
                    return Some((Ok::<_, Infallible>(Bytes::copy_from_slice(&data)), reader));
                },
                _ = reader.shutdown.changed() => return None,
                _ = tokio::time::sleep_until(deadline) => return None,
                changed = reader.changes.changed() => { changed.ok()?; },
            }
        }
    });
    Response::builder()
        .header("content-type", "application/octet-stream")
        .header("cache-control", "no-store")
        .header("x-audio-format", "s16le")
        .header("x-audio-rate", RATE)
        .header("x-audio-channels", 1)
        .header("x-input-output-id", id)
        .body(Body::from_stream(stream))
        .map_err(|_| ControlError::engine("Could not start the audio reader."))
}
