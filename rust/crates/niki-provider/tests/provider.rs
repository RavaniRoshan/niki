//! Provider adapters against a std-only mock server: no test reaches a live
//! model provider.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use niki_provider::error::ProviderError;
use niki_provider::openai::ToolCallAssembler;
use niki_provider::{
    AnthropicProvider, ChatRequest, Message, OpenAiProvider, Provider, ReasoningEffort,
    RetryPolicy, StopKind, StopReason, StreamEvent, ToolSpec, Usage,
};

struct MockResponse {
    status: u16,
    body: String,
    content_type: &'static str,
    headers: String,
}

impl MockResponse {
    fn sse(body: &str) -> Self {
        Self {
            status: 200,
            body: body.to_owned(),
            content_type: "text/event-stream",
            headers: String::new(),
        }
    }

    fn status(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            content_type: "application/json",
            headers: String::new(),
        }
    }
}

/// Serve each response to one connection, in order, then close the listener.
struct MockServer {
    addr: SocketAddr,
    handle: thread::JoinHandle<Vec<String>>,
}

impl MockServer {
    fn start(responses: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                requests.push(read_request(&mut reader));

                let mut stream = stream;
                let response_head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Type: {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    response.status,
                    reason(response.status),
                    response.content_type,
                    response.headers,
                    response.body.len()
                );
                let _ = stream.write_all(response_head.as_bytes());
                let _ = stream.write_all(response.body.as_bytes());
                let _ = stream.flush();
            }
            requests
        });
        Self { addr, handle }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(self) -> Vec<String> {
        self.handle.join().expect("server thread")
    }
}

fn read_request(reader: &mut BufReader<TcpStream>) -> String {
    let mut head = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        head.push_str(&line);
        if line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut body = vec![0u8; length];
    let _ = reader.read_exact(&mut body);
    format!("{head}\n{}", String::from_utf8_lossy(&body))
}

/// Serve one SSE response whose body is cut short, then listen for `quiet` for
/// a retry.
///
/// A client that retried after the first event would open a second connection
/// in that window; the returned count makes the retry visible.
fn start_truncated_stream(quiet: Duration) -> (SocketAddr, thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("first connection");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let _ = read_request(&mut reader);

        let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len() + 64
        );
        stream.write_all(head.as_bytes()).expect("head");
        stream.write_all(body.as_bytes()).expect("body");
        stream.flush().expect("flush");
        // Close before the declared length so the body ends in a transport
        // error, which is the failure a mid-stream retry would have to handle.
        drop(stream);

        listener.set_nonblocking(true).expect("nonblocking");
        let deadline = Instant::now() + quiet;
        let mut requests = 1;
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut extra, _)) => {
                    requests += 1;
                    extra.set_nonblocking(false).expect("blocking");
                    extra
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .expect("read timeout");
                    let mut reader = BufReader::new(extra.try_clone().expect("clone"));
                    let _ = read_request(&mut reader);
                    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"duplicate\"},\"finish_reason\":\"stop\"}]}\n\n";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = extra.write_all(head.as_bytes());
                    let _ = extra.write_all(body.as_bytes());
                    let _ = extra.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        requests
    });
    (addr, handle)
}

/// Serve one SSE response in timed parts, keeping the declared length so the
/// client sees one valid body arriving in pieces.
fn start_timed_stream(parts: Vec<(Duration, String)>) -> (SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("connection");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let _ = read_request(&mut reader);
        let total: usize = parts.iter().map(|(_, part)| part.len()).sum();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).expect("head");
        stream.flush().expect("flush");
        for (delay, part) in parts {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            if stream.write_all(part.as_bytes()).is_err() {
                break;
            }
            let _ = stream.flush();
        }
    });
    (addr, handle)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    }
}

fn fast_retry(attempts: u32) -> RetryPolicy {
    RetryPolicy {
        attempts,
        base_delay_ms: 1,
        rate_limit_delay_ms: 1,
    }
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "test-model".to_owned(),
        system: "be brief".to_owned(),
        messages: vec![Message::user("hi")],
        tools: vec![ToolSpec {
            name: "read_file".to_owned(),
            description: "read a file".to_owned(),
            schema: serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        }],
        max_tokens: 64,
        reasoning_effort: None,
    }
}

