//! The RFB session against a fake server on a loopback socket: the
//! handshake, framebuffer updates (Raw, CopyRect, resizes), input, a server
//! that wants a password, and the props forms. The port forward through
//! herdr-core isn't covered: it needs a real ssh.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::json;

use super::{Conn, Status, Target};

const WAIT: Duration = Duration::from_secs(5);

/// A fake server's end of one connection.
struct Server {
    sock: TcpStream,
}

impl Server {
    fn send(&mut self, bytes: &[u8]) {
        self.sock.write_all(bytes).unwrap();
    }

    fn read(&mut self, n: usize) -> Vec<u8> {
        let mut b = vec![0; n];
        self.sock.read_exact(&mut b).unwrap();
        b
    }

    /// A FramebufferUpdateRequest; says whether it was incremental and for what size.
    fn request(&mut self) -> (bool, u16, u16) {
        let m = self.read(10);
        assert_eq!(m[0], 3, "a FramebufferUpdateRequest: {m:?}");
        assert_eq!(&m[2..6], &[0, 0, 0, 0], "from the top left: {m:?}");
        (m[1] == 1, u16::from_be_bytes([m[6], m[7]]), u16::from_be_bytes([m[8], m[9]]))
    }

    /// A FramebufferUpdate with these rects (header and body each).
    fn update(&mut self, rects: &[Vec<u8>]) {
        let mut m = vec![0, 0];
        m.extend_from_slice(&(rects.len() as u16).to_be_bytes());
        for r in rects {
            m.extend_from_slice(r);
        }
        self.send(&m);
    }
}

fn rect(x: u16, y: u16, w: u16, h: u16, enc: i32, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m.extend_from_slice(&enc.to_be_bytes());
    m.extend_from_slice(body);
    m
}

/// A client on a fake server's socket, and the server's end.
fn connect() -> (Conn, Server, async_channel::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = async_channel::bounded(1);
    let conn = Conn::start(Target::from_props(&json!({ "addr": addr })), tx);
    let (sock, _) = listener.accept().unwrap();
    sock.set_read_timeout(Some(WAIT)).unwrap();
    (conn, Server { sock }, rx)
}

