mod identity;

use subtle::ConstantTimeEq as _;

use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const DEFAULT_PORT: u16 = 29470;
pub const MAX_CANVAS_EDGE: u32 = 4096;

const MAX_PROJECT: usize = 128 * 1024 * 1024;
const MAX_PNG: usize = 128 * 1024 * 1024;
const MAX_REQUEST: usize = MAX_PROJECT + MAX_PNG + 16;
const MAX_HEADER: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 8;
const SESSION_DURATION: Duration = Duration::from_mins(30);

pub type Assets = &'static [(&'static str, &'static [u8])];

#[derive(Debug)]
pub struct AcceptedDrawing {
    pub sequence: u64,
    pub ntdr: Vec<u8>,
    pub png: Vec<u8>,
}

#[derive(Clone, Default, Debug)]
pub struct SessionStatus {
    pub connected: bool,
    pub finished: bool,
    pub latest: Option<Arc<AcceptedDrawing>>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Session {
    client: Option<String>,
    status: SessionStatus,
}

type DrawingSink = Box<dyn FnMut(&AcceptedDrawing) -> Result<(), String> + Send>;

struct Shared {
    session: Mutex<Session>,
    sink: Mutex<DrawingSink>,
    stopped: AtomicBool,
    paired: AtomicBool,
    uploading: AtomicBool,
    connections: AtomicUsize,
    started: Instant,
    initial_project: Arc<Vec<u8>>,
    initial_preview: Arc<Vec<u8>>,
    token: String,
    origin: String,
    host: String,
    assets: Assets,
}

impl Shared {
    fn expired(&self) -> bool {
        !self.paired.load(Ordering::Acquire) && self.started.elapsed() >= SESSION_DURATION
    }

    fn unavailable(&self) -> bool {
        self.stopped.load(Ordering::Acquire) || self.expired()
    }
}

pub struct OutlinkServer {
    url: String,
    certificate_path: PathBuf,
    fingerprint: String,
    qr_png: Vec<u8>,
    qr_text: String,
    shared: Arc<Shared>,
    server: Option<JoinHandle<()>>,
}

impl OutlinkServer {
    /// Start a receiver that retains confirmed uploads in memory.
    /// # Errors
    /// Returns an error if the local identity, assets, or network cannot be initialized.
    pub fn start(
        certificate_root: &Path,
        ntdr: Vec<u8>,
        png: Vec<u8>,
        assets: Assets,
    ) -> Result<Self, String> {
        Self::start_with_sink(certificate_root, ntdr, png, assets, |_| Ok(()))
    }

    /// Confirm an upload only after the provided sink publishes it successfully.
    /// # Errors
    /// Returns an error if the local identity, assets, or network cannot be initialized.
    pub fn start_with_sink(
        certificate_root: &Path,
        ntdr: Vec<u8>,
        png: Vec<u8>,
        assets: Assets,
        sink: impl FnMut(&AcceptedDrawing) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_on(
            certificate_root,
            DEFAULT_PORT,
            Arc::new(ntdr),
            Arc::new(png),
            assets,
            sink,
        )
    }

    /// # Errors
    /// Returns an error instead of silently switching to a different firewall port.
    pub fn start_on(
        certificate_root: &Path,
        port: u16,
        ntdr: Arc<Vec<u8>>,
        png: Arc<Vec<u8>>,
        assets: Assets,
        sink: impl FnMut(&AcceptedDrawing) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        if port == 0 {
            return Err("포트는 1부터 65535 사이의 정수여야 합니다.".into());
        }
        Self::start_at(
            (identity::address()?, port),
            certificate_root,
            ntdr,
            png,
            assets,
            sink,
        )
    }

