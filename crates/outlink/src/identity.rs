use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, SanType,
};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::client::danger::ServerCertVerifier as _;
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use std::{fmt::Write as _, io::Write as _};
use std::{
    fs,
    net::{Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
};

pub fn address() -> Result<Ipv4Addr, String> {
    let address = if let Ok(value) = std::env::var("NYATIDRAW_OUTLINK_IP") {
        value.parse::<Ipv4Addr>().map_err(|e| e.to_string())?
    } else {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        // UDP connect queries the kernel's route without sending a datagram.
        socket.connect("192.0.2.1:80").map_err(|e| e.to_string())?;
        match socket.local_addr().map_err(|e| e.to_string())?.ip() {
            std::net::IpAddr::V4(ip) => ip,
            std::net::IpAddr::V6(_) => return Err("No IPv4 network available".into()),
        }
    };
    if !(address.is_private()
        || (address.is_loopback() && std::env::var_os("NYATIDRAW_OUTLINK_IP").is_some()))
    {
        return Err("Select a private LAN IPv4 address".into());
    }
    Ok(address)
}

pub fn random_token() -> Result<String, String> {
    let mut data = [0u8; 32];
    SystemRandom::new()
        .fill(&mut data)
        .map_err(|_| "Secure random source is unavailable".to_owned())?;
    let mut token = String::with_capacity(data.len() * 2);
    for byte in data {
        write!(&mut token, "{byte:02x}").expect("writing into a String");
    }
    Ok(token)
}

fn name(common: String) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common);
    name
}

fn create(directory: &Path, address: Ipv4Addr) -> Result<(), String> {
    let parent = directory
        .parent()
        .ok_or("Identity has no parent directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let staging = parent.join(format!("identity-{}", random_token()?));
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    let result = (|| {
        let start = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
        let end = start + time::Duration::days(365);
        let mut ca = CertificateParams::default();
        ca.distinguished_name = name(format!("NyatiDraw {address} Root"));
        ca.not_before = start;
        ca.not_after = end;
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca_key = KeyPair::generate().map_err(|e| e.to_string())?;
        let root = ca.self_signed(&ca_key).map_err(|e| e.to_string())?;
        let mut params = CertificateParams::default();
        params.distinguished_name = name(address.to_string());
        params.not_before = start;
        params.not_after = end;
        params.subject_alt_names = vec![SanType::IpAddress(address.into())];
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let server_key = KeyPair::generate().map_err(|e| e.to_string())?;
        let server = params
            .signed_by(&server_key, &rcgen::Issuer::new(ca, ca_key))
            .map_err(|e| e.to_string())?;
        fs::write(staging.join("NyatiDraw.cer"), root.der()).map_err(|e| e.to_string())?;
        fs::write(staging.join("server.der"), server.der()).map_err(|e| e.to_string())?;
        let mut key_options = fs::OpenOptions::new();
        key_options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            key_options.mode(0o600);
        }
        key_options
            .open(staging.join("server.key"))
            .and_then(|mut f| f.write_all(&server_key.serialize_der()))
            .map_err(|e| e.to_string())?;
        fs::rename(&staging, directory).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        for file in ["NyatiDraw.cer", "server.der", "server.key"] {
            let _ = fs::remove_file(staging.join(file));
        }
        let _ = fs::remove_dir(staging);
    }
    result
}

pub fn load(root: &Path, address: Ipv4Addr) -> Result<(ServerConfig, PathBuf, String), String> {
    let identity = root.join(address.to_string());
    if !identity.exists() {
        create(&identity, address)?;
    }
    let public = identity.join("NyatiDraw.cer");
    let read = |path: &Path| {
        let info = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !info.is_file() || info.len() > 1024 * 1024 {
            return Err("Invalid outlink certificate file".into());
        }
        fs::read(path).map_err(|e| e.to_string())
    };
    let chain = vec![
        CertificateDer::from(read(&identity.join("server.der"))?),
        CertificateDer::from(read(&public)?),
    ];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(read(
        &identity.join("server.key"),
    )?));
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(chain[1].clone()).map_err(|e| e.to_string())?;
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
        std::sync::Arc::new(roots),
        provider.clone(),
    )
    .build()
    .map_err(|e| e.to_string())?;
    verifier
        .verify_server_cert(
            &chain[0],
            &[],
            &rustls::pki_types::ServerName::IpAddress(address.into()),
            &[],
            rustls::pki_types::UnixTime::now(),
        )
        .map_err(|e| {
            format!(
                "Invalid or expired outlink identity at {}: {e}",
                identity.display()
            )
        })?;
    let fingerprint = ring::digest::digest(&ring::digest::SHA256, &chain[1]);
    let mut hash = String::with_capacity(64);
    for byte in fingerprint.as_ref() {
        write!(hash, "{byte:02X}").map_err(|e| e.to_string())?;
    }
    let configuration = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| e.to_string())?;
    Ok((configuration, public, hash))
}
