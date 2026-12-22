//! One authenticated bidirectional JSON-lines link carries inventory, commands,
//! acknowledgements and negotiated media ports. The default path uses
//! Tailscale. An explicitly approved Nearby pair has its own TLS stream.
use crate::{
    api::{Link, Service},
    discovery, ControlError, Machine, Mutation, State,
};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch, Semaphore},
};

const MAX_FRAME: usize = 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    Challenge {
        version: u32,
        id: String,
        key: [u8; 32],
        nonce: String,
    },
    Proof {
        signature: Vec<u8>,
    },
    Hello {
        version: u32,
        machine: Machine,
        nonce: String,
    },
    State {
        state: State,
        #[serde(default)]
        sent_t_ms: Option<u64>,
    },
    Media {
        reports: Vec<crate::MediaReport>,
    },
    Request {
        id: String,
        mutation: Mutation,
    },
    Reply {
        id: String,
        result: Result<State, ControlError>,
    },
    Power {
        sleeping: bool,
        #[serde(skip)]
        flushed: Option<std::sync::Arc<tokio::sync::Notify>>,
    },
    Pong {
        sent_t_ms: u64,
        #[serde(default)]
        can_prepare_output: bool,
    },
    PrepareOutput {
        ticket: u64,
        output: String,
    },
    OutputReady {
        ticket: u64,
    },
    IconRequest {
        id: String,
    },
    IconReply {
        id: String,
        png: Option<Vec<u8>>,
    },
    Close,
}
async fn read_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Frame, String> {
    let mut bytes = Vec::new();
    let read = reader
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .await
        .map_err(|e| e.to_string())?;
    if read == 0 {
        return Err("The peer disconnected.".into());
    }
    if bytes.len() > MAX_FRAME || bytes.last() != Some(&b'\n') {
        return Err("The control message exceeded its size limit.".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &Frame,
) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(frame).map_err(|e| e.to_string())?;
    if bytes.len() + 1 > MAX_FRAME {
        return Err("The control message exceeded its size limit.".into());
    }
    bytes.push(b'\n');
    writer.write_all(&bytes).await.map_err(|e| e.to_string())
}
/// Only this task writes an established link. A slow write cannot stop reads,
/// UDP liveness checks or report production. Watch channels replace stale
/// telemetry while reliable commands keep their bounded queue and ordering.
async fn session_writer<W: tokio::io::AsyncWrite + Unpin>(
    mut writer: W,
    peer: String,
    mut commands: mpsc::Receiver<Frame>,
    mut states: watch::Receiver<State>,
    mut reports: watch::Receiver<Vec<crate::MediaReport>>,
    projection: Option<crate::nearby::Projection>,
) -> Result<(), String> {
    let initial = states.borrow_and_update().for_receiver(&peer);
    let mut first = Frame::State {
        state: initial,
        sent_t_ms: Some(crate::history::now_ms()),
    };
    if let Some(map) = &projection {
        map.remap(&mut first, true)?;
    }
    write_frame(&mut writer, &first).await?;
    drop(first);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let mut frame = tokio::select! {
            command = commands.recv() => match command {
                Some(Frame::Close) | None => return Ok(()),
                Some(frame) => frame,
            },
            changed = states.changed() => {
                if changed.is_err() { return Ok(()); }
                Frame::State { state: states.borrow_and_update().for_receiver(&peer), sent_t_ms: Some(crate::history::now_ms()) }
            },
            changed = reports.changed() => {
                if changed.is_err() { return Ok(()); }
                Frame::Media { reports: reports.borrow_and_update().clone() }
            },
            _ = heartbeat.tick() => Frame::State { state: states.borrow().for_receiver(&peer), sent_t_ms: Some(crate::history::now_ms()) },
        };
        if let Some(map) = &projection {
            map.remap(&mut frame, true)?;
        }
        write_frame(&mut writer, &frame).await?;
        if let Frame::Power {
            flushed: Some(done),
            ..
        } = frame
        {
            done.notify_one();
        }
    }
}
pub async fn start(service: Arc<Service>, address: IpAddr, port: u16) -> Result<(), String> {
    start_with_listener(service, address, port, true).await
}
pub async fn start_with_listener(
    service: Arc<Service>,
    address: IpAddr,
    port: u16,
    listen: bool,
) -> Result<(), String> {
    if !(discovery::is_tailnet(address) || service.fake && address.is_loopback()) {
        return Err("The control listener must bind to a tailnet address.".into());
    }
    if listen {
        let initial = if service
            .changes
            .borrow()
            .machines
            .iter()
            .any(|m| m.is_self && m.online)
        {
            TcpListener::bind(SocketAddr::new(address, port)).await.ok()
        } else {
            None
        };
        let accepted = service.clone();
        tokio::spawn(async move {
            let slots = Arc::new(Semaphore::new(32));
            let mut initial = initial;
            loop {
                if !accepted
                    .changes
                    .borrow()
                    .machines
                    .iter()
                    .any(|m| m.is_self && m.online)
                {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                let bind = accepted
                    .changes
                    .borrow()
                    .machines
                    .iter()
                    .find(|m| m.is_self)
                    .and_then(|m| m.address.parse::<IpAddr>().ok())
                    .map(|ip| SocketAddr::new(ip, port))
                    .unwrap_or(SocketAddr::new(address, port));
                // Discovery may change between the initial bind and this task's
                // first poll. Never label an old listener with the new address.
                let first = initial
                    .take()
                    .filter(|listener| listener.local_addr().ok() == Some(bind));
                let bound = if let Some(listener) = first {
                    Ok(listener)
                } else {
                    TcpListener::bind(bind).await
                };
                let listener = match bound {
                    Ok(listener) => listener,
                    Err(error) => {
                        let _ = accepted
                            .update(|c| {
                                c.state.problems.retain(|p| p.code != "control_listener");
                                c.state.problems.push(crate::Problem::new(
                                    "control_listener",
                                    format!("Could not open the control link; retrying: {error}"),
                                    None,
                                    None,
                                ));
                                Ok(())
                            })
                            .await;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let _ = accepted
                    .update(|c| {
                        c.state.problems.retain(|p| p.code != "control_listener");
                        Ok(())
                    })
                    .await;
                loop {
                    tokio::select! {
                        incoming = listener.accept() => {
                            let (stream, _) = match incoming {
                                Ok(accepted) => accepted,
                                Err(_) => break,
                            };
                            let Ok(permit) = slots.clone().try_acquire_owned() else { continue; };
                            let service = accepted.clone();
                            tokio::spawn(async move { let _permit = permit; run_session(service, stream, None).await; });
                        }
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {
                            let current = accepted.changes.borrow().machines.iter().find(|m| m.is_self).and_then(|m| m.address.parse::<IpAddr>().ok());
                            if current != Some(bind.ip()) { break; }
                        }
                    }
                }
            }
        });
    }
    tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(16));
        loop {
            let state = service.snapshot().await;
            for peer in state
                .machines
                .iter()
                .filter(|m| !m.is_self && m.online && !crate::nearby::is_peer(&m.id))
            {
                if service.links.lock().await.contains_key(&peer.id) {
                    continue;
                }
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    break;
                };
                let service = service.clone();
                let peer = peer.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let Ok(ip) = peer.address.parse::<IpAddr>() else {
                        return;
                    };
                    if !(discovery::is_tailnet(ip) || service.fake && ip.is_loopback()) {
                        return;
                    }
                    if let Ok(Ok(stream)) = tokio::time::timeout(
                        Duration::from_secs(2),
                        TcpStream::connect(SocketAddr::new(ip, peer.control_port)),
                    )
                    .await
                    {
                        run_session(service, stream, Some(peer.id)).await;
                    }
                });
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    Ok(())
}
fn proof_message(signer: &Frame, verifier: &Frame) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&("any-app-any-speaker daemon proof v2", signer, verifier))
        .map_err(|e| e.to_string())
}
async fn run_session(service: Arc<Service>, stream: TcpStream, expected: Option<String>) {
    let problem_id = if expected.is_some() {
        expected.clone()
    } else {
        let address = stream.peer_addr().ok().map(|a| a.ip());
        service
            .snapshot()
            .await
            .machines
            .iter()
            .find(|m| !m.is_self && m.address.parse::<IpAddr>().ok() == address)
            .map(|m| m.id.clone())
    };
    if let Err(message) = session(service.clone(), stream, expected).await {
        let code = if message.contains("identity changed") {
            "peer_identity_changed"
        } else {
            "peer_connection"
        };
        let _ = service
            .update(|c| {
                c.state
                    .problems
                    .retain(|p| p.code != code || p.machine_id != problem_id);
                c.state
                    .problems
                    .push(crate::Problem::new(code, message, None, problem_id));
                Ok(())
            })
            .await;
    }
}

