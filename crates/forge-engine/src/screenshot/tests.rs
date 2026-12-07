use super::policy::{build_url, check_path, decide, report_url, Decision, Origin};
use super::ws::{self, FrameReader, FrameWriter, Incoming};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---- policy ----

#[test]
fn routes_are_accepted() {
    let o = Origin::loopback(7391);
    assert_eq!(build_url(&o, "#/runs/x").unwrap(), "http://127.0.0.1:7391/#/runs/x");
    assert_eq!(build_url(&o, "/api/health").unwrap(), "http://127.0.0.1:7391/api/health");
    assert_eq!(build_url(&o, "/p/abc?x=1#y").unwrap(), "http://127.0.0.1:7391/p/abc?x=1#y");
    assert_eq!(build_url(&o, "#/runs/r-1?exec=code%232").unwrap(), "http://127.0.0.1:7391/#/runs/r-1?exec=code%232");
}

#[test]
fn bad_routes_are_refused() {
    let o = Origin::loopback(7391);
    for bad in [
        "//evil.com",
        "//evil.com/x",
        "/\\evil",
        "http://evil.com/",
        "javascript:alert(1)",
        "file:///c:/",
        "/a b",
        "/a\tb",
        "/a\nb",
        "/a\u{7}b",
        "",
        "evil.com",
        "@evil.com",
    ] {
        assert!(build_url(&o, bad).is_err(), "{bad:?} should be refused");
    }
    assert!(check_path(&format!("/{}", "a".repeat(2000))).is_err());
}

#[test]
fn origin_parsing() {
    assert_eq!(Origin::of_url("http://127.0.0.1:80/x"), Some(Origin::loopback(80)));
    assert_eq!(Origin::of_url("http://127.0.0.1/x"), Some(Origin::loopback(80)));
    assert_eq!(Origin::of_url("HTTP://127.0.0.1:5/"), Some(Origin::loopback(5)));
    assert_eq!(Origin::of_url("https://Example.com/a").unwrap().to_string(), "https://example.com:443");
    assert_eq!(Origin::of_url("http://[::1]:9/").unwrap().host, "[::1]");
    assert!(Origin::of_url("http://user@127.0.0.1:5/").is_none());
    assert!(Origin::of_url("file:///c:/x").is_none());
    assert!(Origin::of_url("data:text/html,x").is_none());
    assert!(Origin::of_url("ws://127.0.0.1:5/").is_none());
    assert!(Origin::of_url("http://127.0.0.1:99999/").is_none());
    assert!(Origin::of_url("http:///x").is_none());
}

#[test]
fn decide_allows_the_exact_origin_only() {
    let o = Origin::loopback(7391);
    assert_eq!(decide("http://127.0.0.1:7391/api/runs", &o), Decision::Allow);
    assert_eq!(decide("http://127.0.0.1:7391", &o), Decision::Allow);
    assert_eq!(decide("http://127.0.0.1:7392/", &o), Decision::Block);
    assert_eq!(decide("http://localhost:7391/", &o), Decision::Block);
    assert_eq!(decide("https://127.0.0.1:7391/", &o), Decision::Block);
    assert_eq!(decide("https://example.com/track.js", &o), Decision::Block);
    assert_eq!(decide("file:///c:/windows", &o), Decision::Block);
    assert_eq!(decide("ws://127.0.0.1:7391/", &o), Decision::Block);
    assert_eq!(decide("http://127.0.0.1:7391@evil.com/", &o), Decision::Block);
    // Browsers read `\` as `/`: the host is ours, never `evil.com`.
    assert_eq!(decide("http://127.0.0.1:7391\\@evil.com/", &o), Decision::Allow);
}

#[test]
fn report_url_strips_the_query() {
    assert_eq!(report_url("https://example.com/a.js?token=1", false), "https://example.com/a.js");
    assert_eq!(report_url("http://127.0.0.1:1/#/runs/x?exec=a", true), "http://127.0.0.1:1/#/runs/x");
    assert_eq!(report_url("http://127.0.0.1:1/x#frag", false), "http://127.0.0.1:1/x");
    assert!(report_url(&format!("http://a/{}", "x".repeat(400)), false).chars().count() <= 301);
}