async fn collect(
    stream: impl futures_util::Stream<Item = Result<StreamEvent, ProviderError>>,
) -> Vec<StreamEvent> {
    let events: Vec<_> = stream.collect().await;
    events
        .into_iter()
        .map(|event| event.expect("no provider error"))
        .collect()
}

#[tokio::test]
async fn openai_streams_text_then_done() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" world\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events = collect(provider.stream(request())).await;

    assert_eq!(
        events,
        vec![
            StreamEvent::TextDelta("Hello".to_owned()),
            StreamEvent::TextDelta(" world".to_owned()),
            StreamEvent::Done(StopReason::EndTurn),
            // The usage chunk follows the finish reason; ending the stream at
            // `Done` would drop it.
            StreamEvent::Usage(Usage {
                input_tokens: 7,
                output_tokens: 2,
            }),
        ]
    );
    let requests = server.requests();
    assert!(requests[0].contains("POST /chat/completions"));
    assert!(requests[0].contains("\"stream_options\":{\"include_usage\":true}"));
}

#[tokio::test]
async fn openai_a_stream_that_closes_without_a_finish_is_an_error() {
    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n";
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", fast_retry(1)).expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;

    assert_eq!(
        events[0].as_ref().expect("first event"),
        &StreamEvent::TextDelta("partial".to_owned())
    );
    assert!(
        matches!(
            events[1],
            Err(ProviderError::Stream {
                retryable: true,
                ..
            })
        ),
        "a stream that ends before the model finished must fail, got {:?}",
        events[1]
    );
    assert_eq!(events.len(), 2);
}

#[tokio::test]
async fn openai_a_done_marker_without_a_finish_reason_is_an_error() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", fast_retry(1)).expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;

    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(
        events[0].as_ref().expect("first event"),
        &StreamEvent::TextDelta("partial".to_owned())
    );
    assert!(
        matches!(
            events[1],
            Err(ProviderError::Stream {
                retryable: true,
                ..
            })
        ),
        "a [DONE] without a finish reason must fail, got {:?}",
        events[1]
    );
}

#[tokio::test]
async fn openai_an_empty_response_is_an_error_not_a_finished_turn() {
    let server = MockServer::start(vec![MockResponse::sse("")]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", fast_retry(1)).expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;

    assert_eq!(events.len(), 1, "{events:?}");
    assert!(
        matches!(
            events[0],
            Err(ProviderError::Stream {
                retryable: true,
                ..
            })
        ),
        "an empty response body is not a completed turn, got {:?}",
        events[0]
    );
}

#[tokio::test]
async fn usage_repeated_across_frames_is_reported_once() {
    // Groq's shape: the finish chunk carries the request's totals (and a copy
    // under `x_groq`), and the `include_usage` chunk repeats them.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":77,\"completion_tokens\":42},",
        "\"x_groq\":{\"usage\":{\"prompt_tokens\":77,\"completion_tokens\":42}}}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":77,\"completion_tokens\":42}}\n\n",
        "data: [DONE]\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events = collect(provider.stream(request())).await;

    assert_eq!(
        events,
        vec![
            StreamEvent::TextDelta("hi".to_owned()),
            StreamEvent::Done(StopReason::EndTurn),
            StreamEvent::Usage(Usage {
                input_tokens: 77,
                output_tokens: 42,
            }),
        ]
    );
}

#[tokio::test]
async fn an_error_frame_in_the_stream_is_a_stream_error() {
    // Groq's shape when the model writes a call its schema refuses: a
    // started stream, then an `event: error` frame with the reason.
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        "event: error\n",
        "data: {\"error\":{\"message\":\"Tool call validation failed: parameters for tool read_file did not match schema\",",
        "\"type\":\"invalid_request_error\",\"code\":\"tool_use_failed\",\"status_code\":400}}\n\n",
    );
    let refusal = "data: {\"error\":{\"message\":\"the model is not available\",\"code\":400}}\n\n";
    let server = MockServer::start(vec![MockResponse::sse(body), MockResponse::sse(refusal)]);
    let provider = OpenAiProvider::new("groq", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;
    match events.as_slice() {
        [
            Err(ProviderError::Stream {
                provider,
                message,
                retryable,
            }),
        ] => {
            assert_eq!(provider, "groq");
            assert!(
                message.starts_with("Tool call validation failed"),
                "{message}"
            );
            assert!(
                *retryable,
                "the model may write the call correctly next time"
            );
        }
        other => panic!("expected one stream error, got {other:?}"),
    }

    let events: Vec<_> = provider.stream(request()).collect().await;
    assert!(
        matches!(
            events.as_slice(),
            [Err(ProviderError::Stream {
                retryable: false,
                ..
            })]
        ),
        "a 400 in the frame is the server's answer: {events:?}"
    );

    // Groq's frame for output it could not parse names no code we know, but
    // carries the refused text, so the model gets another try.
    let unparsed = concat!(
        "event: error\n",
        "data: {\"error\":{\"message\":\"Parsing failed. The model generated output that could not be parsed.\",",
        "\"type\":\"invalid_request_error\",\"failed_generation\":\"<|channel|>commentary\"}}\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(unparsed)]);
    let provider = OpenAiProvider::new("groq", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");
    let events: Vec<_> = provider.stream(request()).collect().await;
    assert!(
        matches!(
            events.as_slice(),
            [Err(ProviderError::Stream {
                retryable: true,
                ..
            })]
        ),
        "{events:?}"
    );
}

#[tokio::test]
async fn openai_assembles_tool_call_fragments() {
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\": \\\"a.txt\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let mut assembler = ToolCallAssembler::default();
    let mut done = None;
    let mut stream = provider.stream(request());
    while let Some(event) = stream.next().await {
        match event.expect("no provider error") {
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
            } => assembler.push(index, id, name, &arguments),
            StreamEvent::Done(reason) => done = Some(reason),
            _ => {}
        }
    }
    let _ = server.requests();

    assert_eq!(done, Some(StopReason::ToolUse));
    let calls = assembler.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].name, "read_file");
    let parsed: serde_json::Value = serde_json::from_str(&calls[0].arguments).expect("valid json");
    assert_eq!(parsed["path"], "a.txt");
}

