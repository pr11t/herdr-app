//! A VNC pane: a remote desktop (a VM's browser, say) drawn by GPUI like any
//! other pane, so popups, focus, keys and drags work as everywhere else.
//!
//! It is saved as an ordinary mod block, so a Herdr without this pane still
//! reads the layout. Open one with `tab.new` or `pane.split` and
//! `{"mod": "vnc", "props": {...}}`, the props saying where the server is:
//!
//! - `{"machine": "agents", "port": 5912}`: a server on that machine's
//!   loopback, through a port forward over the machine's own ssh target
//!   (`hc machine ls`) that herdr-core runs as a terminal for the pane;
//! - `{"port": 5912}`: on this computer's loopback;
//! - `{"addr": "host:port"}`: any address, directly.
//!
//! Scope: RFB 3.8 with no authentication (servers listen on loopback), Raw and
//! CopyRect pixels, the server resizing to the pane (ExtendedDesktopSize),
//! keys as X keysyms with Cmd sent as Control (a Linux browser's shortcuts,
//! Mac style).

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use gpui::{
    canvas, div, point, px, size, App, Bounds, Context, Corners, FocusHandle, IntoElement, KeyDownEvent, KeyUpEvent,
    Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, RenderImage, ScrollDelta, ScrollEvent, Styled, Window, InteractiveElement,
};

/// The mod name a VNC pane is saved under.
pub const MOD: &str = "vnc";

/// The remote screen, as the reader thread keeps it.
#[derive(Default)]
struct Screen {
    width: u32,
    height: u32,
    /// BGRA, opaque: what GPUI's images take.
    bgra: Vec<u8>,
    /// Changed since the view last made an image of it.
    dirty: bool,
    status: Status,
    /// The server's screen, for asking it to resize (ExtendedDesktopSize).
    screen: Option<(u32, u32)>,
}

#[derive(Default, Clone, PartialEq)]
enum Status {
    #[default]
    Connecting,
    Connected,
    Failed(String),
}

impl Screen {
    fn resize(&mut self, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        self.bgra = vec![0; (w * h * 4) as usize];
        for px in self.bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        self.dirty = true;
    }
}

/// Where a pane's server is, from its props.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// Directly: `host:port`.
    Addr(String),
    /// On a machine's loopback, through its ssh target.
    Machine(String, u16),
}

impl Target {
    fn from_props(props: &serde_json::Value) -> Result<Target, String> {
        let port = props.get("port").and_then(|v| v.as_u64()).and_then(|p| u16::try_from(p).ok());
        let machine = props.get("machine").and_then(|v| v.as_str()).filter(|m| !m.is_empty());
        if let Some(addr) = props.get("addr").and_then(|v| v.as_str()) {
            return Ok(Target::Addr(addr.to_owned()));
        }
        match (machine, port) {
            (Some(m), Some(p)) => Ok(Target::Machine(m.to_owned(), p)),
            (None, Some(p)) => Ok(Target::Addr(format!("127.0.0.1:{p}"))),
            _ => Err("a VNC pane needs props {\"machine\", \"port\"}, {\"port\"} or {\"addr\"}".into()),
        }
    }

    fn describe(&self) -> String {
        match self {
            Target::Addr(a) => a.clone(),
            Target::Machine(m, p) => format!("{m}:{p}"),
        }
    }
}

/// What carries the bytes; closing it ends the reader thread.
enum Link {
    Tcp(TcpStream),
    /// A loopback socket to a port forward that herdr-core runs as a
    /// terminal (its address), ended with the pane.
    Forward(TcpStream, String),
}

type Halves = (Box<dyn Read + Send>, Box<dyn Write + Send>, Link);

fn core() -> std::process::Command {
    crate::spawn::command(crate::core_bin::path())
}