async fn session(
    service: Arc<Service>,
    stream: TcpStream,
    expected: Option<String>,
) -> Result<(), String> {
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let address = stream.peer_addr().map_err(|e| e.to_string())?.ip();
    let state = service.snapshot().await;
    let own = state
        .machines
        .iter()
        .find(|m| m.is_self)
        .ok_or("Local identity is missing.")?
        .clone();
    if !service.discovery_fresh.load(Ordering::Acquire) {
        return Err(
            "Tailscale is unavailable; new connections are paused until it can verify them.".into(),
        );
    }
    // Authenticate the socket's node before sending identifiers, MACs, or user data.
    let peer = state
        .machines
        .iter()
        .find(|m| {
            !m.is_self
                && m.online
                && expected.as_ref().is_none_or(|id| *id == m.id)
                && m.address.parse::<IpAddr>().ok() == Some(address)
        })
        .cloned()
        .ok_or("Unknown or unauthorised peer address. Tagged computers are not supported.")?;
    if service.fake {
        if !address.is_loopback() {
            return Err("Fake peers must use loopback.".into());
        }
    } else {
        let mut node = peer.clone();
        if let Some(id) = service.instance_node_id.get() {
            if address.to_string() != own.address {
                return Err(
                    "Local test instances must share this PC's verified tailnet address.".into(),
                );
            }
            node.id = id.clone();
        }
        discovery::authorize(&node, address, &own.user_id).await?;
    }
    let (read, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read);
    let nonce = crate::storage::random_hex()?;
    let identity = service.identity.as_ref().map_err(Clone::clone)?;
    let challenge = Frame::Challenge {
        version: 2,
        id: own.id.clone(),
        key: identity.verifying_key().to_bytes(),
        nonce: nonce.clone(),
    };
    let other = tokio::time::timeout(Duration::from_secs(3), async {
        write_frame(&mut writer, &challenge).await?;
        let other = read_frame(&mut reader).await?;
        let Frame::Challenge {
            version: 2,
            id,
            key,
            nonce,
        } = &other
        else {
            return Err("This peer uses an unsupported control protocol.".to_string());
        };
        if id != &peer.id || nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("The peer handshake is invalid.".into());
        }
        let verifying =
            VerifyingKey::from_bytes(key).map_err(|_| "The peer identity key is invalid.")?;
        let signature = identity
            .sign(&proof_message(&challenge, &other)?)
            .to_bytes()
            .to_vec();
        write_frame(&mut writer, &Frame::Proof { signature }).await?;
        let Frame::Proof { signature } = read_frame(&mut reader).await? else {
            return Err("The peer did not prove its daemon identity.".into());
        };
        let signature =
            Signature::from_slice(&signature).map_err(|_| "The peer proof is invalid.")?;
        verifying
            .verify_strict(&proof_message(&other, &challenge)?, &signature)
            .map_err(|_| "The peer could not prove its daemon identity.")?;
        // Serialize TOFU against simultaneous dials; never evict before this succeeds.
        {
            let _pins = service.links.lock().await;
            crate::storage::pin(&service.directory, &peer.id, key)?;
        }
        Ok::<_, String>(other)
    })
    .await
    .map_err(|_| "The daemon identity handshake took too long.")??;
    // Sensitive inventory is sent only after both node and daemon authentication.
    let claimed = tokio::time::timeout(Duration::from_secs(2), async {
        write_frame(
            &mut writer,
            &Frame::Hello {
                version: 2,
                machine: own.clone(),
                nonce: String::new(),
            },
        )
        .await?;
        match read_frame(&mut reader).await? {
            Frame::Hello {
                version: 2,
                machine,
                ..
            } if machine.id == peer.id
                && machine.user_id == own.user_id
                && machine.media_port > 0 =>
            {
                Ok(machine)
            }
            _ => Err("The authenticated peer inventory is invalid.".to_string()),
        }
    })
    .await
    .map_err(|_| "The peer did not finish its handshake.")??;
    if !service.discovery_fresh.load(Ordering::Acquire) || !service.peer_allowed(&peer.id).await {
        return Err("This peer is no longer authorised.".into());
    }
    // Stable IDs choose a preferred dial direction. Chosen nonces cannot win
    // arbitration; for a repeated direction the established link always wins.
    let dialer = if expected.is_some() {
        &own.id
    } else {
        &peer.id
    };
    let preferred = dialer == std::cmp::min(&own.id, &peer.id);
    let rank = format!(
        "{}:{}",
        if preferred { '0' } else { '1' },
        serde_json::to_string(&(challenge, other)).map_err(|e| e.to_string())?
    );
    authenticated(
        service,
        reader,
        writer,
        Session {
            own,
            peer,
            claimed,
            rank,
            projection: None,
        },
    )
    .await
}