#[tokio::test]
async fn openai_retries_a_429_then_succeeds() {
    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
    let server = MockServer::start(vec![
        MockResponse::status(429, "{\"error\":\"slow down\"}"),
        MockResponse::sse(body),
    ]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", fast_retry(2)).expect("provider");

    let events = collect(provider.stream(request())).await;
    let requests = server.requests();

    assert!(matches!(events[0], StreamEvent::TextDelta(_)));
    assert!(matches!(events.last(), Some(StreamEvent::Done(_))));
    assert_eq!(requests.len(), 2, "one retry means two requests");
}

#[tokio::test]
async fn openai_retries_two_503s_then_streams_once() {
    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
    let server = MockServer::start(vec![
        MockResponse::status(503, "{\"error\":\"unavailable\"}"),
        MockResponse::status(503, "{\"error\":\"unavailable\"}"),
        MockResponse::sse(body),
    ]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", fast_retry(3)).expect("provider");

    let events = collect(provider.stream(request())).await;
    let requests = server.requests();

    assert_eq!(requests.len(), 3, "two retries mean three requests");
    assert_eq!(
        events,
        vec![
            StreamEvent::TextDelta("ok".to_owned()),
            StreamEvent::Done(StopReason::EndTurn),
        ],
        "the successful attempt is streamed once, with no duplicated text"
    );
}

#[tokio::test]
async fn a_json_error_body_is_shown_as_its_message() {
    let server = MockServer::start(vec![MockResponse::status(
        400,
        "{\"error\":{\"message\":\"Rate limit reached on tokens per day (TPD). Please try again in 8m27.6s.\",\"type\":\"tokens\",\"code\":\"rate_limit_exceeded\"}}",
    )]);
    let provider = OpenAiProvider::new("groq", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;
    let error = events[0].as_ref().expect_err("an error");
    assert_eq!(
        error.to_string(),
        "groq returned HTTP 400: Rate limit reached on tokens per day (TPD). Please try again in 8m27.6s."
    );
}

#[tokio::test]
async fn a_problem_body_is_shown_as_its_detail() {
    // NVIDIA's answer for a retired model.
    let server = MockServer::start(vec![MockResponse::status(
        410,
        "{\"type\":\"about:blank\",\"title\":\"Gone\",\"status\":410,\"detail\":\"The model 'nvidia/llama-3.3-nemotron-super-49b-v1' has reached its end of life on 2026-08-26T09:00:00Z and is no longer available.\"}",
    )]);
    let provider = OpenAiProvider::new("nvidia", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;
    let error = events[0].as_ref().expect_err("an error");
    assert_eq!(
        error.to_string(),
        "nvidia returned HTTP 410: The model 'nvidia/llama-3.3-nemotron-super-49b-v1' has reached its end of life on 2026-08-26T09:00:00Z and is no longer available."
    );
}

#[tokio::test]
async fn openai_reports_a_400_with_provider_and_status() {
    let server = MockServer::start(vec![MockResponse::status(400, "{\"error\":\"bad model\"}")]);
    let provider = OpenAiProvider::new("groq", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;
    let requests = server.requests();

    match &events[0] {
        Err(ProviderError::Http {
            provider,
            status,
            body,
        }) => {
            assert_eq!(provider, "groq");
            assert_eq!(*status, 400);
            assert!(body.contains("bad model"));
        }
        other => panic!("expected an HTTP error, got {other:?}"),
    }
    assert_eq!(events.len(), 1, "a permanent failure is not retried");
    assert_eq!(requests.len(), 1, "a 400 is sent exactly once");
}

#[tokio::test]
async fn anthropic_streams_text_tool_use_and_usage() {
    let body = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":0}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me \"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"look.\"}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\" \\\"a.txt\\\"}\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":9}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let server = MockServer::start(vec![MockResponse::sse(body)]);
    let provider = AnthropicProvider::new(
        "anthropic",
        server.url(),
        "k",
        RetryPolicy::default_policy(),
    )
    .expect("provider");

    let events = collect(provider.stream(request())).await;
    let requests = server.requests();

    assert_eq!(events[0], StreamEvent::TextDelta("Let me ".to_owned()));
    assert_eq!(events[1], StreamEvent::TextDelta("look.".to_owned()));
    assert_eq!(
        events[2],
        StreamEvent::ToolCallDelta {
            index: 1,
            id: Some("toolu_1".to_owned()),
            name: Some("read_file".to_owned()),
            arguments: String::new(),
        }
    );
    let mut assembler = ToolCallAssembler::default();
    for event in &events {
        if let StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments,
        } = event
        {
            assembler.push(*index, id.clone(), name.clone(), arguments);
        }
    }
    let calls = assembler.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, "{\"path\": \"a.txt\"}");
    assert!(events.contains(&StreamEvent::Usage(niki_provider::Usage {
        input_tokens: 11,
        output_tokens: 9,
    })));
    assert_eq!(events.last(), Some(&StreamEvent::Done(StopReason::ToolUse)));
    assert!(requests[0].contains("POST /v1/messages"));
    assert!(requests[0].contains("anthropic-version: 2023-06-01"));
}

#[tokio::test]
async fn a_failure_after_the_first_event_is_not_retried() {
    let (addr, server) = start_truncated_stream(Duration::from_millis(250));
    let provider = OpenAiProvider::new("mock", format!("http://{addr}"), "k", fast_retry(3))
        .expect("provider");

    let events: Vec<_> = provider.stream(request()).collect().await;

    assert_eq!(
        events[0].as_ref().expect("first event"),
        &StreamEvent::TextDelta("partial".to_owned())
    );
    assert!(
        matches!(events[1], Err(ProviderError::Transport { .. })),
        "a cut body is a transport failure, got {:?}",
        events[1]
    );
    assert_eq!(events.len(), 2, "no event follows the failure");
    assert_eq!(
        server.join().expect("server thread"),
        1,
        "a stream that already yielded an event is not retried"
    );
}

/// Serve one SSE response that never declares its end: the declared length
/// exceeds what is written, so the client waits on the open body until it
/// stops receiving bytes.
fn start_stalled_stream(
    parts: Vec<(Duration, String)>,
    hold: Duration,
) -> (SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("connection");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let _ = read_request(&mut reader);
        let total: usize = parts.iter().map(|(_, part)| part.len()).sum::<usize>() + 1024;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).expect("head");
        stream.flush().expect("flush");
        for (delay, part) in parts {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            if stream.write_all(part.as_bytes()).is_err() {
                return;
            }
            let _ = stream.flush();
        }
        thread::sleep(hold);
    });
    (addr, handle)
}