/// Connects: directly, or through a port forward to the machine's loopback.
fn open(target: &Target) -> io::Result<Halves> {
    match target {
        Target::Addr(addr) => {
            let sock = TcpStream::connect(addr)?;
            sock.set_nodelay(true)?;
            Ok((Box::new(sock.try_clone()?), Box::new(sock.try_clone()?), Link::Tcp(sock)))
        }
        Target::Machine(machine, port) => {
            let (sock, terminal) = forward(machine, *port)?;
            sock.set_nodelay(true)?;
            Ok((Box::new(sock.try_clone()?), Box::new(sock.try_clone()?), Link::Forward(sock, terminal)))
        }
    }
}

/// `ssh -N -L` from a free port here to `port` on the machine's loopback,
/// over its ssh target (the command herdr-core reaches it with), then a
/// socket to it. herdr-core runs the ssh, not this app: macOS's Local
/// Network privacy can keep an app's children off the LAN (an ad-hoc signed
/// build loses its permission on each rebuild), while loopback and the
/// core's own processes are free.
fn forward(machine: &str, port: u16) -> io::Result<(TcpStream, String)> {
    let out = core().args(["machine", "ls", "--json"]).output()?;
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(io::Error::other)?;
    let target = list
        .get("machines")
        .and_then(|m| m.as_array())
        .and_then(|ms| ms.iter().find(|m| m.get("name").and_then(|n| n.as_str()) == Some(machine)))
        .and_then(|m| m.get("target").and_then(|t| t.as_str()))
        .ok_or_else(|| io::Error::other(format!("no machine {machine} (hc machine ls)")))?;
    let Some(rest) = target.strip_prefix("ssh ") else {
        return fail(format!("machine {machine} isn't reached over ssh ({target})"));
    };
    // A free port: the system's pick, released for ssh to take.
    let local = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    // The target is a shell command line; options go right after `ssh`.
    let line = format!(
        "exec ssh -N -o BatchMode=yes -o ExitOnForwardFailure=yes \
         -L 127.0.0.1:{local}:127.0.0.1:{port} {rest}"
    );
    let out = core()
        .args(["run", "--bg", "--json", "--no-parent", "--no-notify", "--rm"])
        .args(["--label", &format!("herdr.vnc={machine}:{port}")])
        .args(["--", "/bin/sh", "-c", &line])
        .stdin(Stdio::null())
        .output()?;
    let started: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        io::Error::other(format!("herdr-core didn't start the forward: {}", String::from_utf8_lossy(&out.stderr).trim()))
    })?;
    let Some(terminal) = started.get("address").and_then(|a| a.as_str()).map(str::to_owned) else {
        return fail(format!("herdr-core didn't start the forward: {started}"));
    };
    // Until ssh listens: its login takes a moment; a failed one ends it.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], local));
    for _ in 0..100 {
        if let Ok(sock) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(200)) {
            return Ok((sock, terminal));
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    end_forward(terminal.clone());
    fail(format!("the forward to {machine} didn't come up (herdr-core terminal {terminal}: ssh {rest})"))
}

/// Ends a forward's terminal, off the caller's thread (it may be the UI's).
fn end_forward(terminal: String) {
    let _ = std::thread::Builder::new().name("vnc forward end".into()).spawn(move || {
        let _ = core().args(["kill", &terminal]).stdin(Stdio::null()).output();
    });
}

/// One connection: a reader thread that keeps `Screen` current, and the
/// link's write half for input.
struct Conn {
    screen: Arc<Mutex<Screen>>,
    out: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    link: Arc<Mutex<Option<Link>>>,
}

impl Conn {
    fn start(target: Result<Target, String>, wake: async_channel::Sender<()>) -> Conn {
        let screen = Arc::new(Mutex::new(Screen::default()));
        let out = Arc::new(Mutex::new(None));
        let link = Arc::new(Mutex::new(None));
        let target = match target {
            Ok(t) => t,
            Err(e) => {
                screen.lock().unwrap().status = Status::Failed(e);
                return Conn { screen, out, link };
            }
        };
        let (s, o, l) = (screen.clone(), out.clone(), link.clone());
        std::thread::Builder::new()
            .name(format!("vnc {}", target.describe()))
            .spawn(move || {
                if let Err(e) = run(&target, &s, &o, &l, &wake) {
                    s.lock().unwrap().status = Status::Failed(format!("{}: {e}", target.describe()));
                    let _ = wake.try_send(());
                }
            })
            .expect("vnc thread");
        Conn { screen, out, link }
    }

