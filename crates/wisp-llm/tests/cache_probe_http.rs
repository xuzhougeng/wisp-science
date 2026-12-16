//! The prompt-cache probe measured through real providers: the segments come
//! from the body each provider puts on the wire, and the token counts from
//! the usage a loopback server returns.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use wisp_llm::cache_probe::{read_records, PrefixSource, ProbeRecord, Relation, Verdict};
use wisp_llm::{
    build_with_probe, CacheProbe, FunctionCall, Message, NullSink, ProviderConfig, ToolCall,
    ToolSchema,
};

#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl Write for SharedSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl SharedSink {
    fn records(&self) -> Vec<ProbeRecord> {
        read_records(std::io::Cursor::new(self.0.lock().unwrap().clone())).unwrap()
    }
}

/// Answer one request per response, in order.
async fn serve(responses: Vec<(&'static str, String)>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for (content_type, body) in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            common::read_json_request(&mut socket).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    format!("http://{address}")
}

fn chat_response(prompt_tokens: u64, cached_tokens: u64) -> String {
    format!(
        r#"{{"choices":[{{"message":{{"role":"assistant","content":"ok"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":{prompt_tokens},"completion_tokens":7,"prompt_tokens_details":{{"cached_tokens":{cached_tokens}}}}}}}"#
    )
}

fn chat_stream_response(prompt_tokens: u64, cached_tokens: u64) -> String {
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok\"}},\"finish_reason\":null}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":{prompt_tokens},\"completion_tokens\":7,\"prompt_tokens_details\":{{\"cached_tokens\":{cached_tokens}}}}}}}\n\n\
         data: [DONE]\n\n"
    )
}

fn tools() -> Vec<ToolSchema> {
    vec![ToolSchema::new(
        "read",
        "Read a project file.",
        serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    )]
}

fn read_call(id: &str) -> Message {
    let mut message = Message::assistant("");
    message.tool_calls = vec![ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall {
            name: "read".into(),
            arguments: r#"{"path":"notes.md"}"#.into(),
        },
    }];
    // Reasoning is not replayed to this endpoint, so it must not move the
    // prefix either.
    message.reasoning = Some("look at the notes first".into());
    message
}

#[tokio::test]
async fn chat_requests_are_measured_from_the_wire_body() {
    let base_url = serve(vec![
        ("application/json", chat_response(3_000, 0)),
        ("text/event-stream", chat_stream_response(5_000, 4_900)),
        ("application/json", chat_response(5_200, 0)),
    ])
    .await;
    let sink = SharedSink::default();
    let probe = Arc::new(CacheProbe::new(sink.clone()));
    let mut cfg = ProviderConfig::openai(&base_url, "", "model-a").with_session_id("frame-1");
    cfg.proxy = Some("none".into());
    // The desktop builds a provider per turn; the probe follows the
    // conversation across them.
    let first_turn = build_with_probe(cfg.clone(), Some(probe.clone()));
    let second_turn = build_with_probe(cfg, Some(probe));

    let system = Message::system("You are a careful research assistant. ".repeat(40));
    let mut history = vec![system, Message::user("Summarise notes.md")];
    first_turn.complete(&history, &tools()).await.unwrap();

    history.push(read_call("call-1"));
    history.push(Message::tool("call-1", "read", "three findings"));
    first_turn
        .stream(&history, &tools(), &mut NullSink)
        .await
        .unwrap();

    // Context put in front of a message that was already sent.
    let mut moved = history.clone();
    moved.insert(1, Message::user("<context>today is Monday</context>"));
    moved.push(Message::assistant("ok"));
    moved.push(Message::user("And the methods?"));
    second_turn.complete(&moved, &tools()).await.unwrap();

    let records = sink.records();
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|record| record.ok
        && record.session_id == "frame-1"
        && record.provider == "openai-compatible"
        && record.model == "model-a"
        && record.endpoint.starts_with("127.0.0.1:")));

    assert_eq!(records[0].relation, Relation::First);
    assert_eq!(records[0].verdict, Verdict::Cold);
    // One tool schema, the system prompt and the user message.
    assert_eq!(records[0].segments, 3);
    assert_eq!(records[0].input_tokens, 3_000);

    assert_eq!(records[1].relation, Relation::Extends);
    assert_eq!(records[1].request, 2);
    assert_eq!(records[1].segments, 5);
    assert_eq!(records[1].reusable_prefix_bytes, records[0].request_bytes);
    assert_eq!(records[1].reusable_from, PrefixSource::Session);
    assert_eq!(records[1].cached_input_tokens, 4_900);
    assert_eq!(records[1].output_tokens, 7);
    assert_eq!(records[1].verdict, Verdict::Hit);

    assert_eq!(records[2].relation, Relation::Diverges);
    let divergence = records[2].divergence.as_ref().expect("divergence");
    // Tool schema and system prompt still match; the inserted block does not.
    assert_eq!(divergence.segment, 2);
    assert_eq!(divergence.kind, "user");
    assert_eq!(divergence.resent_bytes, divergence.dropped_bytes);
    assert!(records[2].resent_tokens > 0);
    assert_eq!(records[2].verdict, Verdict::Miss);
}

#[tokio::test]
async fn anthropic_requests_report_cache_reads_against_the_block_prefix() {
    let response = |input: u64, cache_read: u64| {
        format!(
            r#"{{"content":[{{"type":"text","text":"ok"}}],"stop_reason":"end_turn","usage":{{"input_tokens":{input},"cache_read_input_tokens":{cache_read},"cache_creation_input_tokens":0,"output_tokens":4}}}}"#
        )
    };
    let base_url = serve(vec![
        ("application/json", response(4_000, 0)),
        ("application/json", response(6_000, 0)),
    ])
    .await;
    let sink = SharedSink::default();
    let probe = Arc::new(CacheProbe::new(sink.clone()));
    let mut cfg =
        ProviderConfig::anthropic(&base_url, "sk-test", "claude-test").with_session_id("frame-2");
    cfg.proxy = Some("none".into());
    let provider = build_with_probe(cfg, Some(probe));

    let system = Message::system("You are a careful research assistant. ".repeat(40));
    let mut history = vec![system, Message::user("Summarise notes.md")];
    provider.complete(&history, &tools()).await.unwrap();
    history.push(read_call("call-1"));
    history.push(Message::tool("call-1", "read", "three findings"));
    // Merged on the wire into the message that holds the tool result.
    history.push(Message::user("Also list the open questions."));
    provider.complete(&history, &tools()).await.unwrap();

    let records = sink.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].provider, "anthropic");
    // Tool schema, system prompt, user text.
    assert_eq!(records[0].segments, 3);
    assert_eq!(records[1].relation, Relation::Extends);
    // Adds the tool_use, tool_result and text blocks.
    assert_eq!(records[1].segments, 6);
    assert_eq!(records[1].reusable_prefix_bytes, records[0].request_bytes);
    // The whole first request is reusable and nothing came from cache.
    assert!(records[1].expected_cached_tokens >= 1_024);
    assert_eq!(records[1].cached_input_tokens, 0);
    assert_eq!(records[1].verdict, Verdict::Miss);
}
