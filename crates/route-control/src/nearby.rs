//! Nearby is a separate, locally authorized transport. Discovery is a hint,
//! never trust. No account lookup, routable fallback or private key in the
//! companion. Only two matching, locally approved TLS endpoints can pair.
use crate::{api::Service, storage, ControlError, Machine};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::{Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    process::Command,
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

const FILE: &str = "nearby-pair.json";
const LOST: &str = "Nearby disconnected. Check the local network on both computers.";
const INVALID: &str = "Couldn't verify the other computer. Check both apps and try again.";
const SAVE: &str = "Couldn't save this pairing. Check storage and try again.";
const NO_HELPER: &str =
    "The Nearby helper is missing. Reinstall the complete app on this computer.";
const NO_PATH: &str = "No audio path. Check Local Network access and allow the app through the firewall on both computers.";
const MAX_CHUNK: usize = 32768;
type R<T> = Result<T, &'static str>;

pub fn is_peer(id: &str) -> bool {
    id.strip_prefix("nearby-").is_some_and(is_handle)
}
fn is_handle(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn handle(key: &[u8; 32]) -> String {
    format!("{:x}", Sha256::digest(key))[..32].into()
}

// A non-routable in-process label for Worker maps, NEVER a socket destination.
// The guard in send_datagram also prevents fallback while a child restarts.
pub fn endpoint() -> SocketAddr {
    SocketAddr::new(
        Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0xaaaa).into(),
        47311,
    )
}

#[derive(Clone, Default)]
pub struct Media(Arc<Port>);
#[derive(Default)]
struct Port {
    active: AtomicBool,
    pipes: Mutex<Option<Pipes>>,
}
struct Pipes {
    peer: String,
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<(Instant, Vec<u8>)>,
}
impl Media {
    pub fn active(&self) -> bool {
        self.0.active.load(Ordering::Acquire)
    }
    pub fn paired(&self, id: &str) -> bool {
        self.active()
            && self
                .0
                .pipes
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|p| p.peer == id)
    }
    pub fn send(&self, packet: &[u8]) -> bool {
        self.active()
            && packet.len() <= 1200
            && self
                .0
                .pipes
                .try_lock()
                .ok()
                .and_then(|p| p.as_ref().map(|p| p.tx.try_send(packet.to_vec()).is_ok()))
                .unwrap_or(false)
    }
    pub fn receive(&self, buf: &mut [u8]) -> Option<(usize, Duration)> {
        if !self.active() {
            return None;
        }
        let (at, data) = self.0.pipes.try_lock().ok()?.as_mut()?.rx.try_recv().ok()?;
        buf.get_mut(..data.len())?.copy_from_slice(&data);
        Some((data.len(), at.elapsed()))
    }
    fn attach(&self, pipes: Pipes) {
        *self.0.pipes.lock().unwrap() = Some(pipes);
        self.0.active.store(true, Ordering::Release);
    }
    fn disconnect(&self) {
        self.0.active.store(false, Ordering::Release);
        self.0.pipes.lock().unwrap().take();
    }
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub phase: String,
    pub paired: bool,
    pub available: bool,
    pub tailscale: bool,
    pub peer: Option<String>,
    pub code: Option<String>,
    pub message: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    action: String,
    code: Option<String>,
}
type Reply = oneshot::Sender<Result<(), ControlError>>;
pub struct Hub(mpsc::Sender<(Action, Reply)>);
impl Hub {
    pub(crate) async fn action(&self, a: Action) -> Result<(), ControlError> {
        let (tx, rx) = oneshot::channel();
        let busy = || ControlError::invalid("Nearby is busy. Wait a moment and try again.");
        self.0.try_send((a, tx)).map_err(|_| busy())?;
        rx.await.map_err(|_| busy())?
    }
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    peer: String,
    name: String,
    enabled: bool,
}
impl Saved {
    fn load(path: &Path) -> R<Self> {
        let file = path.join(FILE);
        match file.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(meta) if meta.is_file() && meta.len() <= 1024 => (),
            _ => return Err(SAVE),
        }
        let s: Self =
            serde_json::from_slice(&std::fs::read(file).map_err(|_| SAVE)?).map_err(|_| SAVE)?;
        if !(is_handle(&s.peer) || s.peer.is_empty() && !s.enabled) || s.name.len() > 80 {
            return Err(SAVE);
        }
        Ok(s)
    }
    fn persist(&self, dir: &Path) -> R<()> {
        storage::atomic_json(dir, FILE, &json!(self)).map_err(|_| SAVE)
    }
}
struct Context {
    service: Arc<Service>,
    media: Media,
    helper: PathBuf,
    port: u16,
    local: String,
    id: String,
    saved: Mutex<Saved>,
}
impl Context {
    fn saved(&self) -> Saved {
        self.saved.lock().unwrap().clone()
    }
    fn store(&self, s: Saved) -> R<()> {
        s.persist(&self.service.directory)?;
        *self.saved.lock().unwrap() = s;
        Ok(())
    }
    async fn status(&self, phase: &str, message: &str, prompt: Option<(&str, &str)>) {
        let saved = self.saved();
        let available = self.helper.is_file();
        let value = Status {
            phase: phase.into(),
            paired: !saved.peer.is_empty(),
            available,
            tailscale: self.service.discovery_fresh.load(Ordering::Acquire),
            peer: prompt
                .map(|(name, _)| name.to_owned())
                .or_else(|| (!saved.name.is_empty()).then_some(saved.name)),
            code: prompt.map(|(_, code)| code.to_owned()),
            message: if available { message } else { NO_HELPER }.into(),
        };
        let _ = self
            .service
            .update(|c| {
                c.state.nearby = Some(value);
                Ok(())
            })
            .await;
    }
    async fn close(&self, forget: bool) {
        self.media.disconnect();
        let id = format!("nearby-{}", self.saved().peer);
        if let Some(link) = self.service.links.lock().await.remove(&id) {
            let _ = link.sender.try_send(crate::peer::Frame::Close);
        }
        let _ = self
            .service
            .update(|c| c.disconnect_nearby(&id, forget))
            .await;
    }
}

