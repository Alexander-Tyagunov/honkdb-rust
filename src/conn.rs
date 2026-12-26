//! Connections: lookup, TCP, TLS, the time limit, and the connections that wait for the next call.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use rustls::client::Resumption;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::version::{TLS12, TLS13};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use rustls_platform_verifier::BuilderVerifierExt;

use crate::address::Address;
use crate::error::Error;
use crate::http::{Broken, Head, Length, Place, Reader};

const MAX_CONNS: usize = 64;
/// The server closes a connection after 10 s without a request. Stop earlier, so that no request meets that.
const IDLE_TIME: Duration = Duration::from_secs(5);

/// Reads the certificate authorities of the caller.
pub(crate) fn read_roots(pem: &[u8]) -> Result<RootCertStore, Error> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(pem) {
        certificate
            .ok()
            .and_then(|certificate| roots.add(certificate).ok())
            .ok_or_else(|| Error::config("the PEM text has a certificate that is not valid"))?;
    }
    if roots.is_empty() { Err(Error::config("the PEM text has no certificate")) } else { Ok(roots) }
}

/// Makes the rules for TLS. They are only for this client, not for the rest of the program.
fn tls_config(
    provider: &Arc<CryptoProvider>,
    roots: Option<RootCertStore>,
) -> Result<ClientConfig, Error> {
    let failed = |_| Error::config("the system does not give its certificate authorities");
    let builder = ClientConfig::builder_with_provider(Arc::clone(provider))
        .with_protocol_versions(&[&TLS13, &TLS12])
        .map_err(failed)?;
    let mut config = match roots {
        Some(roots) => builder.with_root_certificates(roots),
        None => builder.with_platform_verifier().map_err(failed)?,
    }
    .with_no_client_auth();
    // Each connection checks the certificate again, and no request goes out before that.
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    Ok(config)
}

/// Makes connections to one server.
pub(crate) struct Connector {
    address: Address,
    tls: Option<(Arc<ClientConfig>, ServerName<'static>)>,
    /// The time for the lookup and TCP together, and again for TLS.
    limit: Duration,
    /// Has one more owner for each lookup that runs.
    lookups: Arc<()>,
}

impl Connector {
    pub fn new(
        address: Address,
        provider: &Arc<CryptoProvider>,
        roots: Option<RootCertStore>,
        limit: Duration,
    ) -> Result<Self, Error> {
        let tls = if address.is_https {
            let name = ServerName::try_from(address.host.clone())
                .map_err(|_| Error::config("the address has no valid host"))?;
            Some((Arc::new(tls_config(provider, roots)?), name))
        } else {
            None
        };
        Ok(Connector { address, tls, limit, lookups: Arc::new(()) })
    }

    /// Returns when the server can take a request. No byte of a request is sent here.
    pub fn connect(&self, end: Instant) -> Result<Conn, Broken> {
        let tcp = self.dial(self.end_of_step(end))?;
        tcp.set_nodelay(true).map_err(Broken::Io)?;
        let mut timed = Timed { tcp, end: self.end_of_step(end) };
        let stream = match &self.tls {
            None => Stream::Plain(timed),
            Some((config, name)) => {
                let mut session = ClientConnection::new(Arc::clone(config), name.clone())
                    .map_err(|error| Broken::Io(io::Error::other(error)))?;
                while session.is_handshaking() {
                    session.complete_io(&mut timed).map_err(Broken::Io)?;
                }
                Stream::Tls(Box::new(StreamOwned::new(session, timed)))
            }
        };
        Ok(Conn { reader: Reader::new(stream), last_id: None, since: Instant::now() })
    }

    fn end_of_step(&self, end: Instant) -> Instant {
        Instant::now().checked_add(self.limit).map_or(end, |step| step.min(end))
    }