struct Session {
    own: Machine,
    peer: Machine,
    claimed: Machine,
    rank: String,
    projection: Option<crate::nearby::Projection>,
}

pub(crate) async fn nearby_session(
    service: Arc<Service>,
    stream: tokio::io::DuplexStream,
    peer: Machine,
    alias: String,
) -> Result<(), String> {
    let state = service.snapshot().await;
    let own = state
        .machines
        .into_iter()
        .find(|m| m.is_self)
        .ok_or("Missing computer.")?;
    if !crate::nearby::is_peer(&peer.id) || !service.peer_allowed(&peer.id).await {
        return Err("Nearby pairing is no longer current.".into());
    }
    let (reader, writer) = tokio::io::split(stream);
    let projection = Some(crate::nearby::Projection {
        own: own.id.clone(),
        alias,
        peer: peer.id.clone(),
    });
    let rank = format!("0:nearby:{}", crate::storage::random_hex()?);
    authenticated(
        service,
        BufReader::new(reader),
        writer,
        Session {
            own,
            claimed: peer.clone(),
            peer,
            rank,
            projection,
        },
    )
    .await
}

async fn authenticated<
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
>(
    service: Arc<Service>,
    mut reader: BufReader<R>,
    writer: W,
    session: Session,
) -> Result<(), String> {
    let Session {
        own,
        peer,
        claimed,
        rank,
        projection,
    } = session;
    let (sender, receiver) = mpsc::channel(32);
    let warmup = Arc::new(crate::live_start::Window::default());
    {
        let mut links = service.links.lock().await;
        if let Some(old) = links.get(&peer.id) {
            if old.rank.as_bytes()[0] <= rank.as_bytes()[0] {
                return Ok(());
            }
            let _ = old.sender.try_send(Frame::Close);
        }
        links.insert(
            peer.id.clone(),
            Link {
                rank: rank.clone(),
                sender: sender.clone(),
                warmup: warmup.clone(),
            },
        );
    }
    let connected = service
        .update(|c| {
            c.state.problems.retain(|p| {
                !(p.machine_id.as_deref() == Some(&peer.id)
                    && ["peer_connection", "peer_identity_changed"].contains(&p.code.as_str()))
            });
            if projection.is_some() {
                if let Some(near) = &mut c.state.nearby {
                    near.phase = "connected".into();
                    near.paired = true;
                    near.code = None;
                    near.peer = Some(peer.name.clone());
                    near.message = "Connected directly with WireGuard.".into();
                }
            }
            if c.state.sleeping.contains(&peer.id) {
                c.power(&peer.id, false)?;
            }
            if let Some(machine) = c.state.machines.iter_mut().find(|m| m.id == peer.id) {
                machine.connected = true;
                machine.media_port = claimed.media_port;
                machine.media_available = claimed.media_available;
                machine.console_locked = claimed.console_locked;
                if claimed
                    .mac_address
                    .as_deref()
                    .is_some_and(|s| parse_mac(s).is_ok())
                {
                    machine.mac_address = claimed.mac_address.clone();
                }
            }
            Ok(())
        })
        .await;
    if connected.is_err() {
        cleanup(&service, &peer.id, &rank).await;
        return Err("Could not save the peer connection.".into());
    }
    service.remember_daemon(&peer.id);
    let (report_tx, report_rx) = watch::channel(Vec::new());
    let mut writing = tokio::spawn(session_writer(
        writer,
        peer.id.clone(),
        receiver,
        service.changes.subscribe(),
        report_rx,
        projection.clone(),
    ));
    // Device activation and state reconciliation are serial but cannot block
    // reading or writing media health on this authenticated session.
    let (control_tx, mut control_rx) = mpsc::channel(32);
    let process_service = service.clone();
    let process_peer = peer.id.clone();
    let process_own = own.id.clone();
    let process_rank = rank.clone();
    let heartbeat_sender = sender.clone();
    let processor = tokio::spawn(async move {
        let mut last_prepare = None;
        while let Some(frame) = control_rx.recv().await {
            if !process_service
                .session_allowed(&process_peer, &process_rank)
                .await
            {
                break;
            }
            let result = match frame {
                Frame::PrepareOutput { ticket, output } => {
                    // Limit work independently of the regular stream controls.
                    if last_prepare.is_none_or(|at: std::time::Instant| {
                        at.elapsed() >= Duration::from_millis(250)
                    }) {
                        last_prepare = Some(std::time::Instant::now());
                        crate::live_start::prepare_here(&process_service, &process_peer, &output);
                    }
                    let _ = sender.try_send(Frame::OutputReady { ticket });
                    Ok(())
                }
                Frame::Power { sleeping, .. } => process_service
                    .update(|c| c.power(&process_peer, sleeping))
                    .await
                    .map(|_| ()),
                Frame::State { state, .. } => process_service
                    .update(|c| c.merge_peer(&process_peer, &state))
                    .await
                    .map(|_| ()),
                Frame::Request { id, mutation } => {
                    let result = if mutation.owner() != Some(process_own.as_str()) {
                        Err(ControlError::invalid(
                            "Peer commands must name a local app.",
                        ))
                    } else if mutation.path == "unroute"
                        && mutation.body["app_id"]
                            .as_str()
                            .is_some_and(crate::is_input)
                    {
                        // Only the chosen receiver can stop an input remotely;
                        // like local Stop this must work without a disk write.
                        if mutation.body["destination_machine_id"].as_str()
                            == Some(process_peer.as_str())
                        {
                            process_service.update(|c| c.mutate_peer(&mutation)).await
                        } else {
                            Err(ControlError::invalid(
                                "Only stop inputs being sent to this computer.",
                            ))
                        }
                    } else {
                        process_service
                            .update_durable(|c| c.mutate_peer(&mutation))
                            .await
                    };
                    if sender
                        .send(Frame::Reply {
                            id,
                            result: result.map(|s| s.for_receiver(&process_peer)),
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                    Ok(())
                }
                Frame::Reply { id, result } => {
                    if let Ok(state) = &result {
                        let _ = process_service
                            .update(|c| c.merge_peer(&process_peer, state))
                            .await;
                    }
                    if let Some(reply) = process_service.pending.lock().await.remove(&id) {
                        let _ = reply.send(result);
                    }
                    Ok(())
                }
                _ => break,
            };
            if result.is_err() {
                let _ = sender.try_send(Frame::Close);
                break;
            }
        }
    });
    // Nearby may disappear from outside this future (sidecar exit, local
    // Cancel or Forget). Tokio detaches dropped JoinHandles by default.
    struct StopSession(tokio::task::AbortHandle, tokio::task::AbortHandle);
    impl Drop for StopSession {
        fn drop(&mut self) {
            self.0.abort();
            self.1.abort();
        }
    }
    let tasks = StopSession(processor.abort_handle(), writing.abort_handle());
    let result = async {
        // Keep one persistent read future: cancelling read_until mid-message loses bytes.
        let mut read_task = Box::pin(read_frame(&mut reader));
        let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
        let mut media_tick = tokio::time::interval(Duration::from_millis(100));
        let mut last_seen = tokio::time::Instant::now();
        loop {
            tokio::select! {
                incoming = &mut read_task => {
                    if !service.session_allowed(&peer.id,&rank).await { return Err("This peer is no longer authorised.".into()); }
                    let mut frame = incoming?; if let Some(map)=&projection{map.remap(&mut frame,false)?;} last_seen = tokio::time::Instant::now();
                    if let Frame::State { sent_t_ms: Some(sent_t_ms), .. } = &frame {
                        let _ = heartbeat_sender.try_send(Frame::Pong { sent_t_ms: *sent_t_ms, can_prepare_output: service.media.is_some() });
                    }
                    match frame {
                        Frame::IconRequest { id } => {
                            if !crate::icons::valid_id(&id) { return Err("Invalid icon identifier.".into()); }
                            let png = service.owned_icon(&id).map(|p| p.as_ref().clone());
                            let _ = heartbeat_sender.try_send(Frame::IconReply { id, png });
                        },
                        Frame::IconReply { id, png } => {
                            let pending = service.icon_pending.lock().await;
                            if let Some(reply) = pending.get(&(peer.id.clone(), id.clone())) {
                                if let Some(png) = png.filter(|p| crate::icons::valid(p) && crate::icons::id(p) == id) {
                                    let mut cache = service.icon_cache.lock().unwrap();
                                    cache.insert(id.clone(), png);
                                    reply.send_replace(cache.get(&id));
                                }
                            }
                        },
                        Frame::Pong { sent_t_ms, can_prepare_output } => {
                            warmup.supported.store(can_prepare_output, Ordering::Release);
                            let elapsed = crate::history::now_ms().saturating_sub(sent_t_ms);
                            if elapsed <= 60_000 { service.history.lock().unwrap().rtt.insert(peer.id.clone(), Some(elapsed as f64)); }
                        },
                        Frame::OutputReady { ticket } => warmup.finish(ticket),
                        Frame::PrepareOutput { ticket, output } => {
                            if output.is_empty() || output.len() > 1024 {
                                let _ = heartbeat_sender.try_send(Frame::OutputReady { ticket });
                            } else {
                                let _ = control_tx.try_send(Frame::PrepareOutput { ticket, output });
                            }
                        },
                        frame @ (Frame::Power { .. } | Frame::State { .. } | Frame::Request { .. } | Frame::Reply { .. }) => {
                            control_tx.try_send(frame).map_err(|_| "The peer sent control changes faster than they could be applied.")?;
                        },
                        Frame::Media { mut reports } => {
                            if reports.len() > crate::MAX_ITEMS { return Err("Too many media reports.".into()); }
                            for report in &mut reports { report.stats.sanitize(); }
                            if let Some(media) = &service.media {
                                // The worker checks destination identity and stream generation.
                                media.accept(&peer.id, reports);
                            } else {
                                let mut c = service.controller.lock().await;
                                reports.retain(|report| c.state.routes.iter().any(|r|
                                    r.id == report.route_id && r.source_machine_id == own.id && r.destination_machine_id == peer.id));
                                c.engine.accept_media_reports(&peer.id, &reports);
                            }
                        },
                        Frame::Close => break,
                        _ => return Err("Unexpected control message.".to_string()),
                    }
                    drop(read_task); read_task = Box::pin(read_frame(&mut reader));
                },
                result = &mut writing => return result.map_err(|e| e.to_string())?,
                _ = heartbeat.tick() => {
                    if !service.session_allowed(&peer.id,&rank).await { break; }
                    if last_seen.elapsed() >= Duration::from_secs(3) && !service.media.as_ref().is_some_and(|media| media.peer_alive(&peer.id)) { return Err("The peer stopped responding.".into()); }
                }
                _ = media_tick.tick() => {
                    if !service.session_allowed(&peer.id,&rank).await { break; }
                    let reports = if let Some(media) = &service.media {
                        media.reports(&peer.id)
                    } else {
                        let c = service.controller.lock().await;
                        c.engine.media_reports().into_iter().filter(|report|
                            c.state.routes.iter().any(|r| r.id == report.route_id && r.source_machine_id == peer.id
                                && r.destination_machine_id == own.id && r.state == "active")).collect()
                    };
                    report_tx.send_replace(reports);
                }
            }
        }
        Ok(())
    }.await;
    drop(tasks);
    // Both computers may dial at once. A loser can be woken by its
    // socket closing *after* the winner has published Connected. Do
    // not let its late error describe or revoke the replacement link.
    // Pre-authentication failures still go directly to run_session.
    if cleanup(&service, &peer.id, &rank).await {
        result
    } else {
        Ok(())
    }
}
async fn cleanup(service: &Service, peer_id: &str, rank: &str) -> bool {
    let mut links = service.links.lock().await;
    if links.get(peer_id).is_none_or(|link| link.rank != rank) {
        return false;
    }
    links.remove(peer_id);
    // Hold the link lock through the transition so a replacement cannot be marked lost.
    let _ = service
        .update(|c| {
            if let Some(peer) = c.state.machines.iter_mut().find(|m| m.id == peer_id) {
                peer.connected = false;
            }
            c.reconcile()
        })
        .await;
    true
}
pub fn parse_mac(mac: &str) -> Result<[u8; 6], String> {
    let bytes: Vec<_> = mac
        .split([':', '-'])
        .map(|s| {
            if s.len() == 2 {
                u8::from_str_radix(s, 16).ok()
            } else {
                None
            }
        })
        .collect();
    if bytes.len() != 6 || bytes.iter().any(Option::is_none) {
        return Err("The wake address is invalid.".into());
    }
    Ok(std::array::from_fn(|i| bytes[i].unwrap()))
}
pub fn magic_packet(mac: &str) -> Result<[u8; 102], String> {
    let mac = parse_mac(mac)?;
    let mut packet = [0xff; 102];
    for chunk in packet[6..].chunks_mut(6) {
        chunk.copy_from_slice(&mac);
    }
    Ok(packet)
}
/// Physical LAN interfaces are used only for the one Wake-on-LAN exception.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WakeInterface {
    pub address: std::net::Ipv4Addr,
    pub prefix: u8,
    pub mac: String,
}
impl WakeInterface {
    pub fn broadcast(&self) -> std::net::Ipv4Addr {
        let mask = u32::MAX
            .checked_shl((32 - self.prefix.min(32)) as u32)
            .unwrap_or(0);
        std::net::Ipv4Addr::from(u32::from(self.address) | !mask)
    }
}
pub fn local_wake_interfaces() -> Result<Vec<WakeInterface>, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("powershell.exe").creation_flags(0x08000000)
            .args(["-NoProfile","-NonInteractive","-Command", "$items = @(Get-NetAdapter -Physical | Where-Object Status -eq 'Up' | ForEach-Object { $adapter = $_; Get-NetIPAddress -InterfaceIndex $adapter.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue | ForEach-Object { @{ address=$_.IPAddress; prefix=$_.PrefixLength; mac=$adapter.MacAddress } } }); ConvertTo-Json -InputObject $items -Compress"])
            .output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("Could not find a physical network interface for wake.".into());
        }
        let interfaces: Vec<WakeInterface> =
            serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        Ok(interfaces
            .into_iter()
            .filter(valid_wake_interface)
            .collect())
    }
    #[cfg(not(windows))]
    {
        let output = std::process::Command::new("/sbin/ifconfig")
            .arg("-a")
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("Could not find a physical network interface for wake.".into());
        }
        Ok(parse_ifconfig(&String::from_utf8_lossy(&output.stdout)))
    }
}
fn valid_wake_interface(i: &WakeInterface) -> bool {
    i.prefix > 0
        && i.prefix <= 30
        && !i.address.is_loopback()
        && !i.address.is_link_local()
        && !discovery::is_tailnet(IpAddr::V4(i.address))
        && parse_mac(&i.mac).is_ok()
}
#[cfg(any(not(windows), test))]
fn parse_ifconfig(text: &str) -> Vec<WakeInterface> {
    let mut physical = false;
    let mut mac = None;
    let mut result = vec![];
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            physical = line.starts_with("en") && line.contains("UP") && line.contains("RUNNING");
            mac = None;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        if !physical {
            continue;
        }
        if words.first() == Some(&"ether") {
            mac = words.get(1).map(|s| s.to_string());
        }
        if words.first() == Some(&"inet") && words.get(2) == Some(&"netmask") {
            if let (Some(address), Some(mask), Some(mac)) = (
                words.get(1).and_then(|s| s.parse().ok()),
                words
                    .get(3)
                    .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok()),
                mac.clone(),
            ) {
                let interface = WakeInterface {
                    address,
                    prefix: mask.count_ones() as u8,
                    mac,
                };
                if valid_wake_interface(&interface) {
                    result.push(interface);
                }
            }
        }
    }
    result
}
pub fn wake_to(mac: &str, _address: IpAddr, _local_address: IpAddr) -> Result<(), String> {
    let packet = magic_packet(mac)?;
    let mut sent = false;
    for interface in local_wake_interfaces()? {
        if let Ok(socket) = UdpSocket::bind((interface.address, 0)) {
            if socket.set_broadcast(true).is_ok()
                && socket.send_to(&packet, (interface.broadcast(), 9)).is_ok()
            {
                sent = true;
            }
        }
    }
    if sent {
        Ok(())
    } else {
        Err("No physical network could send wake. A Wi-Fi PC may not wake; wake it by hand.".into())
    }
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    #[tokio::test]
    async fn slow_writer_survives_and_sends_latest_reports_after_it_unblocks() {
        let machine: Machine = serde_json::from_value(serde_json::json!({
            "id":"a", "name":"A", "platform":"test", "address":"127.0.0.1",
            "online":true, "is_self":true, "user_id":"test"
        }))
        .unwrap();
        let (_states, states) = watch::channel(State::new(machine));
        let (reports, report_rx) = watch::channel(vec![]);
        let (_commands, command_rx) = mpsc::channel(2);
        // The initial inventory cannot fit; emulate a peer that stops reading.
        let (writer, reader) = tokio::io::duplex(64);
        let writing = tokio::spawn(session_writer(
            writer,
            "b".into(),
            command_rx,
            states,
            report_rx,
            None,
        ));
        for n in 0..100 {
            reports.send_replace(vec![crate::MediaReport {
                route_id: n.to_string(),
                stream_id: 1,
                healthy: true,
                stats: crate::Stats::default(),
            }]);
        }
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(
            !writing.is_finished(),
            "a slow control write must not end the session"
        );
        let mut reader = BufReader::new(reader);
        let latest = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Frame::Media { reports } = read_frame(&mut reader).await.unwrap() {
                    break reports;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].route_id, "99");
        writing.abort();
    }
    #[test]
    fn physical_broadcast_and_mac_parsing() {
        let interfaces=super::parse_ifconfig("en0: flags=8863<UP,BROADCAST,RUNNING>\n\tether 00:11:22:33:44:55\n\tinet 192.168.4.9 netmask 0xffffff00 broadcast 192.168.4.255\nutun0: flags=UP,RUNNING\n\tinet 100.64.0.1 netmask 0xffffff00\n");
        assert_eq!(interfaces.len(), 1);
        assert_eq!(interfaces[0].broadcast().to_string(), "192.168.4.255");
        assert_eq!(interfaces[0].mac, "00:11:22:33:44:55");
    }
}
