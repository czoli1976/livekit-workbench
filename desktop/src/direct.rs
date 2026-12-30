//! The app's side of the relay, see the `wb-relay` library.
//!
//! Between two sides on one computer, the way is a TURN server inside each app
//! that stays on 127.0.0.1 (see `impair.rs`), always over UDP. Some macOS
//! network filters shut a UDP socket at its first packet to the computer's own
//! network address, and never on 127.0.0.1. With the network impairment on, the
//! TURN servers apply it and are the only way.

use anyhow::Result;
use futures::future::BoxFuture;
use livekit::webrtc::peer_connection_factory::RtcConfiguration;
use wb_relay::{CallServer, OpenWay, Way};
pub use wb_relay::{Inbox, Notify, Publisher, Sink, Subscriber, Video};

use crate::impair::{Links, Relay};

/// How the video may travel.
#[derive(Clone)]
pub struct Ways {
    pub publisher: bool,
    /// With the network impairment on: only through a TURN server that applies
    /// it. That works for the app's own subscriber, not for other devices.
    pub impaired: Option<Links>,
}

struct Turn(Relay);

impl CallServer for Turn {
    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(self.0.close())
    }
}

impl OpenWay for Ways {
    /// Each call starts a TURN server for itself. A new one per call matters:
    /// now and then no packet passes an existing one.
    fn open(&self) -> BoxFuture<'_, Result<Way>> {
        Box::pin(async move {
            let links = self.impaired.clone().unwrap_or_default();
            match Relay::start_local(&links).await {
                Ok(turn) => {
                    let rtc = if self.impaired.is_some() {
                        turn.rtc_config(self.publisher)
                    } else {
                        turn.rtc_config_optional(self.publisher)
                    };
                    Ok((rtc, Some(Box::new(Turn(turn)) as Box<dyn CallServer>)))
                }
                Err(e) if self.impaired.is_some() => Err(e),
                Err(e) => {
                    log::warn!("TURN server for the relay: {e:#}");
                    Ok((RtcConfiguration::default(), None))
                }
            }
        })
    }
}