    fn start_at(
        endpoint: (std::net::Ipv4Addr, u16),
        certificate_root: &Path,
        ntdr: Arc<Vec<u8>>,
        png: Arc<Vec<u8>>,
        assets: Assets,
        sink: impl FnMut(&AcceptedDrawing) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        if ntdr.len() > MAX_PROJECT || png.len() > MAX_PNG {
            return Err("The drawing exceeds the outlink transfer limit".into());
        }
        if !assets
            .iter()
            .any(|(path, _)| path.trim_start_matches('/') == "index.html")
        {
            return Err("The bundled web editor is missing".into());
        }
        let listener = TcpListener::bind(endpoint).map_err(|error| {
            let (address, port) = endpoint;
            if error.kind() == io::ErrorKind::AddrInUse {
                format!("{address}:{port} 포트가 사용 중입니다. 다른 포트를 지정하세요.")
            } else {
                format!("{address}:{port}에 연결을 열 수 없습니다. {error}")
            }
        })?;
        let (configuration, certificate_path, fingerprint) =
            identity::load(certificate_root, endpoint.0)?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let host = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();
        let origin = format!("https://{host}");
        let token = identity::random_token()?;
        let url = format!("{origin}/?outlink=1#token={token}");
        let (qr_png, qr_text) = qr(&url)?;
        let shared = Arc::new(Shared {
            session: Mutex::default(),
            sink: Mutex::new(Box::new(sink)),
            stopped: AtomicBool::new(false),
            paired: AtomicBool::new(false),
            uploading: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            started: Instant::now(),
            initial_project: ntdr,
            initial_preview: png,
            token,
            origin,
            host,
            assets,
        });
        let common = shared.clone();
        let server = thread::Builder::new()
            .name("outlink-server".into())
            .spawn(move || {
                serve(&listener, &Arc::new(configuration), &common);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url,
            certificate_path,
            fingerprint,
            qr_png,
            qr_text,
            shared,
            server: Some(server),
        })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
    #[must_use]
    pub fn certificate_path(&self) -> &Path {
        &self.certificate_path
    }
    #[must_use]
    pub fn certificate_sha256(&self) -> &str {
        &self.fingerprint
    }
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.shared.origin
    }
    /// Retire the old link only if a concurrent browser has not already claimed it.
    /// # Panics
    /// Panics if the session lock is poisoned.
    #[must_use]
    pub fn retire_if_unpaired(&mut self) -> bool {
        {
            let session = self.shared.session.lock().expect("outlink status lock");
            if session.client.is_some() {
                return false;
            }
            self.shared.stopped.store(true, Ordering::Release);
        }
        self.shutdown();
        true
    }

    #[must_use]
    pub fn qr_png(&self) -> &[u8] {
        &self.qr_png
    }
    #[must_use]
    pub fn qr_text(&self) -> String {
        self.qr_text.clone()
    }

    /// # Panics
    /// Panics if an internal session lock was poisoned.
    #[must_use]
    pub fn poll(&self) -> SessionStatus {
        let mut result = self
            .shared
            .session
            .lock()
            .expect("outlink status lock")
            .status
            .clone();
        if self.shared.unavailable() {
            result.connected = false;
            if self.shared.expired() {
                result.finished = true;
            }
        }
        result
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        !self.shared.unavailable()
    }

    /// Wait for an in-flight publication and prevent subsequent uploads.
    /// # Panics
    /// Panics if an internal publication lock was poisoned.
    pub fn shutdown(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        drop(self.shared.sink.lock().expect("outlink sink lock"));
    }
}

impl Drop for OutlinkServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn qr(url: &str) -> Result<(Vec<u8>, String), String> {
    let code = qrcode::QrCode::new(url).map_err(|e| e.to_string())?;
    let width = code.width();
    let module = |x: usize, y: usize| {
        x >= 4
            && y >= 4
            && x < width + 4
            && y < width + 4
            && code[(x - 4, y - 4)] == qrcode::Color::Dark
    };
    let edge = width + 8;
    let mut text = String::new();
    for y in (0..edge).step_by(2) {
        for x in 0..edge {
            text.push(match (module(x, y), module(x, y + 1)) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                _ => '█',
            });
        }
        text.push('\n');
    }
    let scale = 6;
    let size = edge * scale;
    let mut pixels = vec![255; size * size];
    for y in 0..size {
        for x in 0..size {
            if module(x / scale, y / scale) {
                pixels[y * size + x] = 0;
            }
        }
    }
    let mut output = Vec::new();
    {
        let dimensions = u32::try_from(size).map_err(|e| e.to_string())?;
        let mut encoder = png::Encoder::new(&mut output, dimensions, dimensions);
        encoder.set_color(png::ColorType::Grayscale);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&pixels))
            .map_err(|e| e.to_string())?;
    }
    Ok((output, text))
}