/// S09: reasoning fields never reach the event stream, heartbeats keep a
/// slow stream alive past the inactivity bound, and every tool-call fragment
/// in one frame lands in the assembler exactly once.
#[tokio::test]
async fn s09_provider_bridge_reasoning_heartbeat_and_tool_chunks() {
    // Wide margin on a loaded runner: each gap stays well under the bound
    // while the total stream outlasts it, so keep-alive handling is exercised.
    let gap = Duration::from_millis(150);
    let parts = vec![
        (Duration::ZERO, ": keep-alive\n\n".to_owned()),
        (gap, ": ping\n\n".to_owned()),
        (
            gap,
            concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\",",
                "\"reasoning_content\":\"private chain of thought\",\"reasoning\":\"private summary\",",
                "\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",",
                "\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n"
            )
            .to_owned(),
        ),
        (gap, ": keep-alive\n\n".to_owned()),
        (
            gap,
            concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[",
                "{\"index\":0,\"function\":{\"arguments\":\" \\\"a.txt\\\"}\"}},",
                "{\"index\":1,\"id\":\"call_2\",\"function\":{\"name\":\"list_dir\",",
                "\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]}}]}\n\n"
            )
            .to_owned(),
        ),
        (gap, ": keep-alive\n\n".to_owned()),
        (
            gap,
            concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],",
                "\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":5}}\n\n"
            )
            .to_owned(),
        ),
        (gap, "data: [DONE]\n\n".to_owned()),
    ];
    let total_delay: Duration = parts.iter().map(|(delay, _)| *delay).sum();
    let (addr, server) = start_timed_stream(parts);
    let provider = OpenAiProvider::new(
        "mock",
        format!("http://{addr}"),
        "k",
        RetryPolicy::default_policy(),
    )
    .expect("provider")
    .with_inactivity_timeout(Duration::from_millis(800));

    let started = Instant::now();
    let events: Vec<_> = provider
        .stream(request())
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .map(|event| event.expect("no provider error"))
        .collect();
    let elapsed = started.elapsed();
    server.join().expect("server thread");

    assert!(
        elapsed >= total_delay && elapsed < Duration::from_secs(5),
        "stream took {elapsed:?} over {total_delay:?} of gaps"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::TextDelta(_))),
        "reasoning and empty content must not become public text: {events:?}"
    );
    let receipt = format!("{events:?}");
    assert!(!receipt.contains("private"), "{receipt}");
    let mut assembler = ToolCallAssembler::default();
    for event in &events {
        if let StreamEvent::ToolCallDelta {
            index,
            id,
            name,
            arguments,
        } = event
        {
            assembler.push(*index, id.clone(), name.clone(), arguments);
        }
    }
    let calls = assembler.finish();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, "{\"path\": \"a.txt\"}");
    assert_eq!(calls[1].id, "call_2");
    assert_eq!(calls[1].name, "list_dir");
    assert_eq!(calls[1].arguments, "{\"path\":\".\"}");
    assert!(events.contains(&StreamEvent::Done(StopReason::ToolUse)));
    assert!(events.contains(&StreamEvent::Usage(Usage {
        input_tokens: 12,
        output_tokens: 5,
    })));
}

