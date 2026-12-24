//! The browser WebSocket. The socket lives on the platform's I/O thread; the handle any thread holds
//! only exchanges messages with it.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

use wasm_bindgen::{JsCast, closure::Closure};

use super::{Datagram, Listener, Stream, WebSocket, WsConfig};
use crate::{Bytes, Completer, Error, ErrorKind, Request, Result, sync::lock_nb, web_rt};

pub fn udp_bind(_: SocketAddr) -> Result<Box<dyn Datagram>> {
    Err(Error::unsupported("net.udp_bind"))
}
pub fn tcp_listen(_: SocketAddr) -> Result<Box<dyn Listener>> {
    Err(Error::unsupported("net.tcp_listen"))
}
pub fn tcp_connect(_: SocketAddr) -> Result<Request<Box<dyn Stream>>> {
    Err(Error::unsupported("net.tcp_connect"))
}

/// Unread messages kept before the connection is dropped, in multiples of `max_message`.
const INBOX_FACTOR: usize = 4;

#[derive(Default)]
struct Shared {
    inbox: Mutex<VecDeque<Bytes>>,
    inbox_bytes: AtomicUsize,
    closed: AtomicBool,
    too_large: AtomicBool,
    /// A text frame arrived on a `binary_only` socket.
    text: AtomicBool,
    /// Bytes on their way to the I/O thread.
    queued: AtomicUsize,
    /// `WebSocket.bufferedAmount` as last seen.
    socket_buffered: AtomicUsize,
}

struct Entry {
    socket: web_sys::WebSocket,
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _close: Closure<dyn FnMut()>,
}

thread_local! {
    static SOCKETS: RefCell<HashMap<u64, Entry>> = RefCell::default();
}

fn with_socket(id: u64, f: impl FnOnce(&web_sys::WebSocket)) {
    SOCKETS.with_borrow(|s| s.get(&id).map(|e| f(&e.socket)));
}

/// Keeps `socket_buffered` current while data is waiting: the browser sends no event for it.
fn watch_buffered(id: u64, shared: Arc<Shared>) {
    let mut amount = 0;
    with_socket(id, |socket| amount = socket.buffered_amount() as usize);
    shared.socket_buffered.store(amount, Ordering::SeqCst);
    if amount > 0 {
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(tick) = crate::time::delay(std::time::Duration::from_millis(16))
                && tick.await.is_ok()
            {
                watch_buffered(id, shared);
            }
        });
    }
}

fn open(id: u64, url: &str, config: &WsConfig, shared: Arc<Shared>, done: Completer<()>) {
    let socket = match web_sys::WebSocket::new(url) {
        Ok(socket) => socket,
        Err(e) => return done.complete(Err(Error::new(ErrorKind::InvalidData, "net.ws_connect", format!("{url}: {e:?}")))),
    };
    socket.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let done = std::rc::Rc::new(RefCell::new(Some(done)));

    let on_open = {
        let done = done.clone();
        Closure::<dyn FnMut()>::new(move || {
            if let Some(done) = done.borrow_mut().take() {
                if done.is_abandoned() {
                    remove(id);
                }
                done.complete(Ok(()));
            }
        })
    };
    let on_message = {
        let shared = shared.clone();
        let (max_message, limit) = (config.max_message, config.max_message.saturating_mul(INBOX_FACTOR));
        let binary_only = config.binary_only;
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let data = event.data();
            if binary_only && data.is_string() {
                shared.text.store(true, Ordering::SeqCst);
                shared.closed.store(true, Ordering::SeqCst);
                with_socket(id, |s| drop(s.close()));
                return;
            }
            let bytes: Bytes = match data.dyn_ref::<js_sys::ArrayBuffer>() {
                Some(buffer) => js_sys::Uint8Array::new(buffer).to_vec().into(),
                None => data.as_string().unwrap_or_default().into_bytes().into(),
            };
            let total = shared.inbox_bytes.fetch_add(bytes.len(), Ordering::SeqCst) + bytes.len();
            if bytes.len() > max_message || total > limit {
                shared.too_large.store(true, Ordering::SeqCst);
                shared.closed.store(true, Ordering::SeqCst);
                with_socket(id, |s| drop(s.close()));
                return;
            }
            lock_nb(&shared.inbox).push_back(bytes);
        })
    };
    // `onerror` is always followed by `onclose`.
    let on_close = {
        let shared = shared.clone();
        let url = url.to_owned();
        Closure::<dyn FnMut()>::new(move || {
            shared.closed.store(true, Ordering::SeqCst);
            if let Some(done) = done.borrow_mut().take() {
                done.complete(Err(Error::new(ErrorKind::Disconnected, "net.ws_connect", format!("{url}: connection failed"))));
            }
        })
    };
    socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    let entry = Entry { socket, _open: on_open, _message: on_message, _close: on_close };
    SOCKETS.with_borrow_mut(|s| s.insert(id, entry));
}

