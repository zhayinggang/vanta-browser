use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::{pki_types::PrivatePkcs8KeyDer, ServerConfig, ServerConnection, StreamOwned};
use serde_json::Value;
use std::{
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

pub const WAIT: Duration = Duration::from_secs(5);

pub struct Request {
    pub line: String,
    pub authorization: Option<String>,
    pub body: Value,
    #[allow(dead_code)] // Used by the replay tests.
    pub bytes: Vec<u8>,
    pub reply: blocking_channel::Sender<String>,
}

impl Request {
    pub fn respond(self, status: u16, body: Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        self.reply.send(format!(
            "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        )).unwrap();
    }
}

fn read_request(
    stream: &mut impl Read,
    reply: blocking_channel::Sender<String>,
) -> io::Result<Request> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line)?;
    let mut length = 0;
    let mut authorization = None;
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
        reply,
    })
}

fn serve(
    socket: TcpStream,
    tls: Arc<ServerConfig>,
    requests: mpsc::UnboundedSender<Request>,
) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(WAIT))?;
    socket.set_write_timeout(Some(WAIT))?;
    let server = ServerConnection::new(tls).map_err(io::Error::other)?;
    let mut stream = StreamOwned::new(server, socket);
    let (send, recv) = blocking_channel::channel();
    if requests.send(read_request(&mut stream, send)?).is_ok() {
        if let Ok(response) = recv.recv_timeout(WAIT) {
            stream.write_all(response.as_bytes())?;
            stream.flush()?;
        }
    }
    Ok(())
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
                        connections.push(std::thread::spawn(move || serve(socket, config, send)));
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
