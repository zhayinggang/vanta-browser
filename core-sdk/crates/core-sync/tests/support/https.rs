#![allow(dead_code)] // Shared fixtures support several integration test binaries.

use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::{pki_types::PrivatePkcs8KeyDer, ServerConfig, ServerConnection, StreamOwned};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc as blocking_channel, Arc,
    },
    thread::JoinHandle,
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::{
    self, handshake::derive_accept_key, protocol::Role, Message, WebSocket,
};

pub const WAIT: Duration = Duration::from_secs(5);

pub struct Request {
    pub line: String,
    pub authorization: Option<String>,
    pub body: Value,
    pub bytes: Vec<u8>,
    pub headers: HashMap<String, String>,
    reply: blocking_channel::Sender<Response>,
}

enum Response {
    Http(Vec<u8>),
    Upgrade {
        head: String,
        input: blocking_channel::Receiver<Message>,
        output: mpsc::UnboundedSender<Message>,
    },
}

pub struct WsPeer {
    input: blocking_channel::Sender<Message>,
    output: mpsc::UnboundedReceiver<Message>,
}

impl WsPeer {
    pub fn send(&self, frame: Message) {
        self.input.send(frame).unwrap();
    }
    pub async fn next(&mut self) -> Message {
        timeout(WAIT, self.output.recv())
            .await
            .expect("no WebSocket control frame")
            .unwrap()
    }
}

impl Request {
    pub fn respond(self, status: u16, body: Value) {
        let body = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        self.respond_bytes(status, "application/json", &body);
    }

    pub fn respond_bytes(self, status: u16, content_type: &str, body: &[u8]) {
        let mut response = format!(
            "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n", body.len()
        ).into_bytes();
        response.extend_from_slice(body);
        self.reply
            .send(Response::Http(response))
            .ok()
            .expect("HTTP peer stopped");
    }

    pub fn respond_raw(self, response: String) {
        self.reply
            .send(Response::Http(response.into_bytes()))
            .ok()
            .expect("HTTP peer stopped");
    }

    pub fn upgrade(self) -> WsPeer {
        assert_eq!(self.line, "GET /api/v1/ws HTTP/1.1");
        assert_eq!(self.headers["upgrade"], "websocket");
        assert_eq!(self.headers["sec-websocket-version"], "13");
        let accept = derive_accept_key(self.headers["sec-websocket-key"].as_bytes());
        let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
        let (input, peer_input) = blocking_channel::channel();
        let (peer_output, output) = mpsc::unbounded_channel();
        self.reply
            .send(Response::Upgrade {
                head,
                input: peer_input,
                output: peer_output,
            })
            .ok()
            .expect("upgrade receiver stopped");
        WsPeer { input, output }
    }
}

fn read_request(
    stream: &mut impl Read,
    reply: blocking_channel::Sender<Response>,
) -> io::Result<Request> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line)?;
    let mut length = 0;
    let mut authorization = None;
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        if stream.read_line(&mut header)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.trim_end().split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().map_err(io::Error::other)?;
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(value.trim().to_owned());
            }
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes)?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(io::Error::other)?
    };
    Ok(Request {
        line: line.trim_end().to_owned(),
        authorization,
        body,
        bytes,
        headers,
        reply,
    })
}

fn serve(
    socket: TcpStream,
    tls: Arc<ServerConfig>,
    requests: mpsc::UnboundedSender<Request>,
    expose_ws: bool,
) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(WAIT))?;
    socket.set_write_timeout(Some(WAIT))?;
    let server = ServerConnection::new(tls).map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(server, socket);
    let (send, recv) = blocking_channel::channel();
    let request = read_request(&mut stream, send)?;
    if request.line == "GET /api/v1/ws HTTP/1.1" && !expose_ws {
        request.respond(501, serde_json::json!({"code":"not_ready"}));
    } else if requests.send(request).is_err() {
        return Ok(());
    }
    match recv.recv_timeout(WAIT) {
        Ok(Response::Http(bytes)) => {
            stream.write_all(&bytes)?;
            stream.flush()?;
        }
        Ok(Response::Upgrade {
            head,
            input,
            output,
        }) => {
            stream.write_all(head.as_bytes())?;
            stream.flush()?;
            stream
                .sock
                .set_read_timeout(Some(Duration::from_millis(15)))?;
            serve_ws(
                WebSocket::from_raw_socket(stream, Role::Server, None),
                input,
                output,
            );
        }
        Err(_) => {}
    }
    Ok(())
}

fn serve_ws(
    mut socket: WebSocket<StreamOwned<ServerConnection, TcpStream>>,
    input: blocking_channel::Receiver<Message>,
    output: mpsc::UnboundedSender<Message>,
) {
    loop {
        match input.try_recv() {
            Ok(frame) => {
                if socket.send(frame).is_err() {
                    break;
                }
            }
            Err(blocking_channel::TryRecvError::Disconnected) => break,
            Err(blocking_channel::TryRecvError::Empty) => {}
        }
        match socket.read() {
            Ok(frame) => {
                let close = frame.is_close();
                if output.send(frame).is_err() {
                    break;
                }
                if close {
                    let _ = socket.flush();
                    break;
                }
            }
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
}

pub struct Peer {
    pub origin: String,
    pub certificate: Vec<u8>,
    requests: mpsc::UnboundedReceiver<Request>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl Peer {
    pub fn new() -> Self {
        Self::start(false)
    }

    pub fn with_websocket() -> Self {
        Self::start(true)
    }

    fn start(expose_ws: bool) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let certificate = cert.pem().into_bytes();
        let config = Arc::new(
            ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
                )
                .unwrap(),
        );
        let (send, requests) = mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let accept = std::thread::spawn(move || {
            let mut connections = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let (config, send) = (config.clone(), send.clone());
                        connections.push(std::thread::spawn(move || {
                            serve(socket, config, send, expose_ws)
                        }));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("test listener failed: {error}"),
                }
            }
            for connection in connections {
                // A test can deliberately reject TLS or lose a response.
                let _ = connection.join().unwrap();
            }
        });
        Self {
            origin,
            certificate,
            requests,
            stop,
            accept: Some(accept),
        }
    }

    pub async fn next(&mut self) -> Request {
        timeout(WAIT, self.requests.recv())
            .await
            .expect("no HTTPS request")
            .unwrap()
    }

    pub async fn expect(&mut self, path: &str) -> Request {
        self.request("POST", path).await
    }

    pub async fn request(&mut self, method: &str, path: &str) -> Request {
        let request = self.next().await;
        assert_eq!(request.line, format!("{method} {path} HTTP/1.1"));
        request
    }

    pub fn idle(&mut self) {
        assert!(
            self.requests.try_recv().is_err(),
            "unexpected HTTPS request"
        );
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.requests.close();
        while self.requests.try_recv().is_ok() {}
        self.stop.store(true, Ordering::Relaxed);
        self.accept.take().unwrap().join().unwrap();
    }
}