fn serve(listener: &TcpListener, configuration: &Arc<rustls::ServerConfig>, shared: &Arc<Shared>) {
    while !shared.unavailable() {
        match listener.accept() {
            Ok((socket, _)) => {
                if shared.connections.load(Ordering::Acquire) >= MAX_CONNECTIONS {
                    continue;
                }
                shared.connections.fetch_add(1, Ordering::AcqRel);
                let shared = shared.clone();
                let configuration = configuration.clone();
                thread::spawn(move || {
                    struct Connection(Arc<Shared>);
                    impl Drop for Connection {
                        fn drop(&mut self) {
                            self.0.connections.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    let count = Connection(shared);
                    let _ = handle(socket, configuration, &count.0);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                shared
                    .session
                    .lock()
                    .expect("outlink status lock")
                    .status
                    .error = Some(e.to_string());
                shared.stopped.store(true, Ordering::Release);
                break;
            }
        }
    }
    if shared.expired() {
        let mut session = shared.session.lock().expect("outlink status lock");
        if !session.status.finished {
            session.status.error = Some("Outlink session expired".into());
        }
    }
}

#[derive(Default)]
struct Request {
    method: String,
    path: String,
    host: Option<String>,
    origin: Option<String>,
    authorization: Option<String>,
    client: Option<String>,
    sequence: Option<u64>,
    length: usize,
    prefix: Vec<u8>,
}

fn header(headers: &[httparse::Header<'_>], key: &str) -> io::Result<Option<String>> {
    let mut matches = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(key));
    let value = matches
        .next()
        .map(|h| std::str::from_utf8(h.value).map(str::to_owned))
        .transpose()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid HTTP header"))?;
    if matches.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Duplicate HTTP header",
        ));
    }
    Ok(value)
}

fn request(stream: &mut impl Read, deadline: Instant) -> io::Result<Request> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid HTTP request");
    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if data.len() > MAX_HEADER || Instant::now() > deadline {
            return Err(invalid());
        }
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Err(invalid());
        }
        data.extend_from_slice(&buffer[..count]);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut headers);
        match parsed.parse(&data).map_err(|_| invalid())? {
            httparse::Status::Partial => {}
            httparse::Status::Complete(end) => {
                if end > MAX_HEADER || parsed.version != Some(1) {
                    return Err(invalid());
                }
                if header(parsed.headers, "Transfer-Encoding")?.is_some() {
                    return Err(invalid());
                }
                let length = header(parsed.headers, "Content-Length")?
                    .map(|s| s.parse::<usize>())
                    .transpose()
                    .map_err(|_| invalid())?
                    .unwrap_or(0);
                if data.len() - end > length || length > MAX_REQUEST {
                    return Err(invalid());
                }
                return Ok(Request {
                    method: parsed.method.ok_or_else(invalid)?.to_owned(),
                    path: parsed
                        .path
                        .ok_or_else(invalid)?
                        .split('?')
                        .next()
                        .ok_or_else(invalid)?
                        .to_owned(),
                    host: header(parsed.headers, "Host")?,
                    origin: header(parsed.headers, "Origin")?,
                    authorization: header(parsed.headers, "Authorization")?,
                    client: header(parsed.headers, "X-Outlink-Client")?,
                    sequence: header(parsed.headers, "X-Outlink-Sequence")?
                        .map(|s| s.parse())
                        .transpose()
                        .map_err(|_| invalid())?,
                    length,
                    prefix: data[end..].to_vec(),
                });
            }
        }
    }
}