fn remove(id: u64) {
    // Dropping closures while one of them runs is not allowed, so do it on the next turn.
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(e) = SOCKETS.with_borrow_mut(|s| s.remove(&id)) {
            e.socket.set_onopen(None);
            e.socket.set_onmessage(None);
            e.socket.set_onclose(None);
            let _ = e.socket.close();
        }
    });
}

struct Proxy {
    id: u64,
    shared: Arc<Shared>,
    max_buffered: usize,
}

impl WebSocket for Proxy {
    fn send(&mut self, data: Bytes) -> Result<()> {
        const OP: &str = "net.ws_send";
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(Error::new(ErrorKind::Disconnected, OP, "closed"));
        }
        let waiting = self.buffered_bytes();
        if waiting > 0 && waiting + data.len() > self.max_buffered {
            return Err(Error::new(ErrorKind::WouldBlock, OP, "send buffer is full"));
        }
        let (id, shared) = (self.id, self.shared.clone());
        shared.queued.fetch_add(data.len(), Ordering::SeqCst);
        web_rt::run(OP, move || {
            with_socket(id, |socket| {
                // A copy: the browser refuses views of shared memory.
                let buffer = js_sys::Uint8Array::from(&data[..]);
                if let Err(e) = socket.send_with_js_u8_array(&buffer) {
                    log::warn!("websocket send failed: {e:?}");
                }
            });
            shared.queued.fetch_sub(data.len(), Ordering::SeqCst);
            watch_buffered(id, shared);
        })
    }

    fn recv(&mut self) -> Result<Bytes> {
        const OP: &str = "net.ws_recv";
        if let Some(message) = lock_nb(&self.shared.inbox).pop_front() {
            self.shared.inbox_bytes.fetch_sub(message.len(), Ordering::SeqCst);
            return Ok(message);
        }
        if self.shared.text.load(Ordering::SeqCst) {
            Err(Error::new(ErrorKind::InvalidData, OP, "text message"))
        } else if self.shared.too_large.load(Ordering::SeqCst) {
            Err(Error::new(ErrorKind::TooLarge, OP, "message or backlog over the limit"))
        } else if self.shared.closed.load(Ordering::SeqCst) {
            Err(Error::new(ErrorKind::Disconnected, OP, "closed"))
        } else {
            Err(Error::new(ErrorKind::WouldBlock, OP, "no message yet"))
        }
    }

    fn buffered_bytes(&self) -> usize {
        self.shared.queued.load(Ordering::SeqCst) + self.shared.socket_buffered.load(Ordering::SeqCst)
    }

    fn close(&mut self) -> Result<()> {
        self.shared.closed.store(true, Ordering::SeqCst);
        let id = self.id;
        web_rt::run("net.ws_close", move || with_socket(id, |s| drop(s.close())))
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let id = self.id;
        let _ = web_rt::run("net.ws_close", move || remove(id));
    }
}

pub(super) fn connect(url: &str, config: WsConfig) -> Result<Request<Box<dyn WebSocket>>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let shared = Arc::new(Shared::default());
    let (opened, wait_open) = Request::pending();
    let (done, request) = Request::pending();
    let url = url.to_owned();
    web_rt::run("net.ws_connect", move || {
        let proxy = Proxy { id, shared: shared.clone(), max_buffered: config.max_buffered };
        open(id, &url, &config, shared, opened);
        wasm_bindgen_futures::spawn_local(async move {
            let result = wait_open.await.map(|()| Box::new(proxy) as Box<dyn WebSocket>);
            done.complete(result);
        });
    })?;
    Ok(request)
}