    fn dial(&self, end: Instant) -> Result<TcpStream, Broken> {
        let addresses = self.look_up(end)?;
        let mut last = Broken::Io(io::ErrorKind::NotFound.into());
        for (index, address) in addresses.iter().enumerate() {
            // The parser of the address checked this too. Here it holds for the real connection.
            if self.tls.is_none() && !address.ip().is_loopback() {
                return Err(Broken::Io(io::ErrorKind::AddrNotAvailable.into()));
            }
            // One address that does not answer must leave time for the others.
            let others = u32::try_from(addresses.len() - index).unwrap_or(u32::MAX);
            let share = time_left(end).map_err(Broken::Io)? / others;
            // The library refuses a time of 0.
            match TcpStream::connect_timeout(address, share.max(Duration::from_millis(1))) {
                Ok(tcp) => return Ok(tcp),
                Err(error) => last = Broken::Io(error),
            }
        }
        Err(last)
    }

    /// The standard library has no limit for a lookup. So it runs in its own thread, and the call stops waiting
    /// for it in time. The thread ends when the system gives an answer.
    fn look_up(&self, end: Instant) -> Result<Vec<SocketAddr>, Broken> {
        let port = self.address.port;
        if let Some(ip) = self.address.ip {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        if Arc::strong_count(&self.lookups) > MAX_CONNS {
            return Err(Broken::Io(io::ErrorKind::ResourceBusy.into()));
        }
        let (host, running) = (self.address.host.clone(), Arc::clone(&self.lookups));
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("lobsterdb-lookup".to_owned())
            .spawn(move || {
                let found = (host.as_str(), port).to_socket_addrs().map(Iterator::collect);
                drop(running);
                // The call can be over already.
                let _ = sender.send(found);
            })
            .map_err(Broken::Io)?;
        receiver
            .recv_timeout(time_left(end).map_err(Broken::Io)?)
            .map_err(|_| Broken::Io(io::ErrorKind::TimedOut.into()))?
            .map_err(Broken::Io)
    }
}

/// Never returns 0, which is an error or "no limit" for a socket.
fn time_left(end: Instant) -> io::Result<Duration> {
    let left = end.saturating_duration_since(Instant::now());
    if left < Duration::from_micros(1) { Err(io::ErrorKind::TimedOut.into()) } else { Ok(left) }
}

/// Gives each single read and write only the time that is left. So a server that sends one byte at a time
/// cannot make a call longer.
struct Timed {
    tcp: TcpStream,
    end: Instant,
}

impl Timed {
    /// Some systems refuse a limit for a connection that is closed. A read or a write does not wait then.
    fn set(&self, set: impl Fn(&TcpStream, Option<Duration>) -> io::Result<()>) -> io::Result<()> {
        match set(&self.tcp, Some(time_left(self.end)?)) {
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => Ok(()),
            result => result,
        }
    }
}

impl Read for Timed {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.set(TcpStream::set_read_timeout)?;
        self.tcp.read(into)
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.set(TcpStream::set_write_timeout)?;
        self.tcp.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

enum Stream {
    Plain(Timed),
    Tls(Box<StreamOwned<ClientConnection, Timed>>),
}

impl Stream {
    fn timed(&mut self) -> &mut Timed {
        match self {
            Stream::Plain(timed) => timed,
            Stream::Tls(tls) => &mut tls.sock,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(timed) => timed.read(into),
            Stream::Tls(tls) => tls.read(into),
        }
    }
}

/// A connection that is ready for a request.
pub(crate) struct Conn {
    reader: Reader<Stream>,
    /// The request ID of the last answer.
    pub last_id: Option<String>,
    since: Instant,
}

impl Conn {
    pub fn read_head(&mut self) -> Result<Head, Broken> {
        self.reader.read_head()
    }

    pub fn read_body(&mut self, length: Length, max: usize) -> Result<Vec<u8>, Broken> {
        self.reader.read_body(length, max)
    }

    pub fn read_line(&mut self, place: &mut Place, max: usize) -> Result<Option<Vec<u8>>, Broken> {
        self.reader.read_line(place, max)
    }

