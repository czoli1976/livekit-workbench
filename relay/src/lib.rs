//! Relay: video straight from the publisher to each subscriber, past the SFU.
//!
//! The room's data messages carry the offers, answers and ICE candidates, so
//! any LiveKit server works, also one that does not know the codec. The media
//! never reaches the server. Both sides must reach each other on the network.
//!
//! How the media travels is up to the app, see [`OpenWay`].
//!
//! The publisher announces itself, each subscriber answers with `Want`, and the
//! publisher then calls it. Each subscriber costs the publisher one encoder.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use futures::future::BoxFuture;
use futures::StreamExt;
use livekit::options::DegradationPreference;
use livekit::prelude::*;
use livekit::webrtc::ice_candidate::IceCandidate;
use livekit::webrtc::media_stream_track::MediaStreamTrack;
use livekit::webrtc::peer_connection::{
    AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState,
};
use livekit::webrtc::peer_connection_factory::{
    native::PeerConnectionFactoryExt, PeerConnectionFactory, RtcConfiguration,
};
use livekit::webrtc::prelude::{
    MediaType, RtpEncodingParameters, RtpTransceiverDirection, RtpTransceiverInit,
};
use livekit::webrtc::session_description::{SdpType, SessionDescription};
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_frame::VideoBuffer;
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// The topic of the data messages below.
pub const TOPIC: &str = "wb-relay";

/// A call that works is up in well under a second on a local network. When it is
/// not, a new one with new ports is worth more than waiting: network filters on
/// managed machines refuse some UDP ports for as long as they are open.
const CALL_TIMEOUT: Duration = Duration::from_millis(800);
/// The same for a call to another device, for example a phone on Wi-Fi.
const REMOTE_CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// After this many attempts, wait longer between them.
const QUICK_ATTEMPTS: u32 = 25;
const SLOW_TIMEOUT: Duration = Duration::from_secs(10);
/// A call that was up may come back by itself.
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message {
    /// Subscriber to all: who publishes?
    Query,
    /// Publisher: video is available.
    Announce {
        stream: String,
    },
    /// Subscriber to publisher: call me.
    Want {
        stream: String,
    },
    Offer {
        stream: String,
        call: String,
        sdp: String,
    },
    Answer {
        call: String,
        sdp: String,
    },
    Ice {
        call: String,
        mid: String,
        line: i32,
        candidate: String,
    },
    /// The stream is over, or a subscriber is leaving this publisher.
    End {
        stream: String,
    },
    /// Never sent: the other side came into the room.
    #[serde(skip)]
    Joined,
    /// Never sent: the other side left the room.
    #[serde(skip)]
    Left,
}

/// A message with the identity of the other side.
type Incoming = (String, Message);
/// `None` sends to the whole room.
type Outgoing = (Option<String>, Message);

/// Where the room's event loop puts the relay messages it receives.
#[derive(Clone)]
pub struct Inbox(mpsc::UnboundedSender<Incoming>);

impl Inbox {
    fn deliver(&self, from: &str, payload: &[u8]) {
        match serde_json::from_slice(payload) {
            Ok(m) => {
                log::debug!("from {from}: {m:?}");
                let _ = self.0.send((from.to_string(), m));
            }
            Err(e) => log::warn!("relay message from {from}: {e}"),
        }
    }
}

impl Inbox {
    /// Takes what concerns the relay from an event of the room.
    pub fn event(&self, event: &RoomEvent) {
        match event {
            RoomEvent::DataReceived {
                payload,
                topic: Some(topic),
                participant_identity,
                ..
            } if topic == TOPIC => match participant_identity {
                // Not the participant: LiveKit's server announces one that
                // publishes nothing through it only every 3 seconds
                Some(who) if !who.as_str().is_empty() => self.deliver(who.as_str(), payload),
                _ => log::debug!("relay message from an unknown sender"),
            },
            RoomEvent::ParticipantConnected(p) => self.joined(p.identity().as_str()),
            RoomEvent::ParticipantDisconnected(p) => self.left(p.identity().as_str()),
            _ => {}
        }
    }

