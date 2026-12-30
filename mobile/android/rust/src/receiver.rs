use std::sync::Arc;
use std::time::Duration;

use futures::{future::BoxFuture, StreamExt};
use livekit::prelude::*;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_frame::VideoBuffer;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::oneshot;
use wb_relay::{Direct, OpenWay, Sink, Subscriber, Way};

/// The Workbench shows these messages in its Stats & Telemetry window.
const STATS_TOPIC: &str = "workbench.viewer-stats";

pub type Draw = Arc<dyn Fn(&dyn VideoBuffer) + Send + Sync>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Path {
    #[default]
    Relay,
    Routed,
}

impl Path {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "relay" => Some(Self::Relay),
            "routed" => Some(Self::Routed),
            _ => None,
        }
    }
}

/// In the emulator this is the computer it runs on, at its 127.0.0.1. Some
/// network filters on Macs let the video through only there.
const EMULATOR_HOST: &str = "10.0.2.2";

struct FromEmulator;

impl OpenWay for FromEmulator {
    fn open(&self) -> BoxFuture<'_, anyhow::Result<Way>> {
        Direct.open()
    }

    fn loopback_alias(&self) -> Option<&str> {
        Some(EMULATOR_HOST)
    }
}

/// What the screen shows, and what the Workbench gets once a second. The names
/// are those of the browser viewer page.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    codec: String,
    decoder: String,
    width: u32,
    height: u32,
    fps: f64,
    mbps: f64,
    decode_ms: f64,
    jitter_buffer_ms: f64,
    freezes: u32,
    freeze_seconds: f64,
    lost: i64,
    loss_ratio: f64,
    nack: u32,
    pli: u32,
    power_efficient: bool,
    user_agent: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub text: String,
    /// False when there is nothing more to wait for: not joined, or it failed.
    pub active: bool,
    pub stats: Stats,
}

/// The counters of one moment, to compare with the next one.
#[derive(Clone, Default)]
struct Sample {
    time_ms: f64,
    bytes: u64,
    packets: u64,
    lost: i64,
    decoded: u32,
    decode_s: f64,
    buffer_s: f64,
    emitted: u64,
}

fn read(report: &[RtcStats], before: Option<&Sample>, device: &str) -> Option<(Stats, Sample)> {
    let i = report.iter().find_map(|s| match s {
        RtcStats::InboundRtp(i) if i.stream.kind == "video" => Some(i),
        _ => None,
    })?;
    let codec = report
        .iter()
        .find_map(|s| match s {
            RtcStats::Codec(c) if c.rtc.id == i.stream.codec_id => {
                Some(c.codec.mime_type.replace("video/", ""))
            }
            _ => None,
        })
        .unwrap_or_default();
    let now = Sample {
        time_ms: i.rtc.timestamp as f64 / 1000.0,
        bytes: i.inbound.bytes_received,
        packets: i.received.packets_received,
        lost: i.received.packets_lost,
        decoded: i.inbound.frames_decoded,
        decode_s: i.inbound.total_decode_time,
        buffer_s: i.inbound.jitter_buffer_delay,
        emitted: i.inbound.jitter_buffer_emitted_count,
    };
    let mut stats = Stats {
        codec,
        decoder: i.inbound.decoder_implementation.clone(),
        width: i.inbound.frame_width,
        height: i.inbound.frame_height,
        freezes: i.inbound.freeze_count,
        freeze_seconds: i.inbound.total_freeze_duration,
        lost: i.received.packets_lost,
        nack: i.inbound.nack_count,
        pli: i.inbound.pli_count,
        power_efficient: i.inbound.power_efficient_decoder,
        user_agent: device.to_string(),
        ..Default::default()
    };
    // A new call starts its counters again
    if let Some(b) = before.filter(|b| b.bytes <= now.bytes && b.decoded <= now.decoded) {
        rates(&mut stats, b, &now);
    }
    Some((stats, now))
}

fn rates(stats: &mut Stats, before: &Sample, now: &Sample) {
    let seconds = (now.time_ms - before.time_ms) / 1000.0;
    if seconds <= 0.0 {
        return;
    }
    stats.mbps = (now.bytes - before.bytes) as f64 * 8.0 / seconds / 1e6;
    let frames = (now.decoded - before.decoded) as f64;
    stats.fps = frames / seconds;
    if frames > 0.0 {
        stats.decode_ms = (now.decode_s - before.decode_s) * 1000.0 / frames;
    }
    let emitted = now.emitted.saturating_sub(before.emitted) as f64;
    if emitted > 0.0 {
        stats.jitter_buffer_ms = (now.buffer_s - before.buffer_s) * 1000.0 / emitted;
    }
    let lost = (now.lost - before.lost).max(0) as f64;
    let all = now.packets.saturating_sub(before.packets) as f64 + lost;
    if all > 0.0 {
        stats.loss_ratio = lost / all;
    }
}

