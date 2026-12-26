//! A small server for the tests. It can also answer in ways that a real server never does.
#![allow(dead_code, reason = "each test file uses another part")]

pub mod real;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lobsterdb::{Client, Options};
use rustls::{
    HandshakeKind, NamedGroup, ProtocolVersion, ServerConfig, ServerConnection, StreamOwned,
};

pub const TOKEN: &str = "test-only-token-7d1f";
pub const CHECK: &str = "Lobster-Request-Check";

pub const EMPTY_QUERY: &str = concat!(
    r#"{"columns":[],"types":[],"rows":[],"#,
    r#""stats":{"plan":"scan","rows":0,"scanned":0,"truncated":false,"elapsed_us":1}}"#,
);
pub const SAVED: &str = r#"{"committed":true,"inserted_ids":[],"change":7}"#;

/// A request as it came.
#[derive(Clone)]
pub struct Request {
    /// Starts with 1, and counts the requests of all connections.
    pub number: usize,
    pub connection: usize,
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// Fails when the header is there more than once.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(other, _)| other.eq_ignore_ascii_case(name));
        let first = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} is there twice");
        first
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

/// What the server sends back.
#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Replaces the complete answer.
    raw: Option<Vec<u8>>,
    /// The most bytes of one write, and the time after it.
    pieces: Option<(usize, Duration)>,
    delay: Duration,
    is_last: bool,
}

impl Reply {
    pub fn new(request: &Request, status: u16, kind: &str, body: impl Into<Vec<u8>>) -> Self {
        let mut headers = vec![
            ("Content-Type".to_owned(), kind.to_owned()),
            ("Lobster-Api-Version".to_owned(), "1".to_owned()),
            ("Lobster-Request-Id".to_owned(), format!("{:032x}", request.number)),
        ];
        if let Some(check) = request.header(CHECK) {
            headers.push((CHECK.to_owned(), check.to_owned()));
        }
        Reply {
            status,
            headers,
            body: body.into(),
            raw: None,
            pieces: None,
            delay: Duration::ZERO,
            is_last: false,
        }
    }

    pub fn json(request: &Request, body: impl Into<Vec<u8>>) -> Self {
        Self::new(request, 200, "application/json", body)
    }

    /// An error of the API. The message must never be in the text of an error of the client.
    pub fn error(request: &Request, status: u16, code: &str) -> Self {
        let body = format!(r#"{{"error":{{"code":"{code}","message":"private text"}}}}"#);
        Self::new(request, status, "application/json", body)
    }

    /// Exactly these bytes, and then the end of the connection.
    pub fn raw(request: &Request, bytes: impl Into<Vec<u8>>) -> Self {
        Reply { raw: Some(bytes.into()), is_last: true, ..Self::json(request, "") }
    }

    /// Only the end of the connection.
    pub fn nothing(request: &Request) -> Self {
        Self::raw(request, "")
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    pub fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(other, _)| !other.eq_ignore_ascii_case(name));
        self
    }

    pub fn in_pieces(mut self, size: usize, pause: Duration) -> Self {
        self.pieces = Some((size, pause));
        self
    }

    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Closes the connection after the answer, without a warning in the headers.
    pub fn then_close(mut self) -> Self {
        self.is_last = true;
        self
    }

    /// Keeps the connection open after an answer from [`Reply::raw`].
    pub fn then_stay(mut self) -> Self {
        self.is_last = false;
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        if let Some(raw) = &self.raw {
            return raw.clone();
        }
        let mut head = format!("HTTP/1.1 {} Text\r\n", self.status);
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        let has_length = self.headers.iter().any(|(name, _)| {
            name.eq_ignore_ascii_case("content-length")
                || name.eq_ignore_ascii_case("transfer-encoding")
        });
        if !has_length {
            head.push_str(&format!("Content-Length: {}\r\n", self.body.len()));
        }
        [head.as_bytes(), b"\r\n", &self.body].concat()
    }

    /// Returns false when the connection must end.
    fn send(&self, stream: &mut dyn Stream) -> bool {
        thread::sleep(self.delay);
        let bytes = self.bytes();
        let (size, pause) = self.pieces.unwrap_or((usize::MAX, Duration::ZERO));
        for piece in bytes.chunks(size) {
            if stream.write_all(piece).and_then(|()| stream.flush()).is_err() {
                return false;
            }
            thread::sleep(pause);
        }
        !self.is_last
    }
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

/// What the server saw of a finished TLS handshake.
#[derive(Clone, Debug)]
pub struct Handshake {
    pub name: Option<String>,
    pub protocol: Option<Vec<u8>>,
    pub version: Option<ProtocolVersion>,
    pub kind: Option<HandshakeKind>,
    /// The key exchange.
    pub group: Option<NamedGroup>,
}

type Handler = dyn Fn(&Request) -> Reply + Send + Sync;

struct State {
    handler: Box<Handler>,
    tls: Option<Arc<ServerConfig>>,
    requests: Mutex<Vec<Request>>,
    handshakes: Mutex<Vec<Handshake>>,
    connections: AtomicUsize,
    /// Nothing listens at the address after this connection.
    last_connection: AtomicUsize,
    /// The server closes each connection after this one before its TLS handshake.
    last_handshake: AtomicUsize,
    open: AtomicUsize,
    is_stopped: AtomicBool,
}

/// Runs until it is dropped.
pub struct Server {
    pub address: SocketAddr,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        Self::start_with(None, handler)
    }