// ---- ws ----

#[test]
fn sha1_test_vectors() {
    assert_eq!(hex(&ws::sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    assert_eq!(hex(&ws::sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        hex(&ws::sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );
    assert_eq!(hex(&ws::sha1(&vec![b'a'; 1_000_000])), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    // RFC 6455's example.
    assert_eq!(ws::accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[tokio::test]
async fn handshake_and_frames_round_trip() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let path = ws::server_handshake(&mut s).await.unwrap();
        let (r, w) = s.into_split();
        let mut r = FrameReader::new(r);
        let mut w = FrameWriter::new(w, false);
        // Echo text; answer a ping; then send fragmented + large + a ping, and close.
        let got = r.next().await.unwrap();
        w.send_text(&format!("{path}|{}", match got {
            Incoming::Text(t) => t,
            other => format!("{other:?}"),
        }))
        .await
        .unwrap();
        let big = "x".repeat(70_000); // 64-bit length
        w.send_text(&big).await.unwrap();
        let mid = "y".repeat(300); // 16-bit length
        w.send_text(&mid).await.unwrap();
        w.send_raw(&ws::encode_frame_fin(ws::OP_TEXT, b"frag", false, false)).await.unwrap();
        w.send_raw(&ws::encode_frame(ws::OP_PING, b"p", false)).await.unwrap(); // control inside a fragmented message
        w.send_raw(&ws::encode_frame_fin(ws::OP_CONT, b"ment", false, false)).await.unwrap();
        w.send_raw(&ws::encode_frame_fin(ws::OP_CONT, b"ed", false, true)).await.unwrap();
        // The client's pong.
        assert_eq!(r.next().await.unwrap(), Incoming::Pong);
        w.send(ws::OP_CLOSE, &[]).await.unwrap();
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    ws::client_handshake(&mut stream, &addr.to_string(), "/devtools/browser/abc").await.unwrap();
    let (r, w) = stream.into_split();
    let mut r = FrameReader::new(r);
    let mut w = FrameWriter::new(w, true);
    w.send_text("hello").await.unwrap();
    assert_eq!(r.next().await.unwrap(), Incoming::Text("/devtools/browser/abc|hello".into()));
    assert_eq!(r.next().await.unwrap(), Incoming::Text("x".repeat(70_000)));
    assert_eq!(r.next().await.unwrap(), Incoming::Text("y".repeat(300)));
    assert_eq!(r.next().await.unwrap(), Incoming::Ping(b"p".to_vec()));
    w.send(ws::OP_PONG, b"p").await.unwrap();
    assert_eq!(r.next().await.unwrap(), Incoming::Text("fragmented".into()));
    assert_eq!(r.next().await.unwrap(), Incoming::Close);
    server.await.unwrap();
}

#[test]
fn client_frames_are_masked() {
    let f = ws::encode_frame(ws::OP_TEXT, b"abc", true);
    assert_eq!(f[0], 0x81);
    assert_eq!(f[1], 0x80 | 3);
    let key = &f[2..6];
    let unmasked: Vec<u8> = f[6..].iter().enumerate().map(|(i, b)| b ^ key[i % 4]).collect();
    assert_eq!(unmasked, b"abc");
    let s = ws::encode_frame(ws::OP_TEXT, b"abc", false);
    assert_eq!(s, vec![0x81, 3, b'a', b'b', b'c']);
}

#[tokio::test]
async fn oversized_frames_are_refused() {
    let frame = ws::encode_frame(ws::OP_TEXT, &vec![b'a'; 2000], false);
    let mut r = FrameReader::with_max(&frame[..], 1000);
    assert!(r.next().await.unwrap_err().to_string().contains("larger than"));
}

#[tokio::test]
async fn a_refused_upgrade_is_an_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = s.read(&mut buf).await;
        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let err = ws::client_handshake(&mut stream, &addr.to_string(), "/x").await.unwrap_err();
    assert!(err.to_string().contains("refused"), "{err}");
}
