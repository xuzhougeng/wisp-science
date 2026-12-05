// Dependency-free ACP peer: talks only to the host's loopback MCP endpoint.
// The test supplies a fake browser extension; no web page or provider is used.
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

fn send(value: &str, id: &str) {
    println!("{}", value.replace("$ID", id));
    io::stdout().flush().unwrap();
}

fn call(url: &str, name: &str, args: &str) -> String {
    let (address, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    assert!(address.starts_with("127.0.0.1:"));
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{args}}}}}"#
    );
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(socket, "POST /{path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(r#""isError":false"#),
        "{name}: {response}"
    );
    response.split_once("\r\n\r\n").unwrap().1.to_owned()
}

fn main() {
    let marker = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mut endpoint = String::new();
    let mut turn = 0;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let id = line
            .split("\"id\":")
            .nth(1)
            .unwrap_or("0")
            .split([',', '}'])
            .next()
            .unwrap()
            .trim();
        if line.contains("\"method\":\"initialize\"") {
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":true}},"authMethods":[]}}"#,
                id,
            );
        } else if line.contains("\"method\":\"session/new\"") {
            endpoint = line
                .split("\"url\":\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .into();
            std::fs::write(&marker, &endpoint).unwrap();
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"sessionId":"browser-fixture"}}"#,
                id,
            );
        } else if line.contains("\"method\":\"session/prompt\"") {
            turn += 1;
            call(&endpoint, "browser_setup", "{}");
            call(
                &endpoint,
                "web_open_tab",
                r#"{"url":"https://example.org/paper"}"#,
            );
            let scan = call(&endpoint, "web_scan", r#"{"tabs_only":true}"#);
            std::fs::write(marker.with_extension(format!("turn-{turn}")), scan).unwrap();
            send(
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"browser-fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Browser work complete"}}}}"#,
                id,
            );
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"stopReason":"end_turn"}}"#,
                id,
            );
        }
    }
}
