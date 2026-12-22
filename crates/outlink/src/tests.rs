use super::*;
use std::{
    io::{BufRead, BufReader},
    net::Ipv4Addr,
};

fn send(
    server: &OutlinkServer,
    method: &str,
    path: &str,
    (token, client, origin): (&str, &str, &str),
    sequence: u64,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let root = std::fs::read(server.certificate_path()).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(root))
        .unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connection = rustls::ClientConnection::new(
        Arc::new(config),
        rustls::pki_types::ServerName::IpAddress(Ipv4Addr::LOCALHOST.into()),
    )
    .unwrap();
    let socket = TcpStream::connect(&server.shared.host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut stream = rustls::StreamOwned::new(connection, socket);
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nX-Outlink-Client: {client}\r\nX-Outlink-Sequence: {sequence}\r\nContent-Length: {}\r\n\r\n", server.shared.host, body.len()).unwrap();
    stream.write_all(body).unwrap();
    stream.flush().unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    let status = status
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let mut length = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        assert_ne!(line, "");
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut response = vec![0; length.unwrap()];
    reader.read_exact(&mut response).unwrap();
    (status, response)
}

fn image() -> Vec<u8> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, 1, 1);
        encoder.set_color(png::ColorType::Grayscale);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255])
            .unwrap();
    }
    output
}

fn drawing(project: &[u8]) -> Vec<u8> {
    let png = image();
    let mut output = Vec::new();
    output.extend_from_slice(&(project.len() as u64).to_le_bytes());
    output.extend_from_slice(&(png.len() as u64).to_le_bytes());
    output.extend_from_slice(project);
    output.extend_from_slice(&png);
    output
}

#[test]
fn https_prevents_unauthorized_stale_and_failed_saves_from_replacing_artwork() {
    let root = std::env::temp_dir().join(format!(
        "nyati-outlink-test-{}",
        identity::random_token().unwrap()
    ));
    let count = Arc::new(AtomicUsize::new(0));
    let committed = count.clone();
    let mut server = OutlinkServer::start_at(
        (Ipv4Addr::LOCALHOST, 0),
        &root,
        Arc::new(b"original".to_vec()),
        Arc::new(image()),
        &[("index.html", b"test")],
        move |drawing| {
            let attempt = committed.fetch_add(1, Ordering::AcqRel);
            if drawing.sequence == 3 && attempt == 1 {
                Err("simulated disk failure".into())
            } else {
                Ok(())
            }
        },
    )
    .unwrap();
    let certificate = std::fs::read(server.certificate_path()).unwrap();
    let token = server.shared.token.clone();
    let origin = server.shared.origin.clone();
    let auth = (token.as_str(), "tablet", origin.as_str());
    for (path, headers, expected) in [
        ("project", ("wrong", "tablet", origin.as_str()), 401),
        (
            "project",
            (token.as_str(), "tablet", "https://foreign"),
            403,
        ),
        ("status", auth, 409),
    ] {
        let response = send(&server, "GET", &format!("/outlink/{path}"), headers, 0, &[]);
        assert_eq!(response.0, expected);
    }
    let initial = send(&server, "GET", "/outlink/project", auth, 0, &[]);
    assert!(!server.retire_if_unpaired());
    assert_eq!(initial, (200, b"original".to_vec()));
    let alternate = send(
        &server,
        "GET",
        "/outlink/project",
        (token.as_str(), "other", origin.as_str()),
        0,
        &[],
    );
    assert_eq!(alternate.0, 409);
    let new = drawing(b"new");
    let other = drawing(b"older");
    let post =
        |path: &str, sequence, body: &[u8]| send(&server, "POST", path, auth, sequence, body).0;
    for (sequence, body, expected) in [(2, &new, 200), (2, &new, 200), (1, &other, 409)] {
        assert_eq!(post("/outlink/update", sequence, body), expected);
    }
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert_eq!(post("/outlink/update", 3, &other), 500);
    assert_eq!(server.poll().latest.unwrap().ntdr, b"new");
    assert_eq!(post("/outlink/update", 3, &other), 200);
    assert_eq!(post("/outlink/finish", 4, &new), 200);
    assert_eq!(post("/outlink/finish", 4, &new), 200);
    assert_eq!(send(&server, "GET", "/outlink/status", auth, 0, &[]).0, 410);
    server.shutdown();
    assert!(server.poll().finished);
    assert_eq!(server.poll().latest.unwrap().sequence, 4);

    let mut second = OutlinkServer::start_at(
        (Ipv4Addr::LOCALHOST, 0),
        &root,
        Arc::default(),
        Arc::default(),
        &[("index.html", b"test")],
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(second.certificate_path()).unwrap(),
        certificate
    );
    assert!(second.retire_if_unpaired());
    for file in ["NyatiDraw.cer", "server.der", "server.key"] {
        std::fs::remove_file(root.join("127.0.0.1").join(file)).unwrap();
    }
    std::fs::remove_dir(root.join("127.0.0.1")).unwrap();
    std::fs::remove_dir(root).unwrap();
}