pub async fn start(service: Arc<Service>, media: Media, local: String, port: u16) {
    let Ok(identity) = service.identity.as_ref() else {
        return;
    };
    let id = handle(&identity.verifying_key().to_bytes());
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let helper = exe.with_file_name(if cfg!(windows) {
        "aaas-media.exe"
    } else {
        "aaas-media"
    });
    let (tx, rx) = mpsc::channel(4);
    if service.nearby.set(Hub(tx)).is_err() {
        return;
    }
    let prior = Saved::load(&service.directory);
    let problem = prior.as_ref().err().copied();
    let c = Context {
        service,
        media,
        helper,
        port,
        local,
        id,
        saved: Mutex::new(prior.unwrap_or_default()),
    };
    c.status(
        if problem.is_some() { "error" } else { "off" },
        problem.unwrap_or(""),
        None,
    )
    .await;
    tokio::spawn(manager(c, rx));
}

async fn manager(c: Context, mut rx: mpsc::Receiver<(Action, Reply)>) {
    let mut run = c.saved().enabled && c.helper.is_file();
    let mut backoff = false;
    loop {
        let (approve, approved) = oneshot::channel();
        let mut confirm = Some(approve);
        let (running, delayed) = (run, backoff);
        let mut future = Box::pin(async {
            if !running {
                return std::future::pending::<R<()>>().await;
            }
            if delayed {
                sleep(Duration::from_secs(3)).await;
            }
            attempt(&c, approved).await
        });
        let change = loop {
            tokio::select! {
                _=c.service.wait_for_shutdown()=>{c.media.disconnect();return},
                result=&mut future => break Err(result.err().unwrap_or(LOST)),
                cmd=rx.recv()=>{
                    let Some((a,reply))=cmd else {return};
                    let bad=|| ControlError::invalid("This request is no longer current. Check the other computer and try again.");
                    let saved=c.saved();
                    match a.action.as_str() {
                        "approve"=>{
                            let live=c.service.changes.borrow().nearby.clone();
                            if !live.as_ref().is_some_and(|s|s.phase=="confirm" && s.code.is_some() && a.code==s.code) {
                                let _=reply.send(Err(bad()));continue;
                            }
                            if let Some(tx)=confirm.take() {
                                c.status("waiting","Confirm the same number on the other computer.",live.as_ref().and_then(|s|Some((s.peer.as_deref()?,s.code.as_deref()?)))).await;
                                let _=reply.send(tx.send(()).map_err(|_|bad()));
                            }else{let _=reply.send(Err(bad()));}
                            continue
                        }
                        "start" if saved.peer.is_empty() && !run && c.helper.is_file()=>(),
                        "cancel" | "forget"=>(),
                        "resume" if !saved.peer.is_empty() && !run && c.helper.is_file()=>(),
                        _=>{let _=reply.send(Err(bad()));continue;}
                    }
                    break Ok((a,reply))
                }
            }
        };
        drop(future);
        c.close(matches!(&change, Ok((action, _)) if action.action == "forget"))
            .await;
        match change {
            Err(reason) => {
                run = c.saved().enabled;
                backoff = run;
                c.status(if run { "reconnecting" } else { "error" }, reason, None)
                    .await;
            }
            Ok((action, reply)) => {
                let mut next = c.saved();
                if action.action == "forget" {
                    next = Saved::default();
                }
                next.enabled = action.action == "resume";
                let store = if action.action == "start" {
                    Ok(())
                } else {
                    c.store(next)
                };
                run = store.is_ok() && matches!(action.action.as_str(), "start" | "resume");
                backoff = false;
                let phase = match action.action.as_str() {
                    _ if store.is_err() => "error",
                    "start" => "searching",
                    "resume" => "reconnecting",
                    _ => "off",
                };
                c.status(phase, store.as_ref().err().copied().unwrap_or(""), None)
                    .await;
                let _ = reply.send(store.map_err(ControlError::invalid));
            }
        }
    }
}