/// Joins the room and receives until `stop` fires or the server ends it.
pub async fn run(
    url: String,
    token: String,
    device: String,
    path: Path,
    draw: Draw,
    status: Arc<Mutex<Status>>,
    mut stop: oneshot::Receiver<()>,
) {
    let show = {
        let status = status.clone();
        move |text: String, active: bool| {
            log::info!("{text}");
            let mut s = status.lock();
            s.text = text;
            s.active = active;
        }
    };
    show(format!("Connecting to {url}"), true);
    let mut options = RoomOptions::default();
    options.auto_subscribe = path == Path::Routed;
    let connected = tokio::select! {
        r = Room::connect(&url, &token, options) => r,
        _ = &mut stop => return show("Left the call".into(), false),
    };
    let (room, mut events) = match connected {
        Ok(r) => r,
        Err(e) => return show(format!("Could not connect: {e}"), false),
    };
    show(
        format!("In room \"{}\", waiting for video", room.name()),
        true,
    );

    let subscriber = if path == Path::Relay {
        let (ended, notice) = (show.clone(), show.clone());
        let sink = Sink {
            frame: draw.clone(),
            ended: Arc::new(move || ended("The video ended".into(), true)),
            decode: true,
            own_video: false,
        };
        let me = room.local_participant();
        let notify = Arc::new(move |text| notice(text, true));
        Some(if url.contains(&format!("//{EMULATOR_HOST}:")) {
            Subscriber::start(me, String::new(), FromEmulator, sink, notify)
        } else {
            Subscriber::start(me, String::new(), Direct, sink, notify)
        })
    } else {
        None
    };
    let inbox = subscriber.as_ref().map(Subscriber::inbox);
    let mut routed: Option<(TrackSid, RemoteVideoTrack, tokio::task::JoinHandle<()>)> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut before = None;
    let end = loop {
        tokio::select! {
            _ = &mut stop => break "Left the call".to_string(),
            event = events.recv() => match event {
                Some(RoomEvent::Disconnected { reason }) => {
                    break format!("The server ended the connection ({reason:?})");
                }
                Some(RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Video(video), publication, ..
                }) if path == Path::Routed => {
                    let mime = publication.mime_type();
                    let Some(codec) = routed_codec(&mime) else {
                        break format!("Routed AV2X or AV1 required; received {mime}");
                    };
                    if let Some((_, _, consumer)) = routed.take() {
                        consumer.abort();
                        let _ = consumer.await;
                    }
                    let mut stream = NativeVideoStream::new(video.rtc_track());
                    let draw = draw.clone();
                    let consumer = tokio::spawn(async move {
                        while let Some(frame) = stream.next().await {
                            draw(&*frame.buffer);
                        }
                    });
                    routed = Some((publication.sid(), video, consumer));
                    before = None;
                    show(format!("Receiving routed {codec} through the SFU"), true);
                }
                Some(RoomEvent::TrackUnsubscribed { publication, .. }) if path == Path::Routed => {
                    if routed.as_ref().is_some_and(|(sid, _, _)| *sid == publication.sid()) {
                        if let Some((_, _, consumer)) = routed.take() {
                            consumer.abort();
                            let _ = consumer.await;
                        }
                        before = None;
                        status.lock().stats = Stats::default();
                        show("Routed video ended; waiting for a publisher".into(), true);
                    }
                }
                Some(RoomEvent::TrackSubscriptionFailed { error, .. }) if path == Path::Routed => {
                    break format!("Could not receive routed video: {error}");
                }
                Some(event) => {
                    if let Some(inbox) = &inbox { inbox.event(&event); }
                },
                None => break "The connection ended".to_string(),
            },
            _ = tick.tick() => {
                let report = match &subscriber {
                    Some(subscriber) => subscriber.stats().await.unwrap_or_default(),
                    None => match &routed {
                        Some((_, video, _)) => video.get_stats().await.unwrap_or_default(),
                        None => Vec::new(),
                    },
                };
                let Some((stats, now)) = read(&report, before.as_ref(), &device) else {
                    before = None;
                    status.lock().stats = Stats::default();
                    continue;
                };
                before = Some(now);
                status.lock().stats = stats.clone();
                let packet = DataPacket {
                    payload: serde_json::to_vec(&stats).unwrap_or_default(),
                    topic: Some(STATS_TOPIC.into()),
                    reliable: false,
                    destination_identities: Vec::new(),
                };
                if let Err(e) = room.local_participant().publish_data(packet).await {
                    log::debug!("sending statistics: {e}");
                }
            }
        }
    };
    if let Some(subscriber) = subscriber {
        subscriber.stop();
    }
    if let Some((_, _, consumer)) = routed {
        consumer.abort();
        let _ = consumer.await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), room.close()).await;
    status.lock().stats = Stats::default();
    show(end, false);
}

