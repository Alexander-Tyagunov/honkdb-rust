//! The settings of a client.

use std::fmt;
use std::time::Duration;

use rustls::RootCertStore;

use crate::conn;
use crate::error::Error;

/// The server gives a query 30 s, and can wait 10 s for a place before it.
const CALL_TIMEOUT: Duration = Duration::from_secs(40);
/// The server gives the bytes of a file 120 s.
const FILE_TIMEOUT: Duration = Duration::from_secs(150);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The settings of a new [`Client`](crate::Client).
///
/// There is no setting for a proxy, and none that turns the check of the certificate off.
#[derive(Clone)]
#[must_use]
pub struct Options {
    pub(crate) call: Duration,
    pub(crate) file: Duration,
    pub(crate) connect: Duration,
    pub(crate) roots: Option<RootCertStore>,
    pub(crate) reuse: bool,
}

impl Options {
    /// Makes the usual settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the time for each call, with its repetitions. The usual time is 40 s, and 150 s for a file.
    pub fn timeout(mut self, time: Duration) -> Result<Self, Error> {
        (self.call, self.file) = (more_than_zero(time)?, time);
        Ok(self)
    }

    /// Sets the time for the lookup of the name and the connection together, and again for its TLS handshake.
    /// The usual time is 5 s. The time of the call is a limit for both.
    pub fn connect_timeout(mut self, time: Duration) -> Result<Self, Error> {
        self.connect = more_than_zero(time)?;
        Ok(self)
    }

    /// Trusts only the certificate authorities in this PEM text, and not those of the system. Use it for a
    /// server with a private certificate.
    pub fn root_cas(mut self, pem: &[u8]) -> Result<Self, Error> {
        self.roots = Some(conn::read_roots(pem)?);
        Ok(self)
    }

    /// Tells if a later call can use the connection of an earlier one. The default is true. With false, each
    /// request gets a new connection, and calls take longer. Use false for a client shared by several users
    /// behind a proxy.
    pub fn reuse_connections(mut self, reuse: bool) -> Self {
        self.reuse = reuse;
        self
    }
}

pub(crate) fn more_than_zero(time: Duration) -> Result<Duration, Error> {
    if time.is_zero() { Err(Error::config("the timeout must be more than 0")) } else { Ok(time) }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            call: CALL_TIMEOUT,
            file: FILE_TIMEOUT,
            connect: CONNECT_TIMEOUT,
            roots: None,
            reuse: true,
        }
    }
}

/// Hides the certificates.
impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Options")
    }
}