/// S09: a stream that stops sending bytes (even with heartbeats before) fails
/// after the inactivity bound instead of hanging forever.
#[tokio::test]
async fn s09_silent_stream_is_bounded_by_inactivity() {
    let parts = vec![
        (Duration::ZERO, ": heartbeat\n\n".to_owned()),
        (
            Duration::from_millis(20),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n".to_owned(),
        ),
    ];
    let (addr, server) = start_stalled_stream(parts, Duration::from_millis(1200));
    let provider = OpenAiProvider::new(
        "mock",
        format!("http://{addr}"),
        "k",
        RetryPolicy::default_policy(),
    )
    .expect("provider")
    .with_inactivity_timeout(Duration::from_millis(500));

    let started = Instant::now();
    let events: Vec<_> = provider.stream(request()).collect().await;
    let elapsed = started.elapsed();
    server.join().expect("server thread");

    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(
        events[0].as_ref().expect("first event"),
        &StreamEvent::TextDelta("hi".to_owned())
    );
    match &events[1] {
        Err(ProviderError::Stream {
            message, retryable, ..
        }) => {
            assert!(message.contains("silent"), "{message}");
            assert!(message.contains("500ms"), "{message}");
            assert!(*retryable);
        }
        other => panic!("expected an inactivity stream error, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_millis(1000),
        "the inactivity bound did not fire promptly: {elapsed:?}"
    );
}

/// S10: a 429 carrying a short `Retry-After` is retried once, then a stream
/// that ends without a finish reason fails without hiding a retry or fallback,
/// keeping the partial text the stream already sent.
#[tokio::test]
async fn s10_429_then_truncated_stream_is_bounded_and_not_retried() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        let (mut stream, _) = listener.accept().expect("first connection");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        requests.push(read_request(&mut reader));
        let body = "{\"error\":\"slow down\"}";
        let head = format!(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("429");
        stream.flush().expect("flush");
        drop(stream);

        let (mut stream, _) = listener.accept().expect("second connection");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        requests.push(read_request(&mut reader));
        let body =
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half an answer\"}}]}\n\n";
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("head");
        stream.write_all(body.as_bytes()).expect("body");
        stream.flush().expect("flush");
        drop(stream);

        listener.set_nonblocking(true).expect("nonblocking");
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut extra = 0usize;
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    extra += 1;
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let _ = read_request(&mut reader);
                    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fallback\"},\"finish_reason\":\"stop\"}]}\n\n";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        (requests, extra)
    });

    let provider = OpenAiProvider::new(
        "mock",
        format!("http://{addr}"),
        "k",
        RetryPolicy {
            attempts: 3,
            base_delay_ms: 1,
            rate_limit_delay_ms: 5_000,
        },
    )
    .expect("provider");

    let started = Instant::now();
    let events: Vec<_> = provider.stream(request()).collect().await;
    let elapsed = started.elapsed();
    let (requests, extra) = handle.join().expect("server thread");

    assert_eq!(
        requests.len(),
        2,
        "the 429 is retried once and the truncated stream is not retried"
    );
    assert_eq!(extra, 0, "nothing retried or fell back after partial text");
    assert!(
        elapsed < Duration::from_secs(2),
        "Retry-After: 0 should not wait the 5s rate-limit fallback: {elapsed:?}"
    );
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(
        events[0].as_ref().expect("first event"),
        &StreamEvent::TextDelta("half an answer".to_owned())
    );
    assert!(
        matches!(
            events[1],
            Err(ProviderError::Stream {
                retryable: true,
                ..
            })
        ),
        "{:?}",
        events[1]
    );
}