    fn joined(&self, who: &str) {
        let _ = self.0.send((who.to_string(), Message::Joined));
    }

    fn left(&self, who: &str) {
        let _ = self.0.send((who.to_string(), Message::Left));
    }
}

pub type Notify = Arc<dyn Fn(String) + Send + Sync>;

/// What to send, from the publish settings.
pub struct Video {
    pub source: NativeVideoSource,
    /// SDP codec name, for example "AV2X".
    pub codec: &'static str,
    pub bitrate_bps: u64,
    pub max_fps: f64,
    pub degradation: DegradationPreference,
}

fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or(0);
    format!("{time}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Sends the messages one after the other, so they arrive in order.
fn outbox(participant: LocalParticipant) -> mpsc::UnboundedSender<Outgoing> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Outgoing>();
    tokio::spawn(async move {
        while let Some((to, message)) = rx.recv().await {
            let packet = DataPacket {
                payload: serde_json::to_vec(&message).unwrap_or_default(),
                topic: Some(TOPIC.into()),
                reliable: true,
                destination_identities: to.iter().cloned().map(ParticipantIdentity::from).collect(),
            };
            match participant.publish_data(packet).await {
                Ok(()) => log::debug!("sent to {to:?}: {message:?}"),
                Err(e) => log::warn!("sending a relay message: {e}"),
            }
        }
    });
    tx
}

/// The relay is UDP only: late video over TCP is worse than lost video.
fn is_udp(candidate: &str) -> bool {
    candidate
        .split_whitespace()
        .nth(2)
        .is_some_and(|protocol| protocol.eq_ignore_ascii_case("udp"))
}

/// The candidate with another address.
fn with_address(candidate: &str, address: &str) -> String {
    let mut fields: Vec<&str> = candidate.split_whitespace().collect();
    if let Some(field) = fields.get_mut(4) {
        *field = address;
    }
    fields.join(" ")
}

/// Closing can take seconds on machines whose network filters slow it down.
fn close(call: Call) {
    let Call {
        pc,
        server,
        factory,
        ..
    } = call;
    pc.on_ice_candidate(None);
    pc.on_track(None);
    pc.on_connection_state_change(None);
    tokio::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            pc.close();
            drop(pc);
            drop(factory);
        })
        .await;
        if let Some(server) = server {
            server.close().await;
        }
    });
}

/// A server that runs for one call, such as a TURN server inside the app.
pub trait CallServer: Send + Sync {
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// Settings for one call, and the server it needs, if any.
pub type Way = (RtcConfiguration, Option<Box<dyn CallServer>>);

/// How the video may travel. Asked once for each call.
pub trait OpenWay: Send + Sync {
    fn open(&self) -> BoxFuture<'_, Result<Way>>;

    /// The address that leads this device to 127.0.0.1 of the other side. Only
    /// the Android emulator has one, for the computer it runs on.
    fn loopback_alias(&self) -> Option<&str> {
        None
    }
}

/// Only the direct way between the two network addresses.
pub struct Direct;

impl OpenWay for Direct {
    fn open(&self) -> BoxFuture<'_, Result<Way>> {
        Box::pin(async { Ok((RtcConfiguration::default(), None)) })
    }
}

/// One call to one subscriber, or from the publisher.
struct Call {
    id: String,
    pc: PeerConnection,
    /// Each call has WebRTC threads of its own. On machines whose network
    /// filters make closing a socket slow, a close blocks WebRTC's network
    /// thread, and with it every other connection on that thread.
    factory: PeerConnectionFactory,
    server: Option<Box<dyn CallServer>>,
    /// Candidates that came before the remote description.
    early: Option<Vec<IceCandidate>>,
    /// When the call was last up, or started.
    alive: Instant,
    was_up: bool,
    /// Calls to this subscriber before this one that did not get through.
    attempt: u32,
    /// The other side is on another device.
    remote: bool,
    /// See `OpenWay::loopback_alias`.
    alias: Option<String>,
}