    fn send(&self, msg: &[u8]) {
        if let Some(s) = self.out.lock().unwrap().as_mut() {
            let _ = s.write_all(msg).and_then(|_| s.flush());
        }
    }

    fn key(&self, down: bool, keysym: u32) {
        let mut m = vec![4, down as u8, 0, 0];
        m.extend_from_slice(&keysym.to_be_bytes());
        self.send(&m);
    }

    fn pointer(&self, mask: u8, x: u16, y: u16) {
        let mut m = vec![5, mask];
        m.extend_from_slice(&x.to_be_bytes());
        m.extend_from_slice(&y.to_be_bytes());
        self.send(&m);
    }

    /// Ask the server to make its screen `w`×`h` (ExtendedDesktopSize).
    /// False until the server has said which screen it has (its first
    /// ExtendedDesktopSize), so the caller asks again then.
    fn resize(&self, w: u16, h: u16) -> bool {
        let Some((id, flags)) = self.screen.lock().unwrap().screen else { return false };
        let mut m = vec![251, 0];
        m.extend_from_slice(&w.to_be_bytes());
        m.extend_from_slice(&h.to_be_bytes());
        m.extend_from_slice(&[1, 0]);
        m.extend_from_slice(&id.to_be_bytes());
        m.extend_from_slice(&0u16.to_be_bytes());
        m.extend_from_slice(&0u16.to_be_bytes());
        m.extend_from_slice(&w.to_be_bytes());
        m.extend_from_slice(&h.to_be_bytes());
        m.extend_from_slice(&flags.to_be_bytes());
        self.send(&m);
        true
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // Ends the reader thread: its link closes under it.
        self.out.lock().unwrap().take();
        match self.link.lock().unwrap().take() {
            Some(Link::Tcp(s)) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Some(Link::Forward(s, terminal)) => {
                let _ = s.shutdown(Shutdown::Both);
                end_forward(terminal);
            }
            None => {}
        }
    }
}

/// The connection's writer, shared with input from the UI.
struct Shared<'a>(&'a Mutex<Option<Box<dyn Write + Send>>>);

