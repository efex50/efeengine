//! The browser client's server when the page's address does not name one.

/// The native server's default port.
const PORT: u16 = 7777;

/// `protocol`, `host`, `hostname` and `pathname` as in the page's `location`.
///
/// An https page talks to `ws` beside itself on its own host and port, where a proxy forwards to
/// the server: an installed app starts without a query. An http page is a local build, with the
/// server on its default port.
pub fn default_server(protocol: &str, host: &str, hostname: &str, pathname: &str) -> String {
    if protocol == "https:" {
        let directory = &pathname[..pathname.rfind('/').map_or(0, |i| i + 1)];
        let directory = if directory.is_empty() { "/" } else { directory };
        format!("wss://{host}{directory}ws")
    } else {
        let hostname = if hostname.is_empty() { "localhost" } else { hostname };
        format!("ws://{hostname}:{PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_https_page_uses_ws_beside_itself_on_its_own_port() {
        let at = |host: &str, path: &str| default_server("https:", host, "ignored", path);
        assert_eq!(at("example.ts.net", "/net_game/"), "wss://example.ts.net/net_game/ws");
        assert_eq!(at("example.ts.net:8443", "/net_game/index.html"), "wss://example.ts.net:8443/net_game/ws");
        assert_eq!(at("127.0.0.1:4443", "/"), "wss://127.0.0.1:4443/ws");
        assert_eq!(at("h", "/a/b/"), "wss://h/a/b/ws");
        assert_eq!(at("h", ""), "wss://h/ws");
    }

    #[test]
    fn an_http_page_uses_the_default_port_of_its_host() {
        assert_eq!(default_server("http:", "192.168.1.5:8000", "192.168.1.5", "/net_game/"), "ws://192.168.1.5:7777");
        assert_eq!(default_server("file:", "", "", "/x/index.html"), "ws://localhost:7777");
    }
}