impl Call {
    async fn new(
        id: String,
        peer: &str,
        attempt: u32,
        remote: bool,
        ways: &dyn OpenWay,
        out: &mpsc::UnboundedSender<Outgoing>,
    ) -> Result<Self> {
        let (rtc, server) = ways.open().await?;
        let factory = PeerConnectionFactory::default();
        let pc = factory
            .create_peer_connection(rtc)
            .map_err(|e| anyhow!("{e}"))?;
        let (out, peer, call) = (out.clone(), peer.to_string(), id.clone());
        let alias = ways.loopback_alias().map(str::to_string);
        // Packets from here reach the other side from its 127.0.0.1, and its
        // TURN server only lets addresses in that it has seen in a candidate
        let introduce = AtomicBool::new(alias.is_some());
        pc.on_ice_candidate(Some(Box::new(move |c| {
            let candidate = c.candidate();
            if !is_udp(&candidate) {
                return;
            }
            let send = |candidate: String| {
                let _ = out.send((
                    Some(peer.clone()),
                    Message::Ice {
                        call: call.clone(),
                        mid: c.sdp_mid(),
                        line: c.sdp_mline_index(),
                        candidate,
                    },
                ));
            };
            if introduce.swap(false, Ordering::Relaxed) {
                send(with_address(&candidate, "127.0.0.1"));
            }
            send(candidate);
        })));
        let started = Instant::now();
        pc.on_connection_state_change(Some(Box::new(move |state| {
            log::debug!(
                "connection {state:?} after {} ms",
                started.elapsed().as_millis()
            );
        })));
        Ok(Self {
            id,
            pc,
            factory,
            server,
            early: Some(Vec::new()),
            alive: Instant::now(),
            was_up: false,
            attempt,
            remote,
            alias,
        })
    }

    async fn remote(&mut self, sdp: &str, kind: SdpType) -> Result<()> {
        let description = SessionDescription::parse(sdp, kind).map_err(|e| anyhow!("{e}"))?;
        self.pc
            .set_remote_description(description)
            .await
            .map_err(|e| anyhow!("{e}"))?;
        for c in self.early.take().unwrap_or_default() {
            let _ = self.pc.add_ice_candidate(c).await;
        }
        Ok(())
    }

    async fn ice(&mut self, mid: &str, line: i32, candidate: &str) {
        if !is_udp(candidate) {
            return;
        }
        let candidate = match &self.alias {
            Some(a) if candidate.split_whitespace().nth(4) == Some("127.0.0.1") => {
                with_address(candidate, a)
            }
            _ => candidate.to_string(),
        };
        let Ok(c) = IceCandidate::parse(mid, line, &candidate) else {
            return;
        };
        match &mut self.early {
            Some(early) => early.push(c),
            None => {
                let _ = self.pc.add_ice_candidate(c).await;
            }
        }
    }

    /// True when the call has been down for too long.
    fn lost(&mut self) -> bool {
        let limit = if self.was_up {
            RECOVERY_TIMEOUT
        } else if self.attempt < QUICK_ATTEMPTS && self.remote {
            REMOTE_CALL_TIMEOUT
        } else if self.attempt < QUICK_ATTEMPTS {
            CALL_TIMEOUT
        } else {
            SLOW_TIMEOUT
        };
        match self.pc.connection_state() {
            PeerConnectionState::Connected => {
                self.alive = Instant::now();
                self.was_up = true;
                self.attempt = 0;
                false
            }
            PeerConnectionState::Failed => true,
            _ => self.alive.elapsed() > limit,
        }
    }
}

/// The connection to read statistics from.
type Current = Arc<Mutex<Option<PeerConnection>>>;

async fn stats(current: &Current) -> Option<Vec<RtcStats>> {
    let pc = current.lock().clone()?;
    pc.get_stats().await.ok()
}