fn response(stream: &mut impl Write, status: &str, mime: &str, bytes: &[u8]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nCross-Origin-Resource-Policy: same-origin\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\r\n",
        bytes.len()
    )?;
    stream.write_all(bytes)?;
    stream.flush()
}

fn empty(stream: &mut impl Write, status: &str) -> io::Result<()> {
    response(stream, status, "text/plain; charset=utf-8", &[])
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript",
        "wasm" => "application/wasm",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn handle(
    socket: TcpStream,
    configuration: Arc<rustls::ServerConfig>,
    shared: &Shared,
) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let connection = rustls::ServerConnection::new(configuration).map_err(io::Error::other)?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let deadline = Instant::now() + Duration::from_mins(1);
    let Ok(mut request) = request(&mut stream, deadline) else {
        return empty(&mut stream, "400 Bad Request");
    };
    if request.host.as_deref() != Some(shared.host.as_str()) {
        return empty(&mut stream, "403 Forbidden");
    }
    if shared.unavailable() {
        return empty(&mut stream, "410 Gone");
    }
    if !request.path.starts_with("/outlink/") {
        if request.method != "GET" || request.length != 0 {
            return empty(&mut stream, "405 Method Not Allowed");
        }
        let path = if request.path == "/" {
            "index.html"
        } else {
            request.path.trim_start_matches('/')
        };
        return match shared
            .assets
            .iter()
            .find(|(asset, _)| asset.trim_start_matches('/') == path)
        {
            Some((_, bytes)) => response(&mut stream, "200 OK", mime(path), bytes),
            None => empty(&mut stream, "404 Not Found"),
        };
    }
    let valid_origin = request.origin.as_deref() == Some(shared.origin.as_str());
    if (request.method == "POST" || request.origin.is_some()) && !valid_origin {
        return empty(&mut stream, "403 Forbidden");
    }
    let expected = format!("Bearer {}", shared.token);
    if !request.authorization.as_ref().is_some_and(|authorization| {
        bool::from(authorization.as_bytes().ct_eq(expected.as_bytes()))
    }) {
        return empty(&mut stream, "401 Unauthorized");
    }
    let Some(client) = request.client.take().filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }) else {
        return empty(&mut stream, "403 Forbidden");
    };
    match request.method.as_str() {
        "GET" => read_session(&request, &client, shared, &mut stream),
        "POST" if matches!(request.path.as_str(), "/outlink/update" | "/outlink/finish") => {
            receive_drawing(request, &client, shared, &mut stream, deadline)
        }
        _ => empty(&mut stream, "405 Method Not Allowed"),
    }
}

fn read_session(
    request: &Request,
    client: &str,
    shared: &Shared,
    stream: &mut impl Write,
) -> io::Result<()> {
    if request.length != 0 {
        return empty(stream, "400 Bad Request");
    }
    let mut session = shared.session.lock().expect("outlink status lock");
    if session.client.as_deref().is_some_and(|id| id != client) {
        return empty(stream, "409 Conflict");
    }
    if shared.unavailable() || session.status.finished {
        return empty(stream, "410 Gone");
    }
    if request.path == "/outlink/project" {
        session.client = Some(client.to_owned());
        shared.paired.store(true, Ordering::Release);
        session.status.connected = true;
    } else if session.client.is_none() {
        return empty(stream, "409 Conflict");
    }
    drop(session);
    match request.path.as_str() {
        "/outlink/project" => response(
            stream,
            "200 OK",
            "application/octet-stream",
            &shared.initial_project,
        ),
        "/outlink/preview" => response(stream, "200 OK", "image/png", &shared.initial_preview),
        "/outlink/status" => empty(stream, "204 No Content"),
        _ => empty(stream, "404 Not Found"),
    }
}