/// Waits until the screen's status is no longer `Connecting`.
fn settled(conn: &Conn) -> Status {
    let start = Instant::now();
    loop {
        let status = conn.screen.lock().unwrap().status.clone();
        if status != Status::Connecting || start.elapsed() > WAIT {
            return status;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the view was woken (within a while).
fn woken(rx: &async_channel::Receiver<()>) -> bool {
    let start = Instant::now();
    while start.elapsed() < WAIT {
        if rx.try_recv().is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// Why the connection failed, waiting for it to.
fn failed(conn: &Conn) -> String {
    let start = Instant::now();
    loop {
        if let Status::Failed(why) = conn.screen.lock().unwrap().status.clone() {
            return why;
        }
        assert!(start.elapsed() < WAIT, "the connection should have failed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The server's half of the handshake, up to the first update request, for
/// a `w`×`h` screen.
fn handshake(s: &mut Server, w: u16, h: u16) {
    s.send(b"RFB 003.008\n");
    assert_eq!(s.read(12), b"RFB 003.008\n", "the client speaks 3.8");
    s.send(&[2, 2, 1]); // VNC auth or None
    assert_eq!(s.read(1), [1], "the client picks None");
    s.send(&0u32.to_be_bytes()); // SecurityResult: OK
    assert_eq!(s.read(1), [1], "ClientInit: shared");
    let mut init = Vec::new();
    init.extend_from_slice(&w.to_be_bytes());
    init.extend_from_slice(&h.to_be_bytes());
    init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    init.extend_from_slice(&4u32.to_be_bytes());
    init.extend_from_slice(b"test");
    s.send(&init);

    let pf = s.read(20);
    assert_eq!(pf[0], 0, "SetPixelFormat");
    // 32 bpp, depth 24, little-endian, true colour, 255 max, red at 16, green 8, blue 0.
    assert_eq!(&pf[4..], &[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    let enc = s.read(4);
    assert_eq!(enc[0], 2, "SetEncodings");
    let n = u16::from_be_bytes([enc[2], enc[3]]) as usize;
    let list: Vec<i32> =
        s.read(n * 4).chunks_exact(4).map(|c| i32::from_be_bytes([c[0], c[1], c[2], c[3]])).collect();
    for e in [0, 1, -223, -308, -239] {
        assert!(list.contains(&e), "encoding {e} offered: {list:?}");
    }
    assert_eq!(s.request(), (false, w, h), "a full first request for the whole screen");
}

/// One pixel as the client asked for it: little-endian 0x00RRGGBB.
fn px(r: u8, g: u8, b: u8) -> [u8; 4] {
    [b, g, r, 0]
}

/// The screen's pixel at (x, y), BGRA.
fn at(conn: &Conn, x: u32, y: u32) -> [u8; 4] {
    let s = conn.screen.lock().unwrap();
    let i = ((y * s.width + x) * 4) as usize;
    s.bgra[i..i + 4].try_into().unwrap()
}

#[test]
fn handshake_connects_and_sizes_the_screen() {
    let (conn, mut s, rx) = connect();
    handshake(&mut s, 4, 2);
    assert!(settled(&conn) == Status::Connected);
    assert!(woken(&rx), "the view is woken");
    let screen = conn.screen.lock().unwrap();
    assert_eq!((screen.width, screen.height), (4, 2));
    assert!(screen.bgra.chunks_exact(4).all(|p| p == [0, 0, 0, 255]), "black and opaque");
}

#[test]
fn raw_and_copyrect_draw_the_screen() {
    let (conn, mut s, _rx) = connect();
    handshake(&mut s, 4, 2);

    // Raw: two pixels at (1, 0).
    let body: Vec<u8> = [px(255, 0, 0), px(0, 128, 255)].concat();
    s.update(&[rect(1, 0, 2, 1, 0, &body)]);
    assert_eq!(s.request(), (true, 4, 2), "then incremental requests");
    assert_eq!(at(&conn, 0, 0), [0, 0, 0, 255], "untouched");
    assert_eq!(at(&conn, 1, 0), [0, 0, 255, 255], "red, as BGRA, opaque");
    assert_eq!(at(&conn, 2, 0), [255, 128, 0, 255]);
    assert!(conn.screen.lock().unwrap().dirty, "marked for a new image");

    // CopyRect: those two pixels to (2, 1).
    s.update(&[rect(2, 1, 2, 1, 1, &[0, 1, 0, 0])]);
    assert_eq!(s.request(), (true, 4, 2));
    assert_eq!(at(&conn, 2, 1), [0, 0, 255, 255]);
    assert_eq!(at(&conn, 3, 1), [255, 128, 0, 255]);
    assert_eq!(at(&conn, 1, 0), [0, 0, 255, 255], "the source stays");

    // Out of bounds: read past, not drawn; the session goes on.
    s.update(&[rect(3, 0, 2, 1, 0, &[px(9, 9, 9), px(9, 9, 9)].concat()), rect(0, 0, 4, 1, 1, &[0, 1, 0, 1])]);
    assert_eq!(s.request(), (true, 4, 2));
    assert_eq!(at(&conn, 3, 0), [0, 0, 0, 255]);
    assert_eq!(at(&conn, 0, 0), [0, 0, 0, 255]);

    // Messages between updates: a colour map, a bell, a clipboard.
    s.send(&[1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    s.send(&[2]);
    s.send(&[3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']);
    s.update(&[rect(0, 1, 1, 1, 0, &px(0, 255, 0))]);
    assert_eq!(s.request(), (true, 4, 2));
    assert_eq!(at(&conn, 0, 1), [0, 255, 0, 255]);
    assert!(settled(&conn) == Status::Connected);
}

#[test]
fn the_server_resizes_to_the_pane() {
    let (conn, mut s, _rx) = connect();
    handshake(&mut s, 4, 2);
    assert!(settled(&conn) == Status::Connected);
    assert!(!conn.resize(10, 5), "no resize before the server names its screen");

    // ExtendedDesktopSize: one screen, id 7, flags 3, at a new size.
    let mut body = vec![1, 0, 0, 0];
    body.extend_from_slice(&7u32.to_be_bytes());
    body.extend_from_slice(&[0; 8]);
    body.extend_from_slice(&3u32.to_be_bytes());
    s.update(&[rect(0, 0, 6, 3, -308, &body)]);
    assert_eq!(s.request(), (false, 6, 3), "a full request at the new size");
    {
        let screen = conn.screen.lock().unwrap();
        assert_eq!((screen.width, screen.height, screen.bgra.len()), (6, 3, 6 * 3 * 4));
        assert_eq!(screen.screen, Some((7, 3)));
    }

    // Asking for the pane's size: SetDesktopSize for that screen.
    assert!(conn.resize(10, 5));
    let m = s.read(24);
    let mut want = vec![251, 0, 0, 10, 0, 5, 1, 0];
    want.extend_from_slice(&7u32.to_be_bytes());
    want.extend_from_slice(&[0, 0, 0, 0, 0, 10, 0, 5]);
    want.extend_from_slice(&3u32.to_be_bytes());
    assert_eq!(m, want);

    // The plain DesktopSize pseudo-encoding resizes too.
    s.update(&[rect(0, 0, 10, 5, -223, &[])]);
    assert_eq!(s.request(), (false, 10, 5));
    // A cursor shape is read past: 2×2 pixels and a 1-byte-wide mask.
    s.update(&[rect(0, 0, 2, 2, -239, &[0; 2 * 2 * 4 + 2]), rect(9, 4, 1, 1, 0, &px(1, 2, 3))]);
    assert_eq!(s.request(), (true, 10, 5));
    assert_eq!(at(&conn, 9, 4), [3, 2, 1, 255]);
}

#[test]
fn keys_and_the_pointer_reach_the_server() {
    let (conn, mut s, _rx) = connect();
    handshake(&mut s, 4, 2);
    assert!(settled(&conn) == Status::Connected);
    conn.key(true, 0xff0d);
    assert_eq!(s.read(8), [4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
    conn.key(false, 0x61);
    assert_eq!(s.read(8), [4, 0, 0, 0, 0, 0, 0, 0x61]);
    conn.pointer(1, 300, 2);
    assert_eq!(s.read(6), [5, 1, 1, 44, 0, 2]);
}

#[test]
fn a_server_that_wants_a_password_fails_clearly() {
    let (conn, mut s, rx) = connect();
    s.send(b"RFB 003.008\n");
    s.read(12);
    s.send(&[1, 2]); // VNC authentication only
    let why = failed(&conn);
    assert!(why.contains("password"), "{why}");
    assert!(why.contains("127.0.0.1:"), "names the server: {why}");
    assert!(woken(&rx), "the view is woken to show it");
}

#[test]
fn a_refusal_and_a_non_vnc_server_fail_clearly() {
    let (conn, mut s, _rx) = connect();
    s.send(b"RFB 003.008\n");
    s.read(12);
    let mut m = vec![0];
    m.extend_from_slice(&14u32.to_be_bytes());
    m.extend_from_slice(b"too many users");
    s.send(&m);
    assert!(failed(&conn).ends_with("too many users"));

    let (conn, mut s, _rx) = connect();
    s.send(b"SSH-2.0-Open");
    assert!(failed(&conn).contains("not a VNC server"));

    let (conn, mut s, _rx) = connect();
    s.send(b"RFB 003.008\n");
    s.read(12);
    s.send(&[1, 1]);
    s.read(1);
    s.send(&1u32.to_be_bytes());
    assert!(failed(&conn).contains("refused"));

    // Nobody listening.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (tx, _rx) = async_channel::bounded(1);
    let conn = Conn::start(Target::from_props(&json!({ "port": port })), tx);
    assert!(failed(&conn).starts_with(&format!("127.0.0.1:{port}: ")));
}

#[test]
fn an_unknown_encoding_ends_the_session() {
    let (conn, mut s, _rx) = connect();
    handshake(&mut s, 4, 2);
    s.update(&[rect(0, 0, 1, 1, 16, &[])]); // ZRLE: not spoken
    assert!(failed(&conn).contains("unexpected encoding 16"));
}

#[test]
fn props_forms() {
    let t = |v| Target::from_props(&v);
    assert_eq!(t(json!({"machine": "agents", "port": 5912})), Ok(Target::Machine("agents".into(), 5912)));
    assert_eq!(t(json!({"port": 5900})), Ok(Target::Addr("127.0.0.1:5900".into())));
    assert_eq!(t(json!({"addr": "[::1]:5900"})), Ok(Target::Addr("[::1]:5900".into())));
    // An address wins over the rest.
    assert_eq!(t(json!({"addr": "h:1", "machine": "m", "port": 2})), Ok(Target::Addr("h:1".into())));
    // Extra props (a title) don't matter.
    assert_eq!(t(json!({"port": 1, "title": "VM"})), Ok(Target::Addr("127.0.0.1:1".into())));
    // Not a place: a machine without a port, a port that isn't one.
    for bad in [json!({"machine": "m"}), json!({"port": 70000}), json!({"port": "5900"}), json!({"port": -1}), json!(null)]
    {
        assert!(t(bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(Target::Machine("agents".into(), 5912).describe(), "agents:5912");

    // Bad props show as the pane's error, without connecting.
    let (tx, _rx) = async_channel::bounded(1);
    let conn = Conn::start(Target::from_props(&json!({})), tx);
    match conn.screen.lock().unwrap().status.clone() {
        Status::Failed(why) => assert!(why.contains("props"), "{why}"),
        _ => panic!("bad props should fail"),
    }
}
