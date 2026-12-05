// Dependency-free ACP peer. Records actual wire requests for host tests;
// it never reads referenced files or connects to a provider.
use std::io::{self, BufRead, Write};

fn send(value: &str, id: &str) {
    println!("{}", value.replace("$ID", id));
    io::stdout().flush().unwrap();
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--block-hook") {
        let marker = std::env::args_os().nth(2).unwrap();
        let release = std::path::PathBuf::from(std::env::args_os().nth(3).unwrap());
        std::fs::write(marker, "waiting").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !release.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "hook was not released"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("Prepared by the prompt hook");
        return;
    }
    let path = std::env::args_os().nth(1).unwrap();
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(log, "{line}").unwrap();
        log.flush().unwrap();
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
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"sessionId":"prompt-fixture"}}"#,
                id,
            );
        } else if line.contains("\"method\":\"session/prompt\"") {
            send(
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"prompt-fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"References received"}}}}"#,
                id,
            );
            send(
                r#"{"jsonrpc":"2.0","id":$ID,"result":{"stopReason":"end_turn"}}"#,
                id,
            );
        }
    }
}