// ---------------------------------------------------------------------------
// Publisher
// ---------------------------------------------------------------------------

pub struct Publisher {
    inbox: Inbox,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    current: Current,
}

impl Publisher {
    /// `own` is the app's own subscriber: its call gives the statistics.
    pub fn start(
        participant: LocalParticipant,
        own: String,
        ways: impl OpenWay + 'static,
        video: Video,
        notify: Notify,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let current = Current::default();
        let sender = Sending {
            stream: unique(),
            own,
            ways: Box::new(ways),
            video,
            notify,
            out: outbox(participant),
            calls: HashMap::new(),
            pending: HashMap::new(),
            current: current.clone(),
        };
        Self {
            inbox: Inbox(tx),
            stop: Some(stop),
            task: tokio::spawn(sender.run(rx, stopped)),
            current,
        }
    }

    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    pub async fn stats(&self) -> Option<Vec<RtcStats>> {
        stats(&self.current).await
    }

    /// Tell the subscribers, and close all calls.
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), self.task).await;
    }
}

struct Sending {
    stream: String,
    own: String,
    ways: Box<dyn OpenWay>,
    video: Video,
    notify: Notify,
    out: mpsc::UnboundedSender<Outgoing>,
    calls: HashMap<String, Call>,
    /// Subscribers whose offer failed, and the attempt that failed.
    /// `check` retries these. A failed offer has no `calls` entry.
    pending: HashMap<String, u32>,
    current: Current,
}

