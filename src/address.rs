//! The address of the server and the token. No error of this file has a part of them.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use zeroize::Zeroizing;

use crate::error::Error;

const MAX_TOKEN: usize = 1024;
const MAX_HOST: usize = 253;

/// Where the client connects to, after all checks.
pub(crate) struct Address {
    pub is_https: bool,
    /// The name or the IP address, without brackets. The certificate must be for it.
    pub host: String,
    pub port: u16,
    /// The IP address, when a lookup is not necessary. With http, it is always one of this computer.
    pub ip: Option<IpAddr>,
}

impl Address {
    pub fn parse(text: &str) -> Result<Self, Error> {
        if text.contains(['?', '#']) {
            return Err(Error::config("the address must not have a query or a fragment"));
        }
        let (scheme, rest) = text.split_once("://").unwrap_or(("", text));
        let is_https = scheme.eq_ignore_ascii_case("https");
        if !is_https && !scheme.eq_ignore_ascii_case("http") {
            return Err(Error::config("the address must start with https://"));
        }
        if rest.contains('@') {
            return Err(Error::config("the address must not have a user or a password"));
        }
        let (place, path) = rest.split_once('/').unwrap_or((rest, ""));
        if !path.is_empty() {
            return Err(Error::config("the address must not have a path"));
        }
        let (host, ip, port) = split_place(place)?;
        let port = match port {
            "" if is_https => 443,
            "" => 80,
            digits if digits.bytes().all(|c| c.is_ascii_digit()) => digits.parse().unwrap_or(0),
            _ => 0,
        };
        if port == 0 {
            return Err(Error::config("the port is not valid"));
        }
        let is_localhost = host.eq_ignore_ascii_case("localhost");
        // The name localhost is always 127.0.0.1, so no lookup can give another computer. A name with more,
        // such as "localhost." or "a.localhost", needs a lookup, so it is not this name.
        let ip = if is_localhost { Some(IpAddr::V4(Ipv4Addr::LOCALHOST)) } else { ip };
        if is_https {
            return Ok(Address { is_https, host: host.to_owned(), port, ip });
        }
        match ip {
            // Not ::ffff:127.0.0.1: is_loopback is false for it.
            Some(ip) if ip.is_loopback() => {
                Ok(Address { is_https, host: ip.to_string(), port, ip: Some(ip) })
            }
            _ => Err(Error::config("plain http is only for this computer. Use https")),
        }
    }

    /// The value of the header `Host`.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Returns the host, its IP address when it is one, and the text of the port.
fn split_place(place: &str) -> Result<(&str, Option<IpAddr>, &str), Error> {
    let wrong_host = || Error::config("the address has no valid host");
    if let Some(rest) = place.strip_prefix('[') {
        let (host, port) = rest.split_once(']').ok_or_else(wrong_host)?;
        // The parser of the standard library accepts no zone, such as "%en0".
        let ip = host.parse::<Ipv6Addr>().map_err(|_| wrong_host())?;
        let port = if port.is_empty() { Some("") } else { port.strip_prefix(':') };
        return Ok((host, Some(ip.into()), port.ok_or_else(wrong_host)?));
    }
    let (host, port) = place.split_once(':').unwrap_or((place, ""));
    let is_name = (1..=MAX_HOST).contains(&host.len())
        && host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.');
    if !is_name {
        return Err(wrong_host());
    }
    // This parser accepts only the usual form of four numbers.
    Ok((host, host.parse::<Ipv4Addr>().ok().map(IpAddr::V4), port))
}

/// The secret of the client. Its memory is overwritten when it is dropped.
pub(crate) struct Token(Zeroizing<String>);

impl Token {
    pub fn new(text: &str) -> Result<Self, Error> {
        if text.is_empty() || text.len() > MAX_TOKEN {
            return Err(Error::config("the token is empty or too long"));
        }
        if !text.bytes().all(|c| (b'!'..=b'~').contains(&c)) {
            return Err(Error::config("the token has a character that is not permitted"));
        }
        Ok(Token(Zeroizing::new(text.to_owned())))
    }

    /// Only the head of a request uses this.
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_one_meaning() {
        for (text, authority) in [
            ("https://db.example.com", "db.example.com:443"),
            ("HTTPS://db.example.com:8443/", "db.example.com:8443"),
            ("https://[2001:db8::1]:1", "[2001:db8::1]:1"),
            ("https://localhost:9", "localhost:9"),
            ("http://LocalHost:9", "127.0.0.1:9"),
            ("http://127.8.9.1", "127.8.9.1:80"),
            ("http://[::1]:65535/", "[::1]:65535"),
        ] {
            assert_eq!(Address::parse(text).unwrap().authority(), authority);
        }
        let local = Address::parse("https://LOCALHOST").unwrap();
        assert_eq!(
            (local.host.as_str(), local.ip),
            ("LOCALHOST", Some("127.0.0.1".parse().unwrap()))
        );
    }

    #[test]
    fn a_wrong_address_is_refused_without_a_part_of_it() {
        let long = format!("https://{}", "a".repeat(254));
        for text in [
            "",
            "db.example.com",
            "ftp://127.0.0.1",
            "//127.0.0.1",
            "http:/127.0.0.1",
            "https://",
            "http://db.example.com",
            "http://10.0.0.1",
            "http://0.0.0.0",
            "http://[::]",
            "http://localhost.",
            "http://a.localhost",
            "http://localhost.example.com",
            "http://127.1",
            "http://0x7f.0.0.1",
            "http://2130706433",
            "http://127.0.0.01",
            "http://[::ffff:127.0.0.1]",
            "http://[::1%25lo0]",
            "http://[::1%lo0]",
            "http://::1",
            "http://[127.0.0.1]",
            "http://[::1]x",
            "http://[::1",
            "http://user@127.0.0.1",
            "http://user:secret@127.0.0.1",
            "http://127.0.0.1@example.com",
            "http://127.0.0.1\\@example.com",
            "https://db.example.com/path",
            "https://db.example.com//",
            "https://db.example.com?a",
            "https://db.example.com#a",
            "https://db.example.com:0",
            "https://db.example.com:65536",
            "https://db.example.com:+1",
            "https://db.example.com:1:2",
            "https://db example.com",
            "https://db.example.com\r\nX: y",
            "https://d\u{e9}.example.com",
            "https://db_1.example.com",
            "https://db%2Eexample.com",
            " https://db.example.com",
            &long,
        ] {
            let error = Address::parse(text).err().unwrap_or_else(|| panic!("accepted {text:?}"));
            assert_eq!(error.kind(), crate::Kind::Config);
            for part in ["secret", "example", "::1", "127"] {
                assert!(!error.to_string().contains(part), "{error}");
            }
        }
    }

    #[test]
    fn a_token_has_only_visible_characters() {
        for text in ["", "a b", "a\nb", "a\rb", "a\0", "\u{e9}", "a\x7f", &"a".repeat(1025)] {
            assert_eq!(Token::new(text).unwrap_err().kind(), crate::Kind::Config);
        }
        assert_eq!(format!("{:?}", Token::new(&"a".repeat(1024)).unwrap()), "Token");
    }
}
