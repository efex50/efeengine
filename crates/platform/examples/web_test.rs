//! The wasm side of the browser tests (`tests/web/run.mjs`). Each export is one scenario that
//! rejects with a message on the first failed check.

#[cfg(target_family = "wasm")]
mod web {
    use std::{sync::Arc, time::Duration};

    use efeengine_platform::{
        Error, ErrorKind, env, fs,
        fs::{Key, Mounts},
        net, thread, time,
    };
    use wasm_bindgen::prelude::*;

    fn fail(e: impl std::fmt::Display) -> JsValue {
        js_sys::Error::new(&e.to_string()).into()
    }

    macro_rules! check {
        ($cond:expr) => {
            if !$cond {
                return Err(fail(concat!("check failed: ", stringify!($cond), " (line ", line!(), ")")));
            }
        };
    }

    fn key(s: &str) -> Key {
        Key::parse(s).expect("test key")
    }

    fn kind<T>(r: Result<T, Error>) -> Option<ErrorKind> {
        r.err().map(|e| e.kind)
    }

    fn mount() -> Result<Mounts, JsValue> {
        fs::mount("platform-test", None).map_err(fail)
    }

    /// Polls a nonblocking call, giving the event loop a turn in between.
    async fn until<T>(mut f: impl FnMut() -> Result<T, Error>) -> Result<T, JsValue> {
        for _ in 0..2000 {
            match f() {
                Err(e) if e.kind == ErrorKind::WouldBlock => {
                    time::delay(Duration::from_millis(5)).map_err(fail)?.await.map_err(fail)?;
                }
                other => return other.map_err(fail),
            }
        }
        Err(fail("timed out"))
    }