impl Sending {
    async fn run(
        mut self,
        mut rx: mpsc::UnboundedReceiver<Incoming>,
        mut stopped: tokio::sync::oneshot::Receiver<()>,
    ) {
        let announce = Message::Announce {
            stream: self.stream.clone(),
        };
        let _ = self.out.send((None, announce.clone()));
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                _ = &mut stopped => break,
                m = rx.recv() => {
                    let Some((from, message)) = m else { break };
                    match message {
                        Message::Query => {
                            let _ = self.out.send((Some(from), announce.clone()));
                        }
                        Message::Want { stream } if stream == self.stream => {
                            self.call(&from, 0).await;
                        }
                        Message::Answer { call, sdp } => {
                            if let Some(c) = self.calls.get_mut(&from).filter(|c| c.id == call) {
                                if let Err(e) = c.remote(&sdp, SdpType::Answer).await {
                                    (self.notify)(format!("Relay: {from} answered badly: {e}"));
                                }
                            }
                        }
                        Message::Ice { call, mid, line, candidate } => {
                            if let Some(c) = self.calls.get_mut(&from).filter(|c| c.id == call) {
                                c.ice(&mid, line, &candidate).await;
                            }
                        }
                        Message::Left => self.drop_peer(&from),
                        Message::End { stream } if stream == self.stream => self.drop_peer(&from),
                        _ => {}
                    }
                }
                _ = tick.tick() => self.check().await,
            }
        }
        let _ = self.out.send((
            None,
            Message::End {
                stream: self.stream.clone(),
            },
        ));
        *self.current.lock() = None;
        for (_, c) in self.calls.drain() {
            close(c);
        }
    }

    /// Call again whoever is not connected.
    async fn check(&mut self) {
        let lost: Vec<(String, u32)> = self
            .calls
            .iter_mut()
            .filter_map(|(peer, c)| c.lost().then(|| (peer.clone(), c.attempt)))
            .collect();
        let waiting: Vec<(String, u32)> = self
            .pending
            .iter()
            .map(|(peer, attempt)| (peer.clone(), *attempt))
            .collect();
        for (peer, attempt) in lost.into_iter().chain(waiting) {
            if attempt == 4 {
                (self.notify)(format!("Relay: no connection to {peer} yet, still trying"));
            }
            self.call(&peer, attempt + 1).await;
        }
    }

    fn drop_peer(&mut self, peer: &str) {
        self.pending.remove(peer);
        if let Some(c) = self.calls.remove(peer) {
            close(c);
            self.pick_current();
        }
    }

    /// The statistics come from the app's own subscriber if it is there.
    fn pick_current(&self) {
        let call = self.calls.get(&self.own).or(self.calls.values().next());
        *self.current.lock() = call.map(|c| c.pc.clone());
    }

    async fn call(&mut self, peer: &str, attempt: u32) {
        if let Some(old) = self.calls.remove(peer) {
            close(old);
        }
        match self.offer(peer, attempt).await {
            Ok(call) => {
                self.pending.remove(peer);
                self.calls.insert(peer.to_string(), call);
            }
            Err(e) => {
                self.pending.insert(peer.to_string(), attempt);
                (self.notify)(format!("Relay: could not call {peer}: {e}"));
            }
        }
        self.pick_current();
    }

    async fn offer(&self, peer: &str, attempt: u32) -> Result<Call> {
        let call = Call::new(
            unique(),
            peer,
            attempt,
            peer != self.own,
            &*self.ways,
            &self.out,
        )
        .await?;
        let wanted = format!("video/{}", self.video.codec);
        let codecs: Vec<_> = call
            .factory
            .get_rtp_sender_capabilities(MediaType::Video)
            .codecs
            .into_iter()
            .filter(|c| {
                c.mime_type.eq_ignore_ascii_case(&wanted)
                    || c.mime_type.eq_ignore_ascii_case("video/rtx")
            })
            .collect();
        if !codecs
            .iter()
            .any(|c| c.mime_type.eq_ignore_ascii_case(&wanted))
        {
            close(call);
            return Err(anyhow!("{} is not in this build", self.video.codec));
        }
        let error = |e| anyhow!("{e}");
        let track = call
            .factory
            .create_video_track("workbench", self.video.source.clone());
        let transceiver = call
            .pc
            .add_transceiver(
                MediaStreamTrack::Video(track),
                RtpTransceiverInit {
                    direction: RtpTransceiverDirection::SendOnly,
                    stream_ids: vec!["workbench".into()],
                    send_encodings: vec![RtpEncodingParameters {
                        max_bitrate: Some(self.video.bitrate_bps),
                        max_framerate: Some(self.video.max_fps),
                        ..Default::default()
                    }],
                },
            )
            .map_err(error)?;
        transceiver.set_codec_preferences(codecs).map_err(error)?;
        let sender = transceiver.sender();
        let mut parameters = sender.parameters();
        parameters.set_degradation_preference(self.video.degradation);
        sender.set_parameters(parameters).map_err(error)?;
        let offer = call
            .pc
            .create_offer(OfferOptions::default())
            .await
            .map_err(error)?;
        // Before the local description, which starts the candidates
        let _ = self.out.send((
            Some(peer.to_string()),
            Message::Offer {
                stream: self.stream.clone(),
                call: call.id.clone(),
                sdp: offer.to_string(),
            },
        ));
        call.pc.set_local_description(offer).await.map_err(error)?;
        Ok(call)
    }
}

// ---------------------------------------------------------------------------
// Subscriber
// ---------------------------------------------------------------------------

type OnFrame = Arc<dyn Fn(&dyn VideoBuffer) + Send + Sync>;

/// What to do with the received video.
pub struct Sink {
    /// Called with each decoded picture.
    pub frame: OnFrame,
    /// Called when the video ends.
    pub ended: Arc<dyn Fn() + Send + Sync>,
    pub decode: bool,
    /// Also receive the app's own video. It costs the publisher an encoder.
    pub own_video: bool,
}

pub struct Subscriber {
    inbox: Inbox,
    stop: tokio::sync::oneshot::Sender<()>,
    current: Current,
}

