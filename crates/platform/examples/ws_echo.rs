//! A WebSocket echo server on a free local port, printed on stdout. Used by the browser tests.

#[cfg(not(target_family = "wasm"))]
fn main() -> efeengine_platform::Result<()> {
    use efeengine_platform::{ErrorKind, net, thread};

    let mut listener = net::ws_listen("127.0.0.1:0".parse().expect("address"), net::WsConfig::default())?;
    println!("ws://{}", listener.local_addr()?);
    let mut clients: Vec<Box<dyn net::WebSocket>> = Vec::new();
    loop {
        match listener.accept() {
            Ok(client) => clients.push(client),
            Err(e) if e.kind == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        clients.retain_mut(|client| {
            loop {
                match client.recv() {
                    Ok(message) => {
                        if client.send(message).is_err() {
                            break false;
                        }
                    }
                    Err(e) => break e.kind == ErrorKind::WouldBlock,
                }
            }
        });
        thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[cfg(target_family = "wasm")]
fn main() {}