    /// Expects `tests/web/run.mjs`'s bundle, booted with `preload: ["start/"]`.
    #[wasm_bindgen]
    pub async fn assets() -> Result<(), JsValue> {
        let assets = mount()?.assets;
        check!(&*assets.get_str(&key("start/hello.txt")).map_err(fail)? == "hello");
        check!(&*assets.get_str(&key("start/a b #1.txt")).map_err(fail)? == "escaped");
        check!(kind(assets.get_bytes(&key("later/big.bin"))) == Some(ErrorKind::NotReady));
        check!(kind(assets.get_bytes(&key("missing"))) == Some(ErrorKind::NotFound));
        check!(kind(assets.fetch(&key("missing"))) == Some(ErrorKind::NotFound));

        let listed = assets.list(Some(&key("start"))).map_err(fail)?;
        let names: Vec<&str> = listed.iter().map(|e| e.key.as_str()).collect();
        check!(names == ["start/a b #1.txt", "start/hello.txt"]);

        // Streams before the asset is loaded: chunks arrive over time.
        let mut stream = assets.stream(&key("later/big.bin")).map_err(fail)?;
        let mut data = Vec::new();
        while let Some(chunk) = until(|| stream.try_next()).await? {
            data.extend_from_slice(&chunk);
        }
        check!(data.len() == 3 << 20);
        check!(data.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
        let mut cancelled = assets.stream(&key("later/big.bin")).map_err(fail)?;
        cancelled.cancel();
        check!(matches!(cancelled.try_next(), Ok(None)));

        // Two fetches of one asset share the download; then it is immediate.
        let first = assets.fetch(&key("later/big.bin")).map_err(fail)?;
        let second = assets.fetch(&key("later/big.bin")).map_err(fail)?;
        check!(first.await.map_err(fail)?.len() == 3 << 20);
        check!(second.await.map_err(fail)?.len() == 3 << 20);
        check!(assets.get_bytes(&key("later/big.bin")).map_err(fail)?.len() == 3 << 20);

        check!(kind(assets.fetch(&key("later/tampered.txt")).map_err(fail)?.await) == Some(ErrorKind::Integrity));

        // A root is a key prefix, as a directory is natively.
        let below = fs::mount("platform-test", Some(std::path::Path::new("start"))).map_err(fail)?.assets;
        check!(&*below.get_str(&key("hello.txt")).map_err(fail)? == "hello");
        check!(below.list(None).map_err(fail)?.len() == 2);
        Ok(())
    }

    #[wasm_bindgen]
    pub async fn storage_write(value: String) -> Result<(), JsValue> {
        let user = mount()?.user;
        // Issued without waiting: the last write must win and the read must see it.
        let first = user.write(&key("saves/slot.sav"), b"old"[..].into()).map_err(fail)?;
        let second = user.write(&key("saves/slot.sav"), value.as_bytes().into()).map_err(fail)?;
        let read = user.read(&key("saves/slot.sav")).map_err(fail)?;
        first.await.map_err(fail)?;
        second.await.map_err(fail)?;
        check!(&*read.await.map_err(fail)? == value.as_bytes());

        let big: Arc<[u8]> = vec![9; 2 << 20].into();
        user.write(&key("big ü.bin"), big.clone()).map_err(fail)?.await.map_err(fail)?;
        check!(user.read(&key("big ü.bin")).map_err(fail)?.await.map_err(fail)? == big);
        user.write(&key("saves/gone/x"), big).map_err(fail)?.await.map_err(fail)?;

        for collision in ["saves", "saves/slot.sav/inner"] {
            let result = user.write(&key(collision), b"x"[..].into()).map_err(fail)?.await;
            check!(kind(result) == Some(ErrorKind::InvalidPath));
        }
        user.delete(&key("saves/gone/x")).map_err(fail)?.await.map_err(fail)?;
        user.delete(&key("saves/gone/x")).map_err(fail)?.await.map_err(fail)?;
        check!(kind(user.read(&key("saves/gone/x")).map_err(fail)?.await) == Some(ErrorKind::NotFound));
        // The emptied directory's name is free again.
        user.write(&key("saves/gone"), b"file"[..].into()).map_err(fail)?.await.map_err(fail)?;
        user.delete(&key("saves/gone")).map_err(fail)?.await.map_err(fail)?;
        user.flush().map_err(fail)?.await.map_err(fail)?;
        user.estimate().map_err(fail)?.await.map_err(fail)?;
        Ok(())
    }

    #[wasm_bindgen]
    pub async fn storage_read(value: String) -> Result<(), JsValue> {
        let mounts = mount()?;
        let user = mounts.user;
        check!(&*user.read(&key("saves/slot.sav")).map_err(fail)?.await.map_err(fail)? == value.as_bytes());
        let listed = user.list(None).map_err(fail)?.await.map_err(fail)?;
        let entries: Vec<(&str, Option<u64>)> = listed.iter().map(|e| (e.key.as_str(), e.size)).collect();
        check!(entries == [("big ü.bin", Some(2 << 20)), ("saves/slot.sav", Some(value.len() as u64))]);
        check!(user.list(Some(&key("saves"))).map_err(fail)?.await.map_err(fail)?.len() == 1);
        // The cache is a separate namespace.
        check!(mounts.cache.list(None).map_err(fail)?.await.map_err(fail)?.is_empty());
        Ok(())
    }

    /// Nothing is left from earlier runs.
    #[wasm_bindgen]
    pub async fn storage_empty() -> Result<(), JsValue> {
        check!(mount()?.user.list(None).map_err(fail)?.await.map_err(fail)?.is_empty());
        Ok(())
    }

    /// Only run where asking does not prompt the user.
    #[wasm_bindgen]
    pub async fn persist() -> Result<bool, JsValue> {
        mount()?.user.request_persistence().map_err(fail)?.await.map_err(fail)
    }

    /// A write too large for the origin's quota reports it (only run with a tiny quota).
    #[wasm_bindgen]
    pub async fn storage_quota() -> Result<(), JsValue> {
        let user = mount()?.user;
        // Incompressible: browsers compress stored values.
        let mut state = 0x9e37_79b9u32;
        let noise: Arc<[u8]> = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .take(8 << 20)
        .collect();
        let result = user.write(&key("huge"), noise).map_err(fail)?.await;
        check!(kind(result) == Some(ErrorKind::QuotaExceeded));
        check!(kind(user.read(&key("huge")).map_err(fail)?.await) == Some(ErrorKind::NotFound));
        Ok(())
    }

    async fn echo(socket: &mut Box<dyn net::WebSocket>, len: usize) -> Result<(), JsValue> {
        let sent: Arc<[u8]> = (0..len).map(|i| (i % 253) as u8).collect();
        socket.send(sent.clone()).map_err(fail)?;
        let got = until(|| socket.recv()).await?;
        check!(got == sent);
        until(|| if socket.buffered_bytes() == 0 { Ok(()) } else { Err(Error::new(ErrorKind::WouldBlock, "test", "")) }).await
    }

    #[wasm_bindgen]
    pub async fn websocket(url: String) -> Result<(), JsValue> {
        let mut socket = net::ws_connect(&url).map_err(fail)?.await.map_err(fail)?;
        check!(kind(socket.recv()) == Some(ErrorKind::WouldBlock));
        echo(&mut socket, 5).await?;
        echo(&mut socket, 1 << 20).await?;
        socket.close().map_err(fail)?;
        check!(kind(socket.send(b"x"[..].into())) == Some(ErrorKind::Disconnected));
        check!(kind(net::ws_connect("ws://127.0.0.1:1/").map_err(fail)?.await) == Some(ErrorKind::Disconnected));
        check!(kind(net::tcp_connect("127.0.0.1:1".parse().map_err(fail)?)) == Some(ErrorKind::Unsupported));
        Ok(())
    }

    /// Env, clocks and, on an isolated page, the pool (including a socket opened by a worker).
    #[wasm_bindgen]
    pub async fn host(url: String, isolated: bool) -> Result<(), JsValue> {
        check!(env::var("EFE_TEST").map_err(fail)?.as_deref() == Some("yes"));
        check!(env::var("HOME").map_err(fail)?.is_none());
        check!(thread::is_main_thread());
        let start = time::Instant::now();
        time::delay(Duration::from_millis(30)).map_err(fail)?.await.map_err(fail)?;
        check!(start.elapsed() >= Duration::from_millis(29));
        check!(time::unix_millis().map_err(fail)? > 1_600_000_000_000);

        if !isolated || !thread::BUILT_WITH_THREADS {
            check!(thread::available_parallelism() == 1);
            check!(kind(thread::init_pool(2, Some("./pkg/web_test.js"))) == Some(ErrorKind::Unsupported));
            check!(kind(thread::spawn(|| 1)) == Some(ErrorKind::NotReady));
            return Ok(());
        }
        thread::init_pool(2, Some("./pkg/web_test.js")).map_err(fail)?;
        check!(thread::pool_size() == 2);
        let results: Vec<_> = (0..20u64).map(|i| thread::spawn(move || (thread::is_main_thread(), time::Instant::now(), i * i))).collect();
        for (i, request) in results.into_iter().enumerate() {
            let (on_main, at, square) = request.map_err(fail)?.await.map_err(fail)?;
            check!(!on_main && square == (i * i) as u64);
            // Clocks of workers and the main thread share an origin.
            check!(at.saturating_duration_since(start) < Duration::from_secs(30) && at > start);
        }
        thread::resize_pool(4).map_err(fail)?;
        thread::resize_pool(1).map_err(fail)?;
        check!(thread::pool_size() == 1);
        check!(thread::spawn(|| 7).map_err(fail)?.await.map_err(fail)? == 7);
        let dedicated = thread::pool::dedicated_worker().map_err(fail)?;
        let handle = dedicated.spawn(|| 8);
        until(|| handle.try_recv().ok_or_else(|| Error::new(ErrorKind::WouldBlock, "test", ""))).await.and_then(|v| {
            check!(v == 8);
            Ok(())
        })?;

        // A pool worker may block on its own loop; a socket and a read it starts still complete.
        let assets = mount()?.assets;
        let job = thread::spawn(move || (assets.fetch(&key("later/small.txt")), net::ws_connect(&url))).map_err(fail)?;
        let (fetching, connecting) = job.await.map_err(fail)?;
        check!(&*fetching.map_err(fail)?.await.map_err(fail)? == b"small");
        let mut socket = connecting.map_err(fail)?.await.map_err(fail)?;
        echo(&mut socket, 100).await
    }
}