impl Subscriber {
    /// `own` is the app's own publisher: another publisher is preferred to it.
    pub fn start(
        participant: LocalParticipant,
        own: String,
        ways: impl OpenWay + 'static,
        sink: Sink,
        notify: Notify,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let current = Current::default();
        let out = outbox(participant);
        let receiving = Receiving {
            own,
            ways: Box::new(ways),
            sink,
            notify,
            out: out.clone(),
            from: None,
            call: None,
            consumer: None,
            current: current.clone(),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        tokio::spawn(receiving.run(rx, stopped));
        Self {
            inbox: Inbox(tx),
            stop,
            current,
        }
    }

    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    pub fn receiving(&self) -> bool {
        self.current.lock().is_some()
    }

    pub async fn stats(&self) -> Option<Vec<RtcStats>> {
        stats(&self.current).await
    }

    /// The call closes in the background.
    pub fn stop(self) {
        let _ = self.stop.send(());
    }
}

struct Receiving {
    own: String,
    ways: Box<dyn OpenWay>,
    sink: Sink,
    notify: Notify,
    out: mpsc::UnboundedSender<Outgoing>,
    /// The publisher and the stream this side follows.
    from: Option<(String, String)>,
    call: Option<Call>,
    consumer: Option<tokio::task::JoinHandle<()>>,
    current: Current,
}

impl Receiving {
    async fn run(
        mut self,
        mut rx: mpsc::UnboundedReceiver<Incoming>,
        mut stopped: tokio::sync::oneshot::Receiver<()>,
    ) {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            let (from, message) = tokio::select! {
                _ = &mut stopped => return self.hang_up(),
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => return self.hang_up(),
                },
                // An announcement may be missed
                _ = tick.tick() => {
                    if self.from.is_none() {
                        let _ = self.out.send((None, Message::Query));
                    }
                    continue;
                }
            };
            match message {
                Message::Joined if self.from.is_none() => {
                    let _ = self.out.send((Some(from), Message::Query));
                }
                Message::Announce { .. } if from == self.own && !self.sink.own_video => {}
                Message::Announce { stream } => {
                    let other = self.from.as_ref().is_some_and(|(p, _)| *p != self.own);
                    let known = self.from.as_ref() == Some(&(from.clone(), stream.clone()));
                    if known || (from == self.own && other) {
                        continue;
                    }
                    self.release_publisher();
                    self.from = Some((from.clone(), stream.clone()));
                    let _ = self.out.send((Some(from), Message::Want { stream }));
                }
                Message::Offer { stream, call, sdp } => {
                    if self.from.as_ref() != Some(&(from.clone(), stream)) {
                        continue;
                    }
                    self.hang_up();
                    if let Err(e) = self.answer(&from, call, &sdp).await {
                        (self.notify)(format!("Relay: could not answer {from}: {e}"));
                    }
                }
                Message::Ice {
                    call,
                    mid,
                    line,
                    candidate,
                } => {
                    if let Some(c) = self.call.as_mut().filter(|c| c.id == call) {
                        c.ice(&mid, line, &candidate).await;
                    }
                }
                Message::End { stream }
                    if self.from.as_ref() == Some(&(from.clone(), stream.clone())) =>
                {
                    self.ended()
                }
                Message::Left if self.from.as_ref().is_some_and(|(p, _)| *p == from) => {
                    self.ended()
                }
                _ => {}
            }
        }
    }

    /// Tell the current publisher to stop calling, then drop the local call.
    fn release_publisher(&mut self) {
        if let Some((peer, stream)) = self.from.clone() {
            let _ = self.out.send((Some(peer), Message::End { stream }));
        }
        self.hang_up();
    }

    fn ended(&mut self) {
        self.release_publisher();
        self.from = None;
        (self.sink.ended)();
        // Another publisher may still be there
        let _ = self.out.send((None, Message::Query));
    }

    fn hang_up(&mut self) {
        if let Some(c) = self.consumer.take() {
            c.abort();
        }
        *self.current.lock() = None;
        if let Some(c) = self.call.take() {
            close(c);
        }
    }

    async fn answer(&mut self, from: &str, id: String, sdp: &str) -> Result<()> {
        let mut call = Call::new(
            id.clone(),
            from,
            0,
            *from != self.own,
            &*self.ways,
            &self.out,
        )
        .await?;
        let (track_tx, mut track_rx) = mpsc::unbounded_channel();
        call.pc.on_track(Some(Box::new(move |event| {
            let _ = track_tx.send(event.track);
        })));
        let (frame, decode, notify, who) = (
            self.sink.frame.clone(),
            self.sink.decode,
            self.notify.clone(),
            from.to_string(),
        );
        self.consumer = Some(tokio::spawn(async move {
            let Some(MediaStreamTrack::Video(track)) = track_rx.recv().await else {
                return;
            };
            if !decode {
                return;
            }
            let mut stream = NativeVideoStream::new(track);
            let mut first = true;
            while let Some(f) = stream.next().await {
                if std::mem::take(&mut first) {
                    notify(format!("Receiving video from {who} over the relay"));
                }
                frame(f.buffer.as_ref());
            }
        }));
        let error = |e| anyhow!("{e}");
        call.remote(sdp, SdpType::Offer).await?;
        let answer = call
            .pc
            .create_answer(AnswerOptions::default())
            .await
            .map_err(error)?;
        let _ = self.out.send((
            Some(from.to_string()),
            Message::Answer {
                call: id,
                sdp: answer.to_string(),
            },
        ));
        call.pc.set_local_description(answer).await.map_err(error)?;
        *self.current.lock() = Some(call.pc.clone());
        self.call = Some(call);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        for m in [
            Message::Query,
            Message::Announce { stream: "1".into() },
            Message::Offer {
                stream: "1".into(),
                call: "2".into(),
                sdp: "v=0\r\n".into(),
            },
            Message::Ice {
                call: "2".into(),
                mid: "0".into(),
                line: 0,
                candidate: "candidate:1".into(),
            },
        ] {
            let bytes = serde_json::to_vec(&m).unwrap();
            assert_eq!(serde_json::from_slice::<Message>(&bytes).unwrap(), m);
        }
    }

    #[test]
    fn candidates_with_another_address() {
        let c = "candidate:1 1 udp 2122 127.0.0.1 5000 typ relay raddr 0.0.0.0 rport 0";
        assert_eq!(
            with_address(c, "10.0.2.2"),
            "candidate:1 1 udp 2122 10.0.2.2 5000 typ relay raddr 0.0.0.0 rport 0"
        );
        assert_eq!(with_address("candidate:1", "10.0.2.2"), "candidate:1");
    }

    #[test]
    fn only_udp_candidates() {
        assert!(is_udp("candidate:1 1 udp 2122 192.168.1.2 5000 typ host"));
        assert!(!is_udp(
            "candidate:1 1 tcp 1518 192.168.1.2 5000 typ host tcptype passive"
        ));
        assert!(!is_udp(""));
    }

    #[test]
    fn a_sender_the_room_does_not_know_yet() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let event = |participant_identity| RoomEvent::DataReceived {
            payload: Arc::new(b"{\"type\":\"query\"}".to_vec()),
            topic: Some(TOPIC.into()),
            kind: DataPacketKind::Reliable,
            participant: None,
            participant_identity,
        };
        let inbox = Inbox(tx);
        inbox.event(&event(Some("a".to_string().into())));
        inbox.event(&event(None));
        inbox.event(&event(Some(String::new().into())));
        assert_eq!(rx.try_recv().unwrap(), ("a".to_string(), Message::Query));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_bad_message_is_dropped() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let inbox = Inbox(tx);
        inbox.deliver("a", b"{\"type\":\"nonsense\"}");
        inbox.deliver("a", b"{\"type\":\"query\"}");
        assert_eq!(rx.try_recv().unwrap(), ("a".to_string(), Message::Query));
        assert!(rx.try_recv().is_err());
    }
}