impl Write for Shared<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.write(buf),
            None => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        }
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.write_all(buf).and_then(|_| w.flush()),
            None => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn u8_(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
fn u16_(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
fn u32_(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
fn skip(r: &mut impl Read, n: usize) -> io::Result<()> {
    io::copy(&mut r.take(n as u64), &mut io::sink()).map(|_| ())
}
fn fail<T>(msg: impl Into<String>) -> io::Result<T> {
    Err(io::Error::other(msg.into()))
}

/// The RFB session: handshake, then framebuffer updates until the socket closes.
fn run(
    target: &Target,
    screen: &Mutex<Screen>,
    out: &Mutex<Option<Box<dyn Write + Send>>>,
    link: &Mutex<Option<Link>>,
    wake: &async_channel::Sender<()>,
) -> io::Result<()> {
    let (reader, writer, l) = open(target)?;
    *link.lock().unwrap() = Some(l);
    *out.lock().unwrap() = Some(writer);
    let mut r = BufReader::with_capacity(1 << 20, reader);
    // Writes share the input's writer, so they never interleave.
    let mut w = Shared(out);

    // Version.
    let mut v = [0; 12];
    r.read_exact(&mut v)?;
    if !v.starts_with(b"RFB 003.") {
        return fail("not a VNC server");
    }
    w.write_all(b"RFB 003.008\n")?;
    // Security: "None" only (prototype); the server must offer it.
    let n = u8_(&mut r)?;
    if n == 0 {
        let len = u32_(&mut r)? as usize;
        let mut why = vec![0; len];
        r.read_exact(&mut why)?;
        return fail(String::from_utf8_lossy(&why).into_owned());
    }
    let mut types = vec![0; n as usize];
    r.read_exact(&mut types)?;
    if !types.contains(&1) {
        return fail(format!("the server wants a password (security types {types:?}); this prototype only speaks \"None\""));
    }
    w.write_all(&[1])?;
    if u32_(&mut r)? != 0 {
        return fail("the server refused the connection");
    }
    // ClientInit (shared), ServerInit.
    w.write_all(&[1])?;
    let (fw, fh) = (u16_(&mut r)?, u16_(&mut r)?);
    skip(&mut r, 16)?; // its pixel format; we set ours
    let len = u32_(&mut r)? as usize;
    skip(&mut r, len)?; // desktop name
    screen.lock().unwrap().resize(fw as u32, fh as u32);

    // Pixels as little-endian 0x00RRGGBB: B, G, R, X in memory, like BGRA.
    let mut pf = vec![0, 0, 0, 0, 32, 24, 0, 1];
    pf.extend_from_slice(&255u16.to_be_bytes());
    pf.extend_from_slice(&255u16.to_be_bytes());
    pf.extend_from_slice(&255u16.to_be_bytes());
    pf.extend_from_slice(&[16, 8, 0, 0, 0, 0]);
    w.write_all(&pf)?;
    // CopyRect, Raw; pseudo: DesktopSize, ExtendedDesktopSize, Cursor (so the
    // server doesn't draw its pointer into the picture).
    let encodings: [i32; 5] = [1, 0, -223, -308, -239];
    let mut m = vec![2, 0];
    m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    w.write_all(&m)?;

    let request = |w: &mut Shared, incremental: bool, screen: &Mutex<Screen>| -> io::Result<()> {
        let (fw, fh) = {
            let s = screen.lock().unwrap();
            (s.width as u16, s.height as u16)
        };
        let mut m = vec![3, incremental as u8, 0, 0, 0, 0];
        m.extend_from_slice(&fw.to_be_bytes());
        m.extend_from_slice(&fh.to_be_bytes());
        w.write_all(&m)
    };
    request(&mut w, false, screen)?;
    screen.lock().unwrap().status = Status::Connected;
    let _ = wake.try_send(());

    let mut row = Vec::new();
    loop {
        match u8_(&mut r)? {
            0 => {
                skip(&mut r, 1)?;
                let rects = u16_(&mut r)?;
                let mut full = false;
                for _ in 0..rects {
                    let (x, y, rw, rh) = (u16_(&mut r)? as u32, u16_(&mut r)? as u32, u16_(&mut r)? as u32, u16_(&mut r)? as u32);
                    let enc = u32_(&mut r)? as i32;
                    match enc {
                        0 => {
                            // Raw: rows straight into the screen.
                            row.resize((rw * 4) as usize, 0);
                            for dy in 0..rh {
                                r.read_exact(&mut row)?;
                                let mut s = screen.lock().unwrap();
                                if x + rw > s.width || y + dy >= s.height {
                                    continue;
                                }
                                let at = (((y + dy) * s.width + x) * 4) as usize;
                                let dst = &mut s.bgra[at..at + row.len()];
                                dst.copy_from_slice(&row);
                                for px in dst.chunks_exact_mut(4) {
                                    px[3] = 255;
                                }
                            }
                        }
                        1 => {
                            // CopyRect: from elsewhere on the screen.
                            let (sx, sy) = (u16_(&mut r)? as u32, u16_(&mut r)? as u32);
                            let mut s = screen.lock().unwrap();
                            let sw = s.width;
                            if sx + rw <= sw && x + rw <= sw && sy + rh <= s.height && y + rh <= s.height {
                                let src: Vec<u8> = (0..rh)
                                    .flat_map(|dy| {
                                        let at = (((sy + dy) * sw + sx) * 4) as usize;
                                        s.bgra[at..at + (rw * 4) as usize].to_vec()
                                    })
                                    .collect();
                                for dy in 0..rh {
                                    let at = (((y + dy) * sw + x) * 4) as usize;
                                    let from = (dy * rw * 4) as usize;
                                    s.bgra[at..at + (rw * 4) as usize].copy_from_slice(&src[from..from + (rw * 4) as usize]);
                                }
                            }
                        }
                        -223 => {
                            screen.lock().unwrap().resize(rw, rh);
                            full = true;
                        }
                        -308 => {
                            let screens = u8_(&mut r)?;
                            skip(&mut r, 3)?;
                            let mut first = None;
                            for _ in 0..screens {
                                let id = u32_(&mut r)?;
                                skip(&mut r, 8)?;
                                let flags = u32_(&mut r)?;
                                first.get_or_insert((id, flags));
                            }
                            let mut s = screen.lock().unwrap();
                            s.screen = first.or(s.screen);
                            if (rw, rh) != (s.width, s.height) && rw > 0 && rh > 0 {
                                s.resize(rw, rh);
                                full = true;
                            }
                        }
                        -239 => {
                            // Cursor shape: not drawn yet (the pane shows the Mac's pointer).
                            skip(&mut r, (rw * rh * 4 + rw.div_ceil(8) * rh) as usize)?;
                        }
                        other => return fail(format!("unexpected encoding {other}")),
                    }
                }
                screen.lock().unwrap().dirty = true;
                let _ = wake.try_send(());
                request(&mut w, !full, screen)?;
            }
            1 => {
                // Colour map: not used with true colour; skip it.
                skip(&mut r, 3)?;
                let n = u16_(&mut r)? as usize;
                skip(&mut r, n * 6)?;
            }
            2 => {} // bell
            3 => {
                // Server clipboard: not wired up yet.
                skip(&mut r, 3)?;
                let len = u32_(&mut r)? as usize;
                skip(&mut r, len)?;
            }
            other => return fail(format!("unexpected server message {other}")),
        }
    }
}

/// Where the picture was last painted: its rect and how many screen pixels
/// one logical pixel is.
#[derive(Clone, Copy, Default)]
struct Placed {
    origin: Point<Pixels>,
    scale: f32,
    pane: Option<Bounds<Pixels>>,
}

pub struct VncView {
    conn: Conn,
    pub focus: FocusHandle,
    image: Option<Arc<RenderImage>>,
    placed: Arc<Mutex<Placed>>,
    buttons: u8,
    /// Modifier keysyms held down on the server.
    held_mods: Vec<u32>,
    /// Keysyms sent down, by GPUI key name, for their key-up.
    held_keys: HashMap<String, u32>,
    /// Scroll not yet sent as wheel clicks.
    scroll: Point<f32>,
    /// The size last asked of the server.
    asked: Option<(u16, u16)>,
    _wake: gpui::Task<()>,
}

impl VncView {
    pub fn new(props: &serde_json::Value, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::bounded::<()>(1);
        let conn = Conn::start(Target::from_props(props), tx);
        let wake = cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        VncView {
            conn,
            focus: cx.focus_handle(),
            image: None,
            placed: Arc::default(),
            buttons: 0,
            held_mods: Vec::new(),
            held_keys: HashMap::new(),
            scroll: point(0., 0.),
            asked: None,
            _wake: wake,
        }
    }

    /// A new image when the screen changed; the old one leaves the GPU atlas.
    fn refresh(&mut self, window: &mut Window, cx: &mut App) {
        let mut s = self.conn.screen.lock().unwrap();
        if !s.dirty || s.width == 0 {
            return;
        }
        s.dirty = false;
        let Some(buf) = image::RgbaImage::from_raw(s.width, s.height, s.bgra.clone()) else { return };
        drop(s);
        let new = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buf)]));
        if let Some(old) = self.image.replace(new) {
            cx.drop_image(old, Some(window));
        }
    }

    /// A pane position as a screen pixel.
    fn at(&self, p: Point<Pixels>) -> (u16, u16) {
        let pl = *self.placed.lock().unwrap();
        let s = self.conn.screen.lock().unwrap();
        let scale = if pl.scale > 0. { pl.scale } else { 1. };
        let x = (f32::from(p.x - pl.origin.x) / scale).clamp(0., s.width.saturating_sub(1) as f32);
        let y = (f32::from(p.y - pl.origin.y) / scale).clamp(0., s.height.saturating_sub(1) as f32);
        (x as u16, y as u16)
    }

    fn bit(b: MouseButton) -> u8 {
        match b {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 4,
            _ => 0,
        }
    }

    /// Bring the server's modifier keys in line with ours (Cmd counts as Control).
    fn mods(&mut self, m: &Modifiers) {
        let want: Vec<u32> = [
            (m.control || m.platform, 0xffe3), // Control_L
            (m.shift, 0xffe1),                 // Shift_L
            (m.alt, 0xffe9),                   // Alt_L
        ]
        .into_iter()
        .filter_map(|(on, k)| on.then_some(k))
        .collect();
        for k in self.held_mods.clone() {
            if !want.contains(&k) {
                self.conn.key(false, k);
            }
        }
        for &k in &want {
            if !self.held_mods.contains(&k) {
                self.conn.key(true, k);
            }
        }
        self.held_mods = want;
    }
}