    /// Sends a request that must be over at `end`, as its answer must.
    pub fn send(&mut self, end: Instant, head: &[u8], body: &[u8]) -> io::Result<()> {
        self.reader.stream.timed().end = end;
        let stream: &mut dyn Write = match &mut self.reader.stream {
            Stream::Plain(timed) => timed,
            Stream::Tls(tls) => tls,
        };
        stream.write_all(head)?;
        stream.write_all(body)?;
        stream.flush()
    }

    /// Tells if more bytes came than those of the answer. It reads nothing from the network.
    pub fn has_extra(&mut self) -> bool {
        let is_tls_empty = match &mut self.reader.stream {
            Stream::Plain(_) => true,
            // TLS can have a second answer in its memory.
            Stream::Tls(tls) => would_wait(&tls.conn.reader().read(&mut [0])),
        };
        !is_tls_empty || self.reader.has_unread()
    }

    /// Tells if the server sent nothing, not even the end of the connection.
    fn is_quiet(&mut self) -> bool {
        let has_extra = self.has_extra();
        let tcp = &self.reader.stream.timed().tcp;
        let is_waiting = tcp.set_nonblocking(true).is_ok() && would_wait(&tcp.peek(&mut [0]));
        !has_extra && is_waiting && tcp.set_nonblocking(false).is_ok()
    }
}

fn would_wait(read: &io::Result<usize>) -> bool {
    matches!(read, Err(error) if error.kind() == io::ErrorKind::WouldBlock)
}

/// The connections of one client.
pub(crate) struct Pool {
    state: Mutex<PoolState>,
    /// Tells the calls that wait about a free place.
    freed: Condvar,
    can_reuse: bool,
}

#[derive(Default)]
struct PoolState {
    /// The newest is last.
    idle: Vec<Conn>,
    /// Counts also those in `idle`.
    open: usize,
}

impl PoolState {
    fn drop_idle(&mut self, must_go: impl Fn(&Conn) -> bool) {
        let before = self.idle.len();
        self.idle.retain(|conn| !must_go(conn));
        self.open -= before - self.idle.len();
    }
}

impl Pool {
    pub fn new(can_reuse: bool) -> Self {
        Pool { state: Mutex::default(), freed: Condvar::new(), can_reuse }
    }

    /// Returns a place, with a connection when a quiet one waits.
    pub fn take(&self, end: Instant) -> io::Result<Lease<'_>> {
        let mut state = self.lock();
        loop {
            state.drop_idle(|conn| conn.since.elapsed() >= IDLE_TIME);
            while let Some(mut conn) = state.idle.pop() {
                if conn.is_quiet() {
                    return Ok(Lease { pool: self, conn: Some(conn) });
                }
                state.open -= 1;
            }
            if state.open < MAX_CONNS {
                state.open += 1;
                return Ok(Lease { pool: self, conn: None });
            }
            let waited = self.freed.wait_timeout(state, time_left(end)?);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    pub fn close_idle(&self) {
        self.lock().drop_idle(|_| true);
        self.freed.notify_all();
    }

    /// A panic cannot leave the state half changed, so it stays usable.
    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A place in the pool for one request. Its drop closes the connection, also after a panic.
pub(crate) struct Lease<'a> {
    pool: &'a Pool,
    pub conn: Option<Conn>,
}

impl Lease<'_> {
    /// Keeps the connection, if there is one, for the next call. Do this only after the client has accepted
    /// all of the answer.
    pub fn give_back(mut self) {
        if !self.pool.can_reuse {
            return;
        }
        if let Some(mut conn) = self.conn.take() {
            conn.since = Instant::now();
            let mut state = self.pool.lock();
            state.idle.push(conn);
            // The drop of this place counts one less.
            state.open += 1;
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        // The connection ends before another call can take the place.
        drop(self.conn.take());
        self.pool.lock().open -= 1;
        self.pool.freed.notify_one();
    }
}
