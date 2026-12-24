//! Which servers the client trusts. All certificates are made here, for one run.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{EMPTY_QUERY, Reply, Server, TOKEN};
use lobsterdb::{Change, Client, Kind, Options, Query, WriteOptions};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, date_time_ymd,
};
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::pki_types::PrivateKeyDer;
use rustls::version::{TLS12, TLS13};
use rustls::{HandshakeKind, NamedGroup, ProtocolVersion, ServerConfig, SupportedProtocolVersion};

/// A certificate authority of a test.
struct Authority {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

impl Authority {
    fn new() -> Self {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "Test authority");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let key = KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem();
        Authority { pem, issuer: Issuer::new(params, key) }
    }

    fn sign(&self, params: &CertificateParams) -> ServerConfig {
        self.sign_for(params, &[&TLS13, &TLS12])
    }

    fn sign_for(
        &self,
        params: &CertificateParams,
        versions: &[&'static SupportedProtocolVersion],
    ) -> ServerConfig {
        let key = KeyPair::generate().unwrap();
        config(&params.signed_by(&key, &self.issuer).unwrap(), &key, versions)
    }

    fn options(&self) -> Options {
        Options::new().root_cas(self.pem.as_bytes()).unwrap()
    }
}

fn config(
    certificate: &rcgen::Certificate,
    key: &KeyPair,
    versions: &[&'static SupportedProtocolVersion],
) -> ServerConfig {
    config_with(certificate, key, versions, aws_lc_rs::default_provider())
}

fn config_with(
    certificate: &rcgen::Certificate,
    key: &KeyPair,
    versions: &[&'static SupportedProtocolVersion],
    provider: CryptoProvider,
) -> ServerConfig {
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.der().clone()], key)
        .unwrap()
}

fn params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::new([name.to_owned()]).unwrap();
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params
}

fn start(config: ServerConfig) -> Server {
    Server::start_with(Some(Arc::new(config)), |request| Reply::json(request, EMPTY_QUERY))
}

fn connect(server: &Server, host: &str, options: Options) -> Client {
    let url = format!("https://{host}:{}", server.address.port());
    Client::with_options(&url, TOKEN, options).unwrap()
}

#[test]
fn a_right_certificate_is_accepted() {
    let authority = Authority::new();
    for (host, sent_name) in [("127.0.0.1", None), ("localhost", Some("localhost"))] {
        for (version, name) in
            [(&TLS12, ProtocolVersion::TLSv1_2), (&TLS13, ProtocolVersion::TLSv1_3)]
        {
            let mut config = authority.sign_for(&params(host), &[version]);
            // The client offers neither of these, so it always speaks HTTP/1.1.
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            let server = start(config);
            let db = connect(&server, host, authority.options());
            for _ in 0..3 {
                db.query(&Query::new("things")).unwrap();
            }
            let [handshake] = server.handshakes().try_into().unwrap();
            assert_eq!(handshake.version, Some(name));
            assert_eq!(handshake.name.as_deref(), sent_name);
            assert_eq!(handshake.protocol, None);
            db.close();
            server.wait_until_free();
        }
    }
}

#[test]
fn the_key_exchange_is_a_post_quantum_one_when_the_server_has_it() {
    let authority = Authority::new();
    let hybrid: &'static dyn SupportedKxGroup = kx_group::X25519MLKEM768;
    let classical: &'static dyn SupportedKxGroup = kx_group::X25519;
    for (groups, version, used) in [
        (vec![hybrid], &TLS13, NamedGroup::X25519MLKEM768),
        (vec![hybrid, classical], &TLS13, NamedGroup::X25519MLKEM768),
        (vec![classical], &TLS13, NamedGroup::X25519),
        (vec![classical], &TLS12, NamedGroup::X25519),
    ] {
        let key = KeyPair::generate().unwrap();
        let certificate = params("127.0.0.1").signed_by(&key, &authority.issuer).unwrap();
        let provider = CryptoProvider { kx_groups: groups, ..aws_lc_rs::default_provider() };
        let server = start(config_with(&certificate, &key, &[version], provider));
        let db = connect(&server, "127.0.0.1", authority.options());
        db.query(&Query::new("things")).unwrap();
        let [handshake] = server.handshakes().try_into().unwrap();
        assert_eq!(handshake.group, Some(used));
    }
}

#[test]
fn each_connection_checks_the_certificate_again() {
    let authority = Authority::new();
    for version in [&TLS12, &TLS13] {
        let mut config = authority.sign_for(&params("127.0.0.1"), &[version]);
        config.max_early_data_size = 1000;
        let server = start(config);
        let db = connect(&server, "127.0.0.1", authority.options().reuse_connections(false));
        for _ in 0..3 {
            db.query(&Query::new("things")).unwrap();
        }
        let kinds: Vec<_> = server.handshakes().into_iter().map(|one| one.kind.unwrap()).collect();
        assert_eq!(kinds.len(), 3);
        assert!(!kinds.contains(&HandshakeKind::Resumed), "{kinds:?}");
    }
}