#[tokio::test]
async fn sse_decoder_handles_frames_split_across_chunks() {
    use niki_provider::sse::SseDecoder;

    let mut decoder = SseDecoder::default();
    decoder.push("event: a\ndata: {\"x\":1}\n\ndata: sec");
    assert_eq!(
        decoder.next_event(),
        Some(niki_provider::sse::SseEvent {
            event: Some("a".to_owned()),
            data: "{\"x\":1}".to_owned(),
        })
    );
    assert_eq!(decoder.next_event(), None);
    decoder.push("ond\n\n");
    assert_eq!(
        decoder.next_event(),
        Some(niki_provider::sse::SseEvent {
            event: None,
            data: "second".to_owned(),
        })
    );
}

// ---- images -------------------------------------------------------------

/// A 2×1 PNG: the signature and the IHDR chunk the parser reads.
fn png_2x1() -> niki_provider::Image {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&2u32.to_be_bytes());
    bytes.extend_from_slice(&1u32.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    niki_provider::Image::from_bytes("shot.png", bytes).expect("png")
}

/// The JSON body of the one request `request` holds.
fn body_of(request: &str) -> serde_json::Value {
    let (_, body) = request
        .split_once("\r\n\r\n\n")
        .expect("a blank line separates head and body");
    serde_json::from_str(body.trim()).expect("json body")
}

fn openai_body_for(messages: Vec<Message>) -> serde_json::Value {
    let server = MockServer::start(vec![MockResponse::sse(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
    )]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");
    let mut request = request();
    request.messages = messages;
    let _ = futures_executor_block_on(provider.stream(request));
    let requests = server.requests();
    body_of(&requests[0])
}

fn anthropic_body_for(messages: Vec<Message>) -> serde_json::Value {
    let server = MockServer::start(vec![MockResponse::sse(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
    )]);
    let provider = AnthropicProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");
    let mut request = request();
    request.messages = messages;
    let _ = futures_executor_block_on(provider.stream(request));
    let requests = server.requests();
    body_of(&requests[0])
}

/// Drain a provider stream on a throwaway runtime, so the mock's socket closes.
fn futures_executor_block_on(
    stream: impl futures_util::Stream<Item = Result<StreamEvent, ProviderError>> + Send + 'static,
) -> Vec<Result<StreamEvent, ProviderError>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(stream.collect())
}