struct UploadGuard<'a>(&'a AtomicBool);
impl Drop for UploadGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn receive_drawing(
    request: Request,
    client: &str,
    shared: &Shared,
    stream: &mut (impl Read + Write),
    deadline: Instant,
) -> io::Result<()> {
    let Some(sequence) = request.sequence.filter(|s| *s > 0) else {
        return empty(stream, "400 Bad Request");
    };
    {
        let session = shared.session.lock().expect("outlink status lock");
        if session.client.as_deref() != Some(client) {
            return empty(stream, "409 Conflict");
        }
        if session.status.finished
            && session
                .status
                .latest
                .as_ref()
                .is_none_or(|last| last.sequence != sequence)
        {
            return empty(stream, "410 Gone");
        }
    }
    if request.length < 16 {
        return empty(stream, "400 Bad Request");
    }
    if shared.uploading.swap(true, Ordering::AcqRel) {
        return empty(stream, "503 Service Unavailable");
    }
    let _upload = UploadGuard(&shared.uploading);
    let mut body = request.prefix;
    let mut buffer = vec![0; 64 * 1024];
    while body.len() < request.length {
        if shared.unavailable() || Instant::now() > deadline {
            return empty(stream, "410 Gone");
        }
        let limit = (request.length - body.len()).min(buffer.len());
        let count = stream.read(&mut buffer[..limit])?;
        if count == 0 {
            return empty(stream, "400 Bad Request");
        }
        body.extend_from_slice(&buffer[..count]);
    }
    let Some((ntdr, png)) = split_body(body) else {
        return empty(stream, "400 Bad Request");
    };
    let status = accept_drawing(
        shared,
        sequence,
        ntdr,
        png,
        request.path == "/outlink/finish",
    );
    empty(stream, status)
}

fn accept_drawing(
    shared: &Shared,
    sequence: u64,
    ntdr: Vec<u8>,
    png: Vec<u8>,
    finished: bool,
) -> &'static str {
    let mut sink = shared.sink.lock().expect("outlink sink lock");
    let session = shared.session.lock().expect("outlink status lock");
    if shared.unavailable() {
        "410 Gone"
    } else if let Some(last) = &session.status.latest
        && last.sequence == sequence
    {
        if last.ntdr == ntdr && last.png == png && session.status.finished == finished {
            "200 OK"
        } else {
            "409 Conflict"
        }
    } else if session.status.finished {
        "410 Gone"
    } else if session
        .status
        .latest
        .as_ref()
        .is_some_and(|last| last.sequence > sequence)
    {
        "409 Conflict"
    } else {
        let drawing = Arc::new(AcceptedDrawing {
            sequence,
            ntdr,
            png,
        });
        drop(session);
        let result = sink(&drawing);
        let mut session = shared.session.lock().expect("outlink status lock");
        match result {
            Ok(()) => {
                session.status.latest = Some(drawing);
                session.status.finished = finished;
                session.status.connected = true;
                session.status.error = None;
                "200 OK"
            }
            Err(error) => {
                session.status.error = Some(error);
                "500 Internal Server Error"
            }
        }
    }
}

fn split_body(mut body: Vec<u8>) -> Option<(Vec<u8>, Vec<u8>)> {
    let project = usize::try_from(u64::from_le_bytes(body.get(..8)?.try_into().ok()?)).ok()?;
    let preview = usize::try_from(u64::from_le_bytes(body.get(8..16)?.try_into().ok()?)).ok()?;
    if project == 0
        || preview == 0
        || project > MAX_PROJECT
        || preview > MAX_PNG
        || body.len() != 16usize.checked_add(project)?.checked_add(preview)?
    {
        return None;
    }
    let image = body.split_off(16 + project);
    if !valid_png(&image) {
        return None;
    }
    body.drain(..16);
    Some((body, image))
}

fn valid_png(bytes: &[u8]) -> bool {
    let decoder = png::Decoder::new(io::Cursor::new(bytes));
    let Ok(mut reader) = decoder.read_info() else {
        return false;
    };
    let Some(size) = reader.output_buffer_size() else {
        return false;
    };
    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_CANVAS_EDGE
        || info.height > MAX_CANVAS_EDGE
        || size > 128 * 1024 * 1024
    {
        return false;
    }
    let mut pixels = vec![0; size];
    reader.next_frame(&mut pixels).is_ok()
}

#[cfg(test)]
mod tests;