/// Codecs allowed by the routed comparison receiver; reject accidental fallbacks.
fn routed_codec(mime: &str) -> Option<&'static str> {
    if mime.eq_ignore_ascii_case("video/AV2X") {
        Some("AV2X")
    } else if mime.eq_ignore_ascii_case("video/AV1") {
        Some("AV1")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_comparison_codecs_are_explicit() {
        assert_eq!(routed_codec("video/av2x"), Some("AV2X"));
        assert_eq!(routed_codec("video/AV1"), Some("AV1"));
        assert_eq!(routed_codec("video/H264"), None);
        assert_eq!(routed_codec("audio/AV1"), None);
    }

    #[test]
    fn path_is_explicit() {
        assert_eq!(Path::parse("relay"), Some(Path::Relay));
        assert_eq!(Path::parse("routed"), Some(Path::Routed));
        assert_eq!(Path::parse("other"), None);
        assert_eq!(Path::default(), Path::Relay);
    }

    #[test]
    fn rates_between_two_moments() {
        let before = Sample {
            time_ms: 1000.0,
            ..Default::default()
        };
        let now = Sample {
            time_ms: 3000.0,
            bytes: 250_000,
            packets: 98,
            lost: 2,
            decoded: 60,
            decode_s: 0.3,
            buffer_s: 2.4,
            emitted: 60,
        };
        let mut s = Stats::default();
        rates(&mut s, &before, &now);
        assert_eq!((s.mbps, s.fps, s.loss_ratio), (1.0, 30.0, 0.02));
        assert!((s.decode_ms - 5.0).abs() < 1e-9);
        assert!((s.jitter_buffer_ms - 40.0).abs() < 1e-9);
    }

    /// The screen takes R, G, B, A in memory.
    #[test]
    fn red_stays_red() {
        use livekit::webrtc::video_frame::{I420Buffer, VideoFormatType};
        let mut picture = I420Buffer::new(16, 16);
        let (y, u, v) = picture.data_mut();
        y.fill(81);
        u.fill(90);
        v.fill(240);
        let mut pixels = vec![0; 16 * 16 * 4];
        let buffer: &dyn VideoBuffer = &picture;
        buffer.to_argb(VideoFormatType::ABGR, &mut pixels, 16 * 4, 16, 16);
        assert!(
            pixels[0] > 240 && pixels[1] < 15 && pixels[2] < 15,
            "{:?}",
            &pixels[..4]
        );
        assert_eq!(pixels[3], 255);
    }

    /// A call with a Workbench: `RECEIVER_LINK` is a viewer link of its headless
    /// mode, `#url=...&token=...`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a Workbench that sends"]
    async fn receives_a_call() {
        let link = std::env::var("RECEIVER_LINK").unwrap();
        let field = |name: &str| {
            let rest = link.split(&format!("{name}=")).nth(1).unwrap();
            rest.split('&')
                .next()
                .unwrap()
                .replace("%3A", ":")
                .replace("%2F", "/")
        };
        let frames = Arc::new(Mutex::new((0, (0, 0))));
        let seen = frames.clone();
        let draw: Draw = Arc::new(move |picture| {
            let mut pixels = vec![0; (picture.width() * picture.height() * 4) as usize];
            picture.to_argb(
                livekit::webrtc::video_frame::VideoFormatType::ABGR,
                &mut pixels,
                picture.width() * 4,
                picture.width() as i32,
                picture.height() as i32,
            );
            let mut seen = seen.lock();
            seen.0 += 1;
            seen.1 = (picture.width(), picture.height());
            if let (100, Ok(path)) = (seen.0, std::env::var("RECEIVER_PICTURE")) {
                std::fs::write(path, pixels).unwrap();
            }
        });
        let status = Arc::new(Mutex::new(Status::default()));
        let (stop, stopped) = oneshot::channel();
        let call = tokio::spawn(run(
            field("url"),
            field("token"),
            "test".into(),
            Path::parse(&std::env::var("RECEIVER_PATH").unwrap_or_else(|_| "relay".into()))
                .unwrap(),
            draw,
            status.clone(),
            stopped,
        ));
        let seconds = std::env::var("RECEIVER_SECONDS").map_or(12, |s| s.parse().unwrap());
        for _ in 0..seconds {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let (seen, now) = (*frames.lock(), status.lock().clone());
            println!("{seen:?} {}", serde_json::to_string(&now).unwrap());
        }
        stop.send(()).unwrap();
        call.await.unwrap();
        assert!(!status.lock().active);
        let seen = *frames.lock();
        assert!(seen.0 > 150, "{seen:?}");
    }

    #[test]
    fn the_workbench_knows_the_names() {
        let json = serde_json::to_value(Stats::default()).unwrap();
        for name in [
            "decodeMs",
            "jitterBufferMs",
            "freezeSeconds",
            "lossRatio",
            "userAgent",
        ] {
            assert!(json.get(name).is_some(), "{name}");
        }
    }
}
