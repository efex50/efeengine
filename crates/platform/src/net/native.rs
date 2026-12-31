use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket},
    time::Duration,
};

use super::{Datagram, Listener, Stream};
use crate::{Error, Request, Result, thread};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn err(operation: &'static str) -> impl Fn(io::Error) -> Error {
    move |e| Error::io(operation, e)
}

struct Udp(UdpSocket);

impl Datagram for Udp {
    fn local_addr(&self) -> Result<SocketAddr> {
        self.0.local_addr().map_err(err("net.local_addr"))
    }
    fn send_to(&self, data: &[u8], peer: SocketAddr) -> Result<usize> {
        self.0.send_to(data, peer).map_err(err("net.send_to"))
    }
    fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr)> {
        self.0.recv_from(buf).map_err(err("net.recv_from"))
    }
}

pub fn udp_bind(addr: SocketAddr) -> Result<Box<dyn Datagram>> {
    let socket = UdpSocket::bind(addr).map_err(err("net.udp_bind"))?;
    socket.set_nonblocking(true).map_err(err("net.udp_bind"))?;
    Ok(Box::new(Udp(socket)))
}

/// Binds a nonblocking owned UDP socket for native transports that require `std::net::UdpSocket`
/// directly (for example `renet_netcode`).
pub fn bind_owned_udp(addr: SocketAddr) -> Result<(UdpSocket, SocketAddr)> {
    let socket = UdpSocket::bind(addr).map_err(err("net.udp_bind"))?;
    socket.set_nonblocking(true).map_err(err("net.udp_bind"))?;
    let local = socket.local_addr().map_err(err("net.local_addr"))?;
    Ok((socket, local))
}

struct Tcp(TcpStream);

impl Tcp {
    fn boxed(stream: TcpStream) -> io::Result<Box<dyn Stream>> {
        stream.set_nonblocking(true)?;
        // Game traffic is small and latency matters more than packet count.
        stream.set_nodelay(true)?;
        Ok(Box::new(Tcp(stream)))
    }
}

impl Read for Tcp {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Tcp {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl Stream for Tcp {
    fn peer_addr(&self) -> Result<SocketAddr> {
        self.0.peer_addr().map_err(err("net.peer_addr"))
    }
    fn close(&mut self) -> Result<()> {
        match self.0.shutdown(Shutdown::Both) {
            Err(e) if e.kind() != io::ErrorKind::NotConnected => Err(Error::io("net.close", e)),
            _ => Ok(()),
        }
    }
}

struct Acceptor(TcpListener);

impl Listener for Acceptor {
    fn accept(&mut self) -> Result<Box<dyn Stream>> {
        let (stream, _) = self.0.accept().map_err(err("net.accept"))?;
        Tcp::boxed(stream).map_err(err("net.accept"))
    }
    fn local_addr(&self) -> Result<SocketAddr> {
        self.0.local_addr().map_err(err("net.local_addr"))
    }
}

pub fn tcp_listen(addr: SocketAddr) -> Result<Box<dyn Listener>> {
    let listener = TcpListener::bind(addr).map_err(err("net.tcp_listen"))?;
    listener.set_nonblocking(true).map_err(err("net.tcp_listen"))?;
    Ok(Box::new(Acceptor(listener)))
}

pub fn tcp_connect(addr: SocketAddr) -> Result<Request<Box<dyn Stream>>> {
    let (done, request) = Request::pending();
    thread::spawn_named("efe-connect", move || {
        done.complete(TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).and_then(Tcp::boxed).map_err(err("net.tcp_connect")));
    })?;
    Ok(request)
}

#[cfg(test)]
mod tests;
