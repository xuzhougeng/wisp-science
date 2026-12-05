// A dependency-free ACP peer compiled by the targeted host test on every OS.
// It never connects to a service or executes a requested tool.
use std::io::{self, BufRead, Read, Write};

fn list_tools(url: &str) -> String {
    let (address, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    assert!(address.starts_with("127.0.0.1:"));
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mut socket = std::net::TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    socket
        .set_write_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    write!(socket, "POST /{path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    response
}

fn send(value: &str, id: &str) {
    println!(
        "{}",
        value.replace("$ID", id).replace(
            "fixture-session",
            &format!("fixture-{}", std::process::id())
        )
    );
    io::stdout().flush().unwrap();
}

fn main() {
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut endpoint = String::new();
    while let Some(Ok(line)) = lines.next() {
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
                .unwrap_or_default()
                .split('"')
                .next()
                .unwrap_or_default()
                .into();
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"sessionId":"fixture-session"}}"#,
                id,
            );
        } else if line.contains("\"method\":\"session/prompt\"") {
            // Ignore cancellation deliberately: the host must terminate us.
            if line.contains("wait-for-stop") {
                continue;
            }
            if line.contains("wait-for-release") {
                let marker = format!("{}.release", std::env::args().nth(1).unwrap());
                while !std::path::Path::new(&marker).exists() {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            if line.contains("fail-until-retry") {
                let marker = std::env::args().nth(1).unwrap();
                if !std::path::Path::new(&marker).exists() {
                    std::fs::write(marker, "failed once").unwrap();
                    send(
                        r#"{"jsonrpc":"2.0","id":$ID,"result":{"stopReason":"end_turn"}}"#,
                        id,
                    );
                    continue;
                }
            }
            let mut permissions = vec![("read", "allow"), ("write", "deny"), ("shell", "deny")];
            if line.contains("inspect-research-tools") {
                let tools = list_tools(&endpoint);
                assert!(tools.contains("\"name\":\"search_articles\""), "{tools}");
                assert!(!tools.contains("\"name\":\"literature_search\""), "{tools}");
                assert!(!tools.contains("unselected__"), "{tools}");
                permissions.extend([("search_articles", "allow"), ("web_search", "deny")]);
            }
            for (name, expected) in permissions {
                let question = r#"{"jsonrpc":"2.0","id":999,"method":"session/request_permission","params":{"sessionId":"fixture-session","toolCall":{"toolCallId":"p","title":"$NAME","rawInput":{"path":"data.txt"}},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"always","name":"Allow always","kind":"allow_always"},{"optionId":"deny","name":"Reject","kind":"reject_once"}]}}"#;
                send(&question.replace("$NAME", name), id);
                let response = lines.next().unwrap().unwrap();
                assert!(
                    response.contains(&format!("\"optionId\":\"{expected}\"")),
                    "{response}"
                );
            }
            send(
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","used":42,"size":1000,"cost":{"amount":0.02,"currency":"USD"}}}}"#,
                id,
            );
            send(
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"{\"summary\":\"from ACP\",\"files_changed\":[],\"diff_summary\":\"\",\"artifacts\":[],\"evidence\":[],\"tests\":[],\"risks\":[]}"}}}}"#,
                id,
            );
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"stopReason":"end_turn"}}"#,
                id,
            );
        }
    }
}