#[test]
fn a_wrong_certificate_gets_no_request() {
    let authority = Authority::new();
    let mut expired = params("127.0.0.1");
    expired.not_before = date_time_ymd(2020, 1, 1);
    expired.not_after = date_time_ymd(2021, 1, 1);
    let mut later = params("127.0.0.1");
    later.not_before = date_time_ymd(2090, 1, 1);
    later.not_after = date_time_ymd(2091, 1, 1);
    let mut for_clients = params("127.0.0.1");
    for_clients.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let key = KeyPair::generate().unwrap();
    let own = params("127.0.0.1").self_signed(&key).unwrap();
    for (what, config) in [
        ("wrong host", authority.sign(&params("db.example.com"))),
        ("wrong address", authority.sign(&params("127.0.0.2"))),
        ("localhost is a name", authority.sign(&params("localhost"))),
        ("expired", authority.sign(&expired)),
        ("not valid yet", authority.sign(&later)),
        ("only for clients", authority.sign(&for_clients)),
        ("self-signed", config(&own, &key, &[&TLS13])),
        ("another authority", Authority::new().sign(&params("127.0.0.1"))),
    ] {
        let server = start(config);
        let db = connect(&server, "127.0.0.1", authority.options());
        check_refused(what, &server, &db);
    }
    let server = start(authority.sign(&params("127.0.0.1")));
    check_refused(
        "127.0.0.1 is not a name",
        &server,
        &connect(&server, "localhost", authority.options()),
    );
}

#[test]
fn the_system_does_not_trust_the_authority_of_a_test() {
    let server = start(Authority::new().sign(&params("127.0.0.1")));
    check_refused("system", &server, &connect(&server, "127.0.0.1", Options::new()));
}

fn check_refused(what: &str, server: &Server, db: &Client) {
    let read = db.query(&Query::new("things")).unwrap_err();
    let write = db.write(&[Change::delete("things", 1)], &WriteOptions::new()).unwrap_err();
    for error in [read, write] {
        assert_eq!(error.kind(), Kind::Connection, "{what}");
        let text = error.to_string();
        assert!(
            text.contains("certificate") && text.ends_with("nothing was sent"),
            "{what}: {text}"
        );
    }
    assert!(server.requests().is_empty(), "{what}");
    assert_eq!(server.connections(), 2, "{what}: the client does not try again");
}

#[test]
fn an_old_version_of_tls_gets_no_request() {
    for minor in [1, 2] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut hello = vec![0; 5];
            stream.read_exact(&mut hello).unwrap();
            let mut rest = vec![0; usize::from(u16::from_be_bytes([hello[3], hello[4]]))];
            stream.read_exact(&mut rest).unwrap();
            // The first answer of a server that selects TLS 1.0 or 1.1.
            let hello = [&[3, minor][..], &[7; 32], &[0, 0xC0, 0x13, 0]].concat();
            let size = u8::try_from(hello.len()).unwrap();
            let head = [22, 3, minor, 0, size + 4, 2, 0, 0, size];
            stream.write_all(&[&head[..], &hello].concat()).unwrap();
            let mut after = Vec::new();
            // The client can also reset the connection.
            let _ = stream.read_to_end(&mut after);
            (rest, after)
        });
        let db = Client::with_options(&url, TOKEN, Authority::new().options()).unwrap();
        let error = db.write(&[Change::delete("things", 1)], &WriteOptions::new()).unwrap_err();
        assert_eq!(error.kind(), Kind::Connection);
        assert!(error.to_string().ends_with("nothing was sent"), "{error}");
        let (hello, after) = server.join().unwrap();
        // The extension supported_versions has only 1.3 and 1.2.
        let versions = [0, 0x2B, 0, 5, 4, 3, 4, 3, 3];
        assert!(hello.windows(versions.len()).any(|part| part == versions));
        assert!(after.len() < 50, "only an alert can come: {} bytes", after.len());
    }
}

#[test]
fn a_handshake_that_stops_ends_in_time() {
    // The system accepts the connection, and nobody answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let options = Authority::new().options().connect_timeout(Duration::from_millis(300)).unwrap();
    let db = Client::with_options(&url, TOKEN, options).unwrap();
    let start = Instant::now();
    let error = db.write(&[Change::delete("things", 1)], &WriteOptions::new()).unwrap_err();
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(error.kind(), Kind::Timeout);
    assert!(error.to_string().ends_with("nothing was sent"), "{error}");
}

#[test]
fn wrong_authorities_are_an_error() {
    let good = Authority::new().pem;
    let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    for pem in [String::new(), "text".to_owned(), broken.to_owned(), format!("{good}{broken}")] {
        assert_eq!(Options::new().root_cas(pem.as_bytes()).unwrap_err().kind(), Kind::Config);
    }
    assert!(Options::new().root_cas(good.as_bytes()).is_ok());
    assert!(Options::new().timeout(Duration::ZERO).is_err());
    assert!(Options::new().connect_timeout(Duration::ZERO).is_err());
}
