use std::{
    io::{Read, Write},
    net::SocketAddr,
    time::{Duration, Instant},
};

use crate::{ErrorKind, Result, net::*};

fn local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// Retries a nonblocking call until it stops reporting `WouldBlock`.
fn until<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match f() {
            Err(e) if e.kind == ErrorKind::WouldBlock && Instant::now() < end => std::thread::sleep(Duration::from_millis(2)),
            other => return other,
        }
    }
}

#[test]
fn udp_round_trip() {
    let (a, b) = (udp_bind(local()).unwrap(), udp_bind(local()).unwrap());
    let mut buf = [0; 32];
    assert_eq!(a.recv_from(&mut buf).unwrap_err().kind, ErrorKind::WouldBlock);
    assert_eq!(a.send_to(b"ping", b.local_addr().unwrap()).unwrap(), 4);
    let (n, from) = until(|| b.recv_from(&mut buf)).unwrap();
    assert_eq!((&buf[..n], from), (&b"ping"[..], a.local_addr().unwrap()));
}

#[test]
fn tcp_round_trip() {
    let mut listener = tcp_listen(local()).unwrap();
    assert!(matches!(listener.accept(), Err(e) if e.kind == ErrorKind::WouldBlock));
    let mut client = tcp_connect(listener.local_addr().unwrap()).unwrap().wait().unwrap();
    let mut server = until(|| listener.accept()).unwrap();
    assert_eq!(client.peer_addr().unwrap(), listener.local_addr().unwrap());

    let mut buf = [0; 16];
    assert_eq!(server.read(&mut buf).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    client.write_all(b"hello").unwrap();
    client.close().unwrap();
    let mut got = Vec::new();
    until(|| match server.read(&mut buf) {
        Ok(0) => Ok(()),
        Ok(n) => {
            got.extend_from_slice(&buf[..n]);
            Err(crate::Error::new(ErrorKind::WouldBlock, "test", ""))
        }
        Err(e) => Err(crate::Error::io("test", e)),
    })
    .unwrap();
    assert_eq!(got, b"hello");
}

#[test]
fn refused_connection_is_an_error() {
    // Bind and drop to get a port nobody listens on.
    let addr = tcp_listen(local()).unwrap().local_addr().unwrap();
    let result = tcp_connect(addr).unwrap().wait();
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Disconnected));
}