#[derive(Deserialize)]
struct Event {
    event: String,
    peer: Option<String>,
    binding: Option<String>,
    code: Option<String>,
    reason: Option<String>,
}
impl Event {
    fn error(&self) -> &'static str {
        match self.reason.as_deref() {
            Some(
                "media-bind" | "media-unreachable" | "media-lost" | "media-pair" | "discovery-bind"
                | "control-bind" | "no-lan" | "discovery-read",
            ) => NO_PATH,
            Some("handshake" | "wrong-peer") => INVALID,
            _ => LOST,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    key: [u8; 32],
    platform: String,
    signature: Vec<u8>,
}

fn challenge(binding: &str, local: &str, remote: &str, platform: &str) -> R<Vec<u8>> {
    if binding.len() != 64
        || !binding.bytes().all(|b| b.is_ascii_hexdigit())
        || local == remote
        || !is_handle(local)
        || !is_handle(remote)
        || !matches!(platform, "macos" | "windows" | "linux")
    {
        return Err(INVALID);
    }
    Ok(format!("AAAS/Nearby/v1\0{binding}\0{local}\0{remote}\0{platform}").into_bytes())
}
fn verify(proof: &Proof, binding: &str, peer: &str, us: &str) -> R<()> {
    if handle(&proof.key) != peer {
        return Err(INVALID);
    }
    VerifyingKey::from_bytes(&proof.key)
        .map_err(|_| INVALID)?
        .verify_strict(
            &challenge(binding, peer, us, &proof.platform)?,
            &Signature::from_slice(&proof.signature).map_err(|_| INVALID)?,
        )
        .map_err(|_| INVALID)
}

async fn proof(c: &Context, control: &mut DuplexStream, binding: &str, peer: &str) -> R<String> {
    let identity = c.service.identity.as_ref().map_err(|_| INVALID)?;
    let platform = std::env::consts::OS;
    let signed = identity.sign(&challenge(binding, &c.id, peer, platform)?);
    let bytes = serde_json::to_vec(&Proof {
        key: identity.verifying_key().to_bytes(),
        platform: platform.into(),
        signature: signed.to_bytes().to_vec(),
    })
    .map_err(|_| INVALID)?;
    control
        .write_u16(bytes.len() as u16)
        .await
        .map_err(|_| LOST)?;
    control.write_all(&bytes).await.map_err(|_| LOST)?;
    let n = control.read_u16().await.map_err(|_| LOST)? as usize;
    if !(64..=1024).contains(&n) {
        return Err(INVALID);
    }
    let mut bytes = vec![0; n];
    control.read_exact(&mut bytes).await.map_err(|_| LOST)?;
    let p: Proof = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    verify(&p, binding, peer, &c.id)?;
    Ok(p.platform)
}

async fn send_frame(w: &mut (impl AsyncWrite + Unpin), kind: u8, data: &[u8]) -> R<()> {
    let mut packet = Vec::with_capacity(data.len() + 5);
    packet.extend_from_slice(&((data.len() + 1) as u32).to_be_bytes());
    packet.push(kind);
    packet.extend_from_slice(data);
    w.write_all(&packet).await.map_err(|_| LOST)
}
async fn read_pipe(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    events: mpsc::Sender<Event>,
    audio: mpsc::Sender<(Instant, Vec<u8>)>,
) -> R<()> {
    let mut buf = vec![0; MAX_CHUNK + 1];
    loop {
        let n = from.read_u32().await.map_err(|_| LOST)? as usize;
        if !(2..=buf.len()).contains(&n) {
            return Err(INVALID);
        }
        from.read_exact(&mut buf[..n]).await.map_err(|_| LOST)?;
        let body = &buf[1..n];
        match buf[0] {
            b'C' => to.write_all(body).await.map_err(|_| LOST)?,
            b'J' if body.len() <= 4096 => {
                let event: Event = serde_json::from_slice(body).map_err(|_| INVALID)?;
                if event.event == "error" {
                    return Err(event.error());
                }
                events.try_send(event).map_err(|_| INVALID)?;
            }
            b'M' if (8..=1200).contains(&body.len()) && body.starts_with(b"AAS1") => {
                let _ = audio.try_send((Instant::now(), body.to_vec()));
            }
            _ => return Err(INVALID),
        }
    }
}
async fn write_pipe(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut allow: oneshot::Receiver<()>,
    mut audio: mpsc::Receiver<Vec<u8>>,
) -> R<()> {
    let mut buf = vec![0; MAX_CHUNK];
    let mut allowed = false;
    loop {
        tokio::select! {
            result=&mut allow,if !allowed=>{
                result.map_err(|_|LOST)?;
                send_frame(&mut to,b'J',br#"{"op":"allow"}"#).await?;
                allowed=true;
            }
            bytes=audio.recv(),if allowed=>{
                send_frame(&mut to,b'M',&bytes.ok_or(LOST)?).await?;
            }
            result=from.read(&mut buf)=>{
                let n=result.map_err(|_|LOST)?;
                if n==0{return Err(LOST)}
                send_frame(&mut to,b'C',&buf[..n]).await?;
            }
        }
    }
}

async fn attempt(c: &Context, approve: oneshot::Receiver<()>) -> R<()> {
    let prior = c.saved();
    let preapproved = !prior.peer.is_empty();
    c.status(
        if preapproved {
            "reconnecting"
        } else {
            "searching"
        },
        if preapproved {
            "Open the other app and connect both computers to the same network."
        } else {
            "Choose Nearby on your other computer. Allow local network access on both."
        },
        None,
    )
    .await;
    let mut cmd = Command::new(&c.helper);
    cmd.arg("-nearby")
        .env("GOMAXPROCS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000 | 0x00008000);
    let mut child = cmd.spawn().map_err(|_| NO_HELPER)?;
    let mut stdin = child.stdin.take().ok_or(LOST)?;
    let stdout = child.stdout.take().ok_or(LOST)?;
    let config = json!({"id":c.id, "peer":prior.peer,"port":c.port,"local":c.local});
    send_frame(&mut stdin, b'J', config.to_string().as_bytes()).await?;
    let (mut ctrl, bridge) = tokio::io::duplex(128 * 1024);
    let (rd, wr) = tokio::io::split(bridge);
    let (event_tx, mut event_rx) = mpsc::channel::<Event>(2);
    let (allow, allow_rx) = oneshot::channel();
    let (to_media, rx) = mpsc::channel(32);
    let (tx, from_media) = mpsc::channel(16);
    let live = async {
        let event=timeout(Duration::from_secs(90),event_rx.recv()).await
            .map_err(|_|"No computer found. Open Nearby on both computers, check Local Network access and try again.")?.ok_or(LOST)?;
        let Event {
            event,
            peer: Some(peer),
            code: Some(code),
            binding: Some(binding),
            ..
        } = event
        else {
            return Err(INVALID);
        };
        if event != "connected"
            || code.len() != 8
            || !code.bytes().all(|b| b.is_ascii_digit())
            || preapproved && prior.peer != peer
        {
            return Err(INVALID);
        }
        let platform = timeout(Duration::from_secs(6), proof(c, &mut ctrl, &binding, &peer))
            .await
            .map_err(|_| INVALID)??;
        let kind = match platform.as_str() {
            "macos" => "Mac",
            "windows" => "Windows PC",
            _ => "Computer",
        };
        let name = format!("{kind} · {}", peer[..4].to_ascii_uppercase());
        if !preapproved {
            c.status(
                "confirm",
                "Only approve if the numbers match on both computers.",
                Some((&name, &code)),
            )
            .await;
        }
        timeout(Duration::from_secs(120), async {
            if !preapproved {
                approve.await.map_err(|_| LOST)?
            }
            ctrl.write_all(b"OK").await.map_err(|_| LOST)?;
            let mut response = [0; 2];
            ctrl.read_exact(&mut response).await.map_err(|_| LOST)?;
            if &response != b"OK" {
                return Err(INVALID);
            }
            Ok(())
        })
        .await
        .map_err(|_| "Pairing expired. Select Nearby on both computers to get a new number.")??;
        c.status("connecting", "Checking the encrypted audio path.", None)
            .await;
        allow.send(()).map_err(|_| LOST)?;
        let ready = timeout(Duration::from_secs(16), event_rx.recv())
            .await
            .map_err(|_| NO_PATH)?
            .ok_or(LOST)?;
        if ready.event != "ready" {
            return Err(INVALID);
        }
        if !preapproved {
            c.store(Saved {
                peer: peer.clone(),
                name: name.clone(),
                enabled: true,
            })?;
        }
        let id = format!("nearby-{peer}");
        c.media.attach(Pipes {
            peer: id.clone(),
            tx,
            rx,
        });
        let peer = Machine {
            id,
            name,
            platform,
            address: endpoint().ip().to_string(),
            online: true,
            enabled: true,
            connected: false,
            media_available: Some(true),
            console_locked: false,
            is_self: false,
            user_id: "nearby".into(),
            mac_address: None,
            link: "nearby".into(),
            network: None,
            control_port: 0,
            media_port: endpoint().port(),
        };
        c.service
            .update(|ctl| {
                ctl.state.machines.retain(|m| !is_peer(&m.id));
                ctl.state.machines.push(peer.clone());
                Ok(())
            })
            .await
            .map_err(|_| LOST)?;
        let ours = format!("nearby-{}", c.id);
        crate::peer::nearby_session(c.service.clone(), ctrl, peer, ours)
            .await
            .map_err(|_| LOST)
    };
    tokio::select! {
        result=live=>result,
        result=read_pipe(stdout,wr,event_tx,to_media)=>result,
        result=write_pipe(rd,stdin,allow_rx,from_media)=>result,
    }
}

// The same installation can also use Tailscale. Project only this daemon's
// identifier to the local, key-bound namespace. A Nearby peer can never
// claim a Tailscale identity or learn account, MAC or tailnet addresses.
#[derive(Clone)]
pub(crate) struct Projection {
    pub own: String,
    pub alias: String,
    pub peer: String,
}
impl Projection {
    pub fn remap(&self, frame: &mut crate::peer::Frame, sending: bool) -> Result<(), String> {
        use crate::peer::Frame;
        let (from, to) = if sending {
            (&self.own, &self.alias)
        } else {
            (&self.alias, &self.own)
        };
        let translate = |value: &mut String| {
            if value == from {
                value.clone_from(to)
            }
        };
        match frame {
            Frame::Request { mutation, .. } => {
                if !matches!(
                    mutation.path.as_str(),
                    "app" | "route" | "unroute" | "places"
                ) {
                    return Err(INVALID.into());
                }
                if !sending && mutation.owner() != Some(from.as_str()) {
                    return Err(INVALID.into());
                }
                let remap_ids = |body: &mut Value| -> Result<(), String> {
                    for k in ["machine_id", "destination_machine_id"] {
                        if let Some(v) = body.get_mut(k) {
                            if let Some(id) = v.as_str() {
                                if id == from {
                                    *v = Value::String(to.clone());
                                } else if id != self.peer {
                                    return Err(INVALID.into());
                                }
                            }
                        }
                    }
                    Ok(())
                };
                remap_ids(&mut mutation.body)?;
                if let Some(destinations) = mutation
                    .body
                    .get_mut("destinations")
                    .and_then(Value::as_array_mut)
                {
                    for dest in destinations {
                        remap_ids(dest)?;
                    }
                }
            }
            Frame::State { state, .. }
            | Frame::Reply {
                result: Ok(state), ..
            } => {
                if sending && state.this_machine_id != *from
                    || !sending && state.this_machine_id != self.peer
                {
                    return Err("Local computer identity changed; reconnecting.".into());
                }
                state.nearby = None;
                state.routes.retain(|r| {
                    r.destination_machine_id == *from || r.destination_machine_id == self.peer
                });
                translate(&mut state.this_machine_id);
                for m in &mut state.machines {
                    translate(&mut m.id);
                    m.address = endpoint().ip().to_string();
                    m.user_id = "nearby".into();
                    m.link = "nearby".into();
                    m.mac_address = None;
                    m.media_port = endpoint().port();
                    m.control_port = 0;
                    m.media_available = Some(true);
                    m.online = true;
                    m.connected = true;
                    m.name = match m.platform.as_str() {
                        "macos" => "Mac",
                        "windows" => "Windows PC",
                        _ => "Computer",
                    }
                    .into();
                }
                for a in &mut state.apps {
                    translate(&mut a.machine_id);
                }
                for o in &mut state.outputs {
                    translate(&mut o.machine_id);
                }
                for i in &mut state.inputs {
                    translate(&mut i.machine_id);
                }
                if state.input_receivers.remove(from) {
                    state.input_receivers.insert(to.clone());
                }
                for f in &mut state.input_feeds {
                    translate(&mut f.source_machine_id);
                    translate(&mut f.output.machine_id);
                }
                for r in &mut state.routes {
                    translate(&mut r.source_machine_id);
                    translate(&mut r.destination_machine_id);
                    translate(&mut r.effective_machine_id);
                    for p in &mut r.problems {
                        if let Some(id) = &mut p.machine_id {
                            translate(id)
                        }
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{peer::Frame, Mutation, State};

    #[test]
    fn identity_must_bind_both_endpoints_and_this_session() {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).unwrap();
        let identity = ed25519_dalek::SigningKey::from_bytes(&seed);
        let key = identity.verifying_key().to_bytes();
        let other = handle(&key);
        let this = storage::random_hex().unwrap()[..32].to_owned();
        let binding = format!("{:x}", Sha256::digest(b"one session"));
        let signature = identity
            .sign(&challenge(&binding, &other, &this, "macos").unwrap())
            .to_bytes()
            .to_vec();
        let mut p = Proof {
            key,
            platform: "macos".into(),
            signature,
        };
        verify(&p, &binding, &other, &this).unwrap();
        assert!(verify(&p, &"9".repeat(64), &other, &this).is_err());
        assert!(verify(&p, &binding, &this, &other).is_err());
        assert!(verify(&p, &binding, &other, &"9".repeat(32)).is_err());
        p.platform = "windows".into();
        assert!(verify(&p, &binding, &other, &this).is_err());
    }

    #[test]
    fn inventories_and_requests_stay_within_the_approved_pair() {
        let a = Projection {
            own: "tail-a".into(),
            alias: format!("nearby-{}", "a".repeat(32)),
            peer: format!("nearby-{}", "b".repeat(32)),
        };
        let b = Projection {
            own: "tail-b".into(),
            alias: a.peer.clone(),
            peer: a.alias.clone(),
        };
        let machine: Machine = serde_json::from_value(json!({
            "id":a.own,"name":"unrelated-name","platform":"macos","address":"127.0.0.1",
            "online":false,"is_self":true,"user_id":"unrelated-user","mac_address":"unrelated-mac"
        }))
        .unwrap();
        let mut state = State::new(machine);
        state.nearby = Some(Status {
            phase: "confirm".into(),
            code: Some("private-prompt".into()),
            ..Default::default()
        });
        let mut message = Frame::State {
            state: state.for_receiver(&a.peer),
            sent_t_ms: None,
        };
        a.remap(&mut message, true).unwrap();
        let wire = serde_json::to_string(&message).unwrap();
        for hidden in ["tail-a", "127.0.0.1", "unrelated-", "private-prompt"] {
            assert!(!wire.contains(hidden));
        }
        b.remap(&mut message, false).unwrap();
        let Frame::State { state, .. } = message else {
            panic!()
        };
        assert_eq!(state.this_machine_id, b.peer);
        assert!(state.input_receivers.contains(&b.peer));
        let mut msg = Frame::Request {
            id: "request".into(),
            mutation: Mutation {
                path: "places".into(),
                body: json!({"machine_id":a.peer,"destinations":[{"machine_id":a.own},{"machine_id":a.peer}]}),
            },
        };
        a.remap(&mut msg, true).unwrap();
        b.remap(&mut msg, false).unwrap();
        let Frame::Request { mutation, .. } = &mut msg else {
            panic!()
        };
        assert_eq!(mutation.body["machine_id"], b.own);
        assert_eq!(mutation.body["destinations"][0]["machine_id"], b.peer);
        assert_eq!(mutation.body["destinations"][1]["machine_id"], b.own);
        mutation.body["machine_id"] = json!(b.alias);
        mutation.body["destinations"][0]["machine_id"] = json!("third-party");
        assert!(b.remap(&mut msg, false).is_err());
    }

    #[test]
    fn disconnect_revokes_the_media_pipe() {
        let link = Media::default();
        let (tx, mut out) = mpsc::channel(1);
        let (_incoming, rx) = mpsc::channel(1);
        let id = format!("nearby-{}", "b".repeat(32));
        assert!(!link.send(b"AAS1data"));
        link.attach(Pipes {
            peer: id.clone(),
            tx,
            rx,
        });
        assert!(link.paired(&id));
        assert!(!link.paired("other"));
        assert!(link.send(b"AAS1data"));
        assert!(!link.send(&[0; 1201]));
        assert_eq!(out.try_recv().unwrap(), b"AAS1data");
        link.disconnect();
        assert!(!link.paired(&id));
        assert!(!link.send(b"AAS1data"));
        assert!(out.is_closed());
    }
}