    pub fn start_with(
        tls: Option<Arc<ServerConfig>>,
        handler: impl Fn(&Request) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(State {
            handler: Box::new(handler),
            tls,
            requests: Mutex::default(),
            handshakes: Mutex::default(),
            connections: AtomicUsize::new(0),
            last_connection: AtomicUsize::new(usize::MAX),
            last_handshake: AtomicUsize::new(usize::MAX),
            open: AtomicUsize::new(0),
            is_stopped: AtomicBool::new(false),
        });
        let shared = Arc::clone(&state);
        let thread = thread::spawn(move || {
            loop {
                let accepted = listener.accept();
                if shared.is_stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Ok((stream, _)) = accepted else { continue };
                let connection = shared.connections.fetch_add(1, Ordering::SeqCst) + 1;
                shared.open.fetch_add(1, Ordering::SeqCst);
                let state = Arc::clone(&shared);
                let answer = move || {
                    serve(&state, stream, connection);
                    state.open.fetch_sub(1, Ordering::SeqCst);
                };
                if connection == shared.last_connection.load(Ordering::SeqCst) {
                    // The address must be closed before the client gets an answer.
                    drop(listener);
                    thread::spawn(answer);
                    return;
                }
                thread::spawn(answer);
            }
        });
        Server { address, state, thread: Some(thread) }
    }

    /// Answers each request with the same JSON.
    pub fn with_json(body: impl Into<String>) -> Self {
        let body = body.into();
        Self::start(move |request| Reply::json(request, body.clone()))
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// A server with write keys, which gives this answer to each write, with these values of `Lobster-Replayed`.
    pub fn replaying(answer: impl Into<String>, values: &'static [&'static str]) -> Self {
        let answer = answer.into();
        Self::start(move |request| match request.path.as_str() {
            "/v1/info" => Reply::json(request, r#"{"version":"0","idempotency":{"seconds":3600}}"#),
            _ => {
                let reply = Reply::json(request, answer.clone());
                values.iter().fold(reply, |reply, value| reply.with("Lobster-Replayed", value))
            }
        })
    }

    pub fn client_with_keys(&self) -> Client {
        self.client_with(Options::new().write_keys(true))
    }

    pub fn client(&self) -> Client {
        self.client_with(Options::new())
    }

    pub fn client_with(&self, options: Options) -> Client {
        Client::with_options(&self.url(), TOKEN, options).unwrap()
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn handshakes(&self) -> Vec<Handshake> {
        self.state.handshakes.lock().unwrap().clone()
    }

    /// The number of all connections until now.
    pub fn connections(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }

    /// Refuses each connection after this number of them.
    pub fn refuse_after(&self, connections: usize) {
        self.state.last_connection.store(connections, Ordering::SeqCst);
    }

    /// Takes each connection after this number of them too, but closes it before the TLS handshake.
    pub fn break_handshakes_after(&self, connections: usize) {
        self.state.last_handshake.store(connections, Ordering::SeqCst);
    }

    /// Waits until no connection is open.
    pub fn wait_until_free(&self) {
        let start = Instant::now();
        while self.state.open.load(Ordering::SeqCst) > 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "a connection stays open");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.is_stopped.store(true, Ordering::SeqCst);
        // This wakes the thread that waits for a connection.
        let _ = TcpStream::connect(self.address);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

fn serve(state: &State, mut tcp: TcpStream, connection: usize) {
    // Small pieces must also arrive as small pieces.
    tcp.set_nodelay(true).unwrap();
    let Some(config) = &state.tls else { return answer_all(state, &mut tcp, connection) };
    if connection > state.last_handshake.load(Ordering::SeqCst) {
        return;
    }
    let mut session = ServerConnection::new(Arc::clone(config)).unwrap();
    while session.is_handshaking() {
        if session.complete_io(&mut tcp).is_err() {
            return;
        }
    }
    state.handshakes.lock().unwrap().push(Handshake {
        name: session.server_name().map(str::to_owned),
        protocol: session.alpn_protocol().map(<[u8]>::to_vec),
        version: session.protocol_version(),
        kind: session.handshake_kind(),
        group: session.negotiated_key_exchange_group().map(|group| group.name()),
    });
    answer_all(state, &mut StreamOwned::new(session, tcp), connection);
}

fn answer_all(state: &State, stream: &mut dyn Stream, connection: usize) {
    while let Some(mut request) = read_request(stream) {
        request.connection = connection;
        {
            let mut requests = state.requests.lock().unwrap();
            request.number = requests.len() + 1;
            requests.push(request.clone());
        }
        if !(state.handler)(&request).send(stream) {
            return;
        }
    }
}

/// Returns nothing at the end of the connection.
fn read_request(stream: &mut dyn Stream) -> Option<Request> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.trim_end().split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    assert_eq!((first.next(), first.next()), (Some("HTTP/1.1"), None));
    let headers = lines
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let mut request = Request { number: 0, connection: 0, method, path, headers, body: Vec::new() };
    let size = request.header("Content-Length").map_or(0, |size| size.parse().unwrap());
    request.body = vec![0; size];
    stream.read_exact(&mut request.body).ok()?;
    Some(request)
}

/// Gives the same numbers in each run.
pub struct Random(pub u64);

impl Random {
    /// Returns a number from 0 to `below - 1`.
    pub fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize % below
    }
}