/// GPUI's key to an X keysym.
fn keysym(key: &str, key_char: Option<&str>, m: &Modifiers) -> Option<u32> {
    let named = match key {
        "enter" => 0xff0d,
        "backspace" => 0xff08,
        "tab" => 0xff09,
        "escape" => 0xff1b,
        "delete" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "space" => 0x20,
        k if k.starts_with('f') && k.len() > 1 && k[1..].chars().all(|c| c.is_ascii_digit()) => {
            0xffbe + k[1..].parse::<u32>().ok()?.checked_sub(1)?
        }
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    // The typed character when there is one (shift applied), else the key's.
    let text = key_char.filter(|c| !m.control && !m.platform && c.chars().count() == 1).unwrap_or(key);
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let cp = c as u32;
    Some(if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) { cp } else { 0x0100_0000 | cp })
}

impl Render for VncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(window, cx);
        let status = self.conn.screen.lock().unwrap().status.clone();
        let (fw, fh) = {
            let s = self.conn.screen.lock().unwrap();
            (s.width as f32, s.height as f32)
        };
        let image = self.image.clone();
        let placed = self.placed.clone();
        // Fit the server to the pane: ask once the pane's size settles on a new value.
        if let Some(pane) = placed.lock().unwrap().pane {
            let want = (f32::from(pane.size.width).floor() as u16, f32::from(pane.size.height).floor() as u16);
            if status == Status::Connected
                && want.0 > 0
                && want.1 > 0
                && self.asked != Some(want)
                && self.conn.resize(want.0, want.1)
            {
                self.asked = Some(want);
            }
        }
        let note = match &status {
            Status::Connecting => Some("Connecting…".to_owned()),
            Status::Failed(e) => Some(e.clone()),
            Status::Connected => None,
        };
        div()
            .id("vnc")
            .size_full()
            .relative()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, _| {
                let (x, y) = this.at(ev.position);
                this.conn.pointer(this.buttons, x, y);
            }))
            .on_scroll(cx.listener(Self::wheel))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, _| this.mods(&ev.modifiers)))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let k = &ev.keystroke;
                this.mods(&k.modifiers);
                if let Some(sym) = keysym(&k.key, k.key_char.as_deref(), &k.modifiers) {
                    this.held_keys.insert(k.key.clone(), sym);
                    this.conn.key(true, sym);
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _, _| {
                if let Some(sym) = this.held_keys.remove(&ev.keystroke.key) {
                    this.conn.key(false, sym);
                }
            }))
            .child(
                canvas(
                    move |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let mut pl = placed.lock().unwrap();
                        pl.pane = Some(bounds);
                        let Some(img) = image else { return };
                        if fw <= 0. || fh <= 0. {
                            return;
                        }
                        // Contain: the whole screen, centred, never cropped.
                        let scale = (f32::from(bounds.size.width) / fw).min(f32::from(bounds.size.height) / fh);
                        let (w, h) = (fw * scale, fh * scale);
                        let origin = bounds.origin
                            + point((bounds.size.width - px(w)) / 2., (bounds.size.height - px(h)) / 2.);
                        pl.origin = origin;
                        pl.scale = scale;
                        let rect = Bounds::new(origin, size(px(w), px(h)));
                        let _ = window.paint_image(rect, rect, Corners::default(), img, 0, false);
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(note.map(|n| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .text_color(gpui::white())
                    .child(n)
            }))
    }
}