#[test]
fn reasoning_effort_is_sent_only_when_set_for_both_wire_formats() {
    let reply = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n";
    let server = MockServer::start(vec![
        MockResponse::sse(reply),
        MockResponse::sse(reply),
        MockResponse::sse(reply),
        MockResponse::sse(reply),
    ]);
    let openai = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");
    let anthropic =
        AnthropicProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
            .expect("provider");

    let _ = futures_executor_block_on(openai.stream(request()));
    let mut high = request();
    high.reasoning_effort = Some(ReasoningEffort::High);
    let _ = futures_executor_block_on(openai.stream(high));
    let _ = futures_executor_block_on(anthropic.stream(request()));
    let mut medium = request();
    medium.reasoning_effort = Some(ReasoningEffort::Medium);
    let _ = futures_executor_block_on(anthropic.stream(medium));

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    let default_openai = body_of(&requests[0]);
    assert!(default_openai.get("reasoning_effort").is_none());
    let effort_openai = body_of(&requests[1]);
    assert_eq!(effort_openai["reasoning_effort"], "high");
    let default_anthropic = body_of(&requests[2]);
    assert!(default_anthropic.get("output_config").is_none());
    let effort_anthropic = body_of(&requests[3]);
    assert_eq!(effort_anthropic["output_config"]["effort"], "medium");
}

#[test]
fn stop_kind_classifies_every_reason_a_turn_can_end_with() {
    assert_eq!(StopKind::from(StopReason::EndTurn), StopKind::Normal);
    assert_eq!(
        StopKind::from(StopReason::ToolUse),
        StopKind::ToolContinuation
    );
    assert_eq!(StopKind::from(StopReason::MaxTokens), StopKind::OutputLimit);
    assert_eq!(
        StopKind::from(StopReason::Other("cancelled".to_owned())),
        StopKind::Cancelled
    );
    assert_eq!(
        StopKind::from(StopReason::Other("step limit 6 reached".to_owned())),
        StopKind::StepLimit
    );
    assert_eq!(
        StopKind::from(StopReason::Other("something else".to_owned())),
        StopKind::Unknown
    );
}

#[test]
fn stop_kind_labels_match_the_wire_vocabulary() {
    assert_eq!(StopKind::Normal.label(), "end_turn");
    assert_eq!(StopKind::ToolContinuation.label(), "tool_use");
    assert_eq!(StopKind::OutputLimit.label(), "max_tokens");
    assert_eq!(StopKind::Cancelled.label(), "cancelled");
    assert_eq!(StopKind::StepLimit.label(), "step_limit");
    assert_eq!(StopKind::Unknown.label(), "other");
}

#[test]
fn step_limit_classification_survives_a_reworded_limit_message() {
    let kind = StopKind::from(StopReason::Other(
        "the turn reached its step budget".to_owned(),
    ));
    assert_ne!(kind, StopKind::StepLimit, "renaming is a behavior change");
}

#[test]
fn a_text_only_message_keeps_its_plain_string_content() {
    let body = openai_body_for(vec![Message::user("hi")]);
    assert_eq!(body["messages"][1]["content"], serde_json::json!("hi"));
    assert!(
        body["messages"].as_array().expect("messages").len() == 2,
        "system plus one user message"
    );
}

#[test]
fn anthropic_sends_an_image_block_beside_the_text() {
    let body = anthropic_body_for(vec![Message::user_with_images(
        "what is this",
        vec![png_2x1()],
    )]);
    let blocks = body["messages"][0]["content"].as_array().expect("blocks");
    assert_eq!(
        blocks[0],
        serde_json::json!({"type": "text", "text": "what is this"})
    );
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["source"]["type"], "base64");
    assert_eq!(blocks[1]["source"]["media_type"], "image/png");
    assert_eq!(blocks[1]["source"]["data"], png_2x1().base64());
}

#[test]
fn openai_sends_an_image_url_part_and_no_string_content() {
    let body = openai_body_for(vec![Message::user_with_images(
        "what is this",
        vec![png_2x1()],
    )]);
    let parts = body["messages"][1]["content"].as_array().expect("parts");
    assert_eq!(
        parts[0],
        serde_json::json!({"type": "text", "text": "what is this"})
    );
    assert_eq!(parts[1]["type"], "image_url");
    assert!(
        parts[1]["image_url"]["url"]
            .as_str()
            .expect("url")
            .starts_with("data:image/png;base64,")
    );
}

