//! A tiny local web server for the browser viewer page.
//!
//! The page is static. The LiveKit URL and the access token travel in the URL
//! fragment (after `#`), which browsers never send to a server.

use std::borrow::Cow;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PAGE: &str = include_str!("../assets/viewer.html");
const PUBLISHER_PAGE: &str = include_str!("../assets/publisher.html");

/// What a web server answers for one path.
pub struct Page {
    pub kind: &'static str,
    pub body: Cow<'static, [u8]>,
}

impl Page {
    pub fn html(text: &'static str) -> Self {
        Self {
            kind: "text/html; charset=utf-8",
            body: text.as_bytes().into(),
        }
    }
}

/// A small web server on a free port. Dropping it stops it.
pub struct WebServer {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WebServer {
    pub fn start(
        address: Ipv4Addr,
        name: &str,
        route: impl Fn(&str) -> Option<Page> + Send + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((address, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while !flag.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => answer(stream, &route),
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            })?;
        Ok(Self {
            port,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn answer(mut stream: TcpStream, route: &impl Fn(&str) -> Option<Page>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]);
    let target = request.split_whitespace().nth(1).unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");
    let _ = match route(path) {
        Some(page) => stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    page.kind,
                    page.body.len()
                )
                .as_bytes(),
            )
            .and_then(|()| stream.write_all(&page.body)),
        None => stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ),
    };
}

/// The browser viewer's server, for this computer only.
pub struct ViewerServer(WebServer);

impl ViewerServer {
    pub fn start() -> std::io::Result<Self> {
        WebServer::start(Ipv4Addr::LOCALHOST, "viewer-http", |path| match path {
            "/" | "/index.html" => Some(Page::html(PAGE)),
            "/publish" => Some(Page::html(PUBLISHER_PAGE)),
            _ => None,
        })
        .map(Self)
    }

    pub fn port(&self) -> u16 {
        self.0.port()
    }

    /// The link a browser opens to join a room as a viewer.
    /// `e2ee`: the shared passphrase, carried in the fragment so the server
    /// never sees it.
    pub fn link(
        &self,
        livekit_url: &str,
        token: &str,
        adaptive: bool,
        e2ee: Option<&str>,
    ) -> String {
        let mut l = link(self.port(), livekit_url, token);
        if adaptive {
            l.push_str("&adaptive=1");
        }
        if let Some(key) = e2ee {
            l.push_str("&e2ee=");
            l.push_str(&encode(key));
        }
        l
    }
}

pub fn link(port: u16, livekit_url: &str, token: &str) -> String {
    format!(
        "http://127.0.0.1:{port}/#url={}&token={}",
        encode(livekit_url),
        encode(token)
    )
}

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Open a URL in the default browser, or in a named one where the OS allows it.
pub fn open_url(url: &str, browser: Option<&str>) -> std::io::Result<()> {
    launch(url, browser).status().and_then(ok_status)
}

#[cfg(target_os = "macos")]
fn launch(url: &str, browser: Option<&str>) -> std::process::Command {
    let mut cmd = std::process::Command::new("open");
    if let Some(app) = browser {
        cmd.args(["-a", app]);
    }
    cmd.arg(url);
    cmd
}

#[cfg(target_os = "windows")]
fn launch(url: &str, browser: Option<&str>) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    // `start` goes through cmd.exe, so the URL must be quoted: it contains `&`.
    let mut cmd = std::process::Command::new("cmd");
    cmd.args(["/C", "start", "\"\""]);
    if let Some(b) = browser {
        cmd.arg(b);
    }
    cmd.raw_arg(format!("\"{url}\""));
    cmd
}

#[cfg(all(unix, not(target_os = "macos")))]
fn launch(url: &str, browser: Option<&str>) -> std::process::Command {
    let mut cmd = std::process::Command::new(browser.unwrap_or("xdg-open"));
    cmd.arg(url);
    cmd
}

fn ok_status(s: std::process::ExitStatus) -> std::io::Result<()> {
    if s.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "browser launcher exited with {s}"
        )))
    }
}

/// Settings for the Chrome publisher page, sent in the URL fragment.
pub struct PublisherParams<'a> {
    pub codec: &'a str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub mbps: f64,
    /// "single", "simulcast" or a scalability mode such as "L3T3_KEY".
    pub layers: &'a str,
}

/// The FlexFEC field trials Chrome needs to offer and send FlexFEC-03.
pub const FLEXFEC_TRIALS: &str = "WebRTC-FlexFEC-03/Enabled/WebRTC-FlexFEC-03-Advertised/Enabled/";

impl ViewerServer {
    pub fn publisher_link(&self, livekit_url: &str, token: &str, p: &PublisherParams) -> String {
        format!(
            "http://127.0.0.1:{}/publish#url={}&token={}&codec={}&w={}&h={}&fps={}&mbps={}&layers={}",
            self.port(),
            encode(livekit_url),
            encode(token),
            encode(p.codec),
            p.width,
            p.height,
            p.fps,
            p.mbps,
            encode(p.layers)
        )
    }
}

/// The Chrome executable, if installed in the usual place.
pub fn chrome_path() -> Option<std::path::PathBuf> {
    let candidates: Vec<std::path::PathBuf> = if cfg!(target_os = "macos") {
        vec!["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into()]
    } else if cfg!(target_os = "windows") {
        ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|d| std::path::PathBuf::from(d).join("Google\\Chrome\\Application\\chrome.exe"))
            .collect()
    } else {
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
        .iter()
        .filter_map(|n| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|d| d.join(n))
                    .find(|p| p.is_file())
            })
        })
        .collect()
    };
    candidates.into_iter().find(|p| p.is_file())
}

/// Start a separate Chrome instance with the FlexFEC field trials, on its own
/// profile so the flags apply even when Chrome is already open.
pub fn launch_chrome_with_flexfec(url: &str) -> std::io::Result<()> {
    let chrome =
        chrome_path().ok_or_else(|| std::io::Error::other("Google Chrome was not found"))?;
    let profile = directories::ProjectDirs::from("io", "czoli1976", "livekit-workbench")
        .map(|d| d.data_dir().join("chrome-flexfec"))
        .unwrap_or_else(|| std::env::temp_dir().join("workbench-chrome-flexfec"));
    std::fs::create_dir_all(&profile)?;
    std::process::Command::new(chrome)
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--force-fieldtrials={FLEXFEC_TRIALS}"))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--new-window",
        ])
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// The command name for Chrome on this OS, for "Open in Chrome".
pub fn chrome_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Google Chrome"
    } else if cfg!(target_os = "windows") {
        "chrome"
    } else {
        "google-chrome"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_escapes_token() {
        let l = link(1234, "ws://127.0.0.1:7880", "a.b+c/d=");
        assert_eq!(
            l,
            "http://127.0.0.1:1234/#url=ws%3A%2F%2F127.0.0.1%3A7880&token=a.b%2Bc%2Fd%3D"
        );
    }

    #[test]
    fn serves_page_and_stops() {
        let server = ViewerServer::start().unwrap();
        let port = server.port();
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut body = String::new();
        s.read_to_string(&mut body).unwrap();
        assert!(body.starts_with("HTTP/1.1 200"));
        assert!(body.contains("Workbench for LiveKit"));
        drop(server);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}