impl VncView {
    fn down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.buttons |= Self::bit(ev.button);
        let (x, y) = self.at(ev.position);
        self.conn.pointer(self.buttons, x, y);
    }

    fn up(&mut self, ev: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.buttons &= !Self::bit(ev.button);
        let (x, y) = self.at(ev.position);
        self.conn.pointer(self.buttons, x, y);
    }

    /// Wheel clicks (buttons 4–7), one per line or per 40 pixels of scrolling.
    fn wheel(&mut self, ev: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        let d = match ev.delta {
            ScrollDelta::Lines(l) => point(l.x, l.y),
            ScrollDelta::Pixels(p) => point(f32::from(p.x) / 40., f32::from(p.y) / 40.),
        };
        self.scroll = point(self.scroll.x + d.x, self.scroll.y + d.y);
        let (x, y) = self.at(ev.position);
        let click = |bit: u8| {
            self.conn.pointer(self.buttons | bit, x, y);
            self.conn.pointer(self.buttons, x, y);
        };
        while self.scroll.y >= 1. {
            click(8);
            self.scroll.y -= 1.;
        }
        while self.scroll.y <= -1. {
            click(16);
            self.scroll.y += 1.;
        }
        while self.scroll.x >= 1. {
            click(32);
            self.scroll.x -= 1.;
        }
        while self.scroll.x <= -1. {
            click(64);
            self.scroll.x += 1.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{keysym, Target};
    use gpui::Modifiers;
    use serde_json::json;

    #[test]
    fn props_say_where_the_server_is() {
        assert_eq!(Target::from_props(&json!({"machine": "agents", "port": 5912})), Ok(Target::Machine("agents".into(), 5912)));
        assert_eq!(Target::from_props(&json!({"port": 5912})), Ok(Target::Addr("127.0.0.1:5912".into())));
        assert_eq!(Target::from_props(&json!({"machine": "", "port": 5912})), Ok(Target::Addr("127.0.0.1:5912".into())));
        assert_eq!(Target::from_props(&json!({"addr": "10.0.0.2:5900"})), Ok(Target::Addr("10.0.0.2:5900".into())));
        assert!(Target::from_props(&json!({})).is_err());
    }

    #[test]
    fn keys_become_x_keysyms() {
        let none = Modifiers::default();
        assert_eq!(keysym("a", Some("a"), &none), Some(0x61));
        assert_eq!(keysym("a", Some("A"), &Modifiers { shift: true, ..none }), Some(0x41));
        assert_eq!(keysym("c", None, &Modifiers { platform: true, ..none }), Some(0x63));
        assert_eq!(keysym("enter", None, &none), Some(0xff0d));
        assert_eq!(keysym("f5", None, &none), Some(0xffc2));
        assert_eq!(keysym("ä", Some("ä"), &none), Some(0xe4));
        assert_eq!(keysym("€", Some("€"), &none), Some(0x0100_20ac));
    }
}

#[cfg(test)] mod rfb_tests;
