//! Lets an Android phone join: a page on the local network that opens the
//! receiver app (see `android/`) with the server and a token, or installs it.

use std::net::{Ipv4Addr, UdpSocket};
use std::path::PathBuf;

use crate::viewer::{encode, Page, WebServer};

const PAGE: &str = include_str!("../assets/phone.html");
const APK: &str = "/av2-receiver.apk";

/// The page's server. Dropping it stops the server.
pub struct PhoneServer(WebServer);

impl PhoneServer {
    /// Unlike the browser viewer's, it answers the whole local network.
    pub fn start() -> std::io::Result<Self> {
        WebServer::start(Ipv4Addr::UNSPECIFIED, "phone-http", |path| match path {
            "/" | "/index.html" => Some(Page::html(PAGE)),
            APK => std::fs::read(apk()).ok().map(|body| Page {
                kind: "application/vnd.android.package-archive",
                body: body.into(),
            }),
            _ => None,
        })
        .map(Self)
    }

    /// What the phone opens. The token is after the `#`, so it is not sent to
    /// this server.
    pub fn link(
        &self,
        address: &str,
        livekit_url: &str,
        token: &str,
        path: crate::av2::Path,
    ) -> String {
        format!(
            "http://{address}:{}/#url={}&token={}&path={}",
            self.0.port(),
            encode(livekit_url),
            encode(token),
            match path {
                crate::av2::Path::Relay => "relay",
                crate::av2::Path::Routed => "routed",
            }
        )
    }
}

/// The app built by `mobile/android/build.sh` (or legacy `android/build.sh`).
fn apk() -> PathBuf {
    if let Some(p) = std::env::var_os("WB_ANDROID_APK") {
        return PathBuf::from(p);
    }
    let modern = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mobile/android/app/build/outputs/apk/debug/app-debug.apk"
    ));
    if modern.is_file() {
        return modern;
    }
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../android/app/build/outputs/apk/debug/app-debug.apk"
    ))
}

pub fn apk_is_built() -> bool {
    apk().is_file()
}

/// This computer's address on the network, as far as the default route tells.
/// Nothing is sent.
pub fn local_address() -> Option<String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

/// A QR code, row by row.
pub struct Code {
    pub width: usize,
    pub dark: Vec<bool>,
}

impl Code {
    pub fn new(text: &str) -> Option<Self> {
        let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L).ok()?;
        Some(Self {
            width: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|c| c == qrcode::Color::Dark)
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn serves_the_page_and_nothing_else() {
        let server = PhoneServer::start().unwrap();
        let get = |path: &str| {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", server.0.port())).unwrap();
            // In one write: the server reads once, and resets the connection if more arrives.
            s.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
                .unwrap();
            let mut out = Vec::new();
            s.read_to_end(&mut out).unwrap();
            String::from_utf8_lossy(&out).into_owned()
        };
        assert!(get("/").contains("Open in the AV2 app"));
        assert!(get("/publish").starts_with("HTTP/1.1 404"));
        assert!(get("/../Cargo.toml").starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn invitation_preserves_the_video_path() {
        let server = PhoneServer::start().unwrap();
        for (path, name) in [
            (crate::av2::Path::Relay, "relay"),
            (crate::av2::Path::Routed, "routed"),
        ] {
            let link = server.link("192.168.1.2", "ws://192.168.1.2:17980", "test-token", path);
            assert!(link.ends_with(&format!("&path={name}")));
            assert!(!link.split('#').next().unwrap().contains("test-token"));
        }
    }

    #[test]
    fn a_link_with_a_token_fits_in_a_code() {
        let link = format!("http://192.168.1.2:50000/#url=ws&token={}", "a".repeat(600));
        let code = Code::new(&link).unwrap();
        assert_eq!(code.dark.len(), code.width * code.width);
    }
}