#[test]
fn an_openai_tool_image_follows_as_a_user_message() {
    let call = niki_provider::ToolCall {
        id: "call-1".to_owned(),
        name: "read_file".to_owned(),
        arguments: "{}".to_owned(),
    };
    let body = openai_body_for(vec![Message::tool_result_with_images(
        &call,
        "shot.png",
        vec![png_2x1()],
    )]);
    assert_eq!(body["messages"][1]["role"], "tool");
    assert_eq!(body["messages"][2]["role"], "user");
    assert_eq!(body["messages"][2]["content"][1]["type"], "image_url");
}

#[test]
fn anthropic_puts_a_tool_image_inside_the_result_block() {
    let call = niki_provider::ToolCall {
        id: "call-1".to_owned(),
        name: "read_file".to_owned(),
        arguments: "{}".to_owned(),
    };
    let body = anthropic_body_for(vec![Message::tool_result_with_images(
        &call,
        "shot.png",
        vec![png_2x1()],
    )]);
    let content = &body["messages"][0]["content"][0];
    assert_eq!(content["type"], "tool_result");
    assert_eq!(content["content"][1]["type"], "image");
}

#[tokio::test]
async fn a_response_that_refuses_images_becomes_one_sentence_naming_the_model() {
    let server = MockServer::start(vec![MockResponse::status(
        400,
        "{\"error\":\"this model does not support image input\"}",
    )]);
    let provider = OpenAiProvider::new("mock", server.url(), "k", RetryPolicy::default_policy())
        .expect("provider");
    let mut request = request();
    request.model = "small-model".to_owned();
    request.messages = vec![Message::user_with_images("look", vec![png_2x1()])];

    let events: Vec<_> = provider.stream(request).collect().await;

    let error = events
        .iter()
        .find_map(|event| event.as_ref().err())
        .expect("one error");
    let text = error.to_string();
    assert!(text.contains("does not accept image input"), "{text}");
    assert!(text.contains("small-model"), "{text}");
}

#[test]
fn anthropic_marks_the_system_the_tools_and_the_newest_block_for_caching() {
    let call = niki_provider::ToolCall {
        id: "call-1".to_owned(),
        name: "read_file".to_owned(),
        arguments: "{}".to_owned(),
    };
    let body = anthropic_body_for(vec![
        Message::user("read it"),
        Message {
            role: niki_provider::Role::Assistant,
            content: String::new(),
            images: Vec::new(),
            tool_calls: vec![call.clone()],
            tool_call_id: None,
        },
        Message::tool_result(&call, "contents"),
    ]);
    let ephemeral = serde_json::json!({"type": "ephemeral"});
    assert_eq!(body["system"][0]["text"], "be brief");
    assert_eq!(body["system"][0]["cache_control"], ephemeral);
    let tools = body["tools"].as_array().expect("tools");
    assert_eq!(tools.last().expect("a tool")["cache_control"], ephemeral);
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[2]["content"][0]["cache_control"], ephemeral);
    assert!(
        messages[0]["content"][0].get("cache_control").is_none(),
        "only the newest block is a breakpoint"
    );
}

#[test]
fn context_overflow_answers_are_recognised_across_vendors() {
    let http = |status: u16, body: &str| ProviderError::Http {
        provider: "p".to_owned(),
        status,
        body: body.to_owned(),
    };
    for (status, body) in [
        (400, "prompt is too long: 210000 tokens > 200000 maximum"),
        (
            400,
            "This model's maximum context length is 128000 tokens. Please reduce the length of the messages.",
        ),
        (400, "{\"error\":{\"code\":\"context_length_exceeded\"}}"),
        (
            413,
            "Request too large for model llama-3.3-70b on tokens per minute",
        ),
    ] {
        assert!(http(status, body).is_context_overflow(), "{status} {body}");
    }
    assert!(!http(400, "invalid api key").is_context_overflow());
    assert!(!http(500, "maximum context length").is_context_overflow());
    assert!(
        !ProviderError::Transport {
            provider: "p".to_owned(),
            detail: "reset".to_owned()
        }
        .is_context_overflow()
    );
}
