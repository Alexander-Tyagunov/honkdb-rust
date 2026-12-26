//! The part of HTTP/1.1 that this API needs, and nothing else. An answer in any other form is an error,
//! because two programs could disagree about where it ends.

use std::io::{self, Read};

use zeroize::Zeroizing;

use crate::address::Token;
use crate::error::Error;

const MAX_HEAD: usize = 32 << 10;
const MAX_HEADERS: usize = 100;
/// Enough for the largest head: a token, a file name and two names in the path, each encoded.
const HEAD_SIZE: usize = 8 << 10;
const READ_SIZE: usize = 16 << 10;
/// More digits than the largest answer needs.
const MAX_CHUNK_DIGITS: usize = 8;
const MAX_LENGTH_DIGITS: usize = 19;

/// Why there is no complete answer.
#[derive(Debug)]
pub(crate) enum Broken {
    Io(io::Error),
    /// The connection ended before the answer did.
    Closed,
    Malformed,
    TooLarge,
}

/// The parts of a request before its body.
pub(crate) struct RequestHead<'a> {
    pub method: &'static str,
    pub path: &'a str,
    pub host: &'a str,
    pub token: Option<&'a Token>,
    /// Names from this crate, with values that can come from the caller.
    pub headers: &'a [(&'static str, &'a str)],
    /// Is `None` for a request without a body.
    pub length: Option<usize>,
}

impl RequestHead<'_> {
    /// The buffer has the token, so its memory is overwritten when it is dropped. It never grows, because a
    /// larger one would leave the old one in the memory.
    pub fn write(&self) -> Result<Zeroizing<Vec<u8>>, Error> {
        let length = self.length.map(|length| length.to_string());
        let mut parts = vec![self.method, " ", self.path, " HTTP/1.1"];
        let mut add = |name, value| parts.extend(["\r\n", name, ": ", value]);
        add("Host", self.host);
        for (name, value) in self.headers {
            add(name, value);
        }
        if let Some(length) = &length {
            add("Content-Length", length);
        }
        if let Some(token) = self.token {
            add("Authorization", "Bearer ");
            parts.push(token.secret());
        }
        parts.push("\r\n\r\n");
        let is_path = self.path.starts_with('/') && self.path.bytes().all(|c| c.is_ascii_graphic());
        let is_value = |text: &str| {
            !text.is_empty() && text.bytes().all(|c| c == b' ' || c.is_ascii_graphic())
        };
        let are_values =
            is_value(self.host) && self.headers.iter().all(|(_, value)| is_value(value));
        let size = parts.iter().map(|part| part.len()).sum::<usize>();
        if !is_path || !are_values || size > HEAD_SIZE {
            return Err(Error::refuse("the request is not valid"));
        }
        let mut head = Zeroizing::new(Vec::with_capacity(HEAD_SIZE));
        for part in parts {
            head.extend_from_slice(part.as_bytes());
        }
        Ok(head)
    }
}

/// How an answer tells where it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Length {
    Sized(usize),
    Chunked,
}

/// The place in a body that the client reads line by line.
pub(crate) struct Place {
    /// The bytes until the end of the part.
    left: usize,
    next: Next,
}

/// What comes after a part of a body.
enum Next {
    FirstChunk,
    Chunk,
    End,
}

impl Place {
    pub fn start(length: Length) -> Self {
        match length {
            Length::Sized(left) => Place { left, next: Next::End },
            Length::Chunked => Place { left: 0, next: Next::FirstChunk },
        }
    }
}

/// The status and the headers of an answer.
#[derive(Debug)]
pub(crate) struct Head {
    pub status: u16,
    headers: Vec<(String, String)>,
    /// Is `None` when only the end of the connection would tell the end of the answer.
    pub length: Option<Length>,
}

impl Head {
    /// Returns the value of a header that is there exactly once. The name has small letters.
    pub fn only(&self, name: &str) -> Option<&str> {
        let mut values = self.all(name);
        let first = values.next()?;
        if values.next().is_none() { Some(first) } else { None }
    }

    pub fn has(&self, name: &str) -> bool {
        self.all(name).next().is_some()
    }

    /// Tells if the server closes the connection after this answer.
    pub fn is_last(&self) -> bool {
        // An unknown option can change the meaning of the connection too.
        self.all("connection")
            .flat_map(|value| value.split(','))
            .any(|value| !value.trim().eq_ignore_ascii_case("keep-alive"))
    }

    fn all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> {
        self.headers.iter().filter(move |(other, _)| other == name).map(|(_, value)| value.as_str())
    }

    /// `bytes` ends with the empty line.
    fn parse(bytes: &[u8]) -> Result<Self, Broken> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut read = httparse::Response::new(&mut headers);
        // The parser permits a line that ends without CR, and empty lines before the first one.
        let is_strict = bytes.starts_with(b"HTTP/1.1 ") && has_strict_lines(bytes);
        let size = read.parse(bytes).map_err(|_| Broken::Malformed)?;
        if !is_strict || size != httparse::Status::Complete(bytes.len()) {
            return Err(Broken::Malformed);
        }
        let status =
            read.code.filter(|status| (100..=599).contains(status)).ok_or(Broken::Malformed)?;
        let mut head =
            Head { status, headers: Vec::with_capacity(read.headers.len()), length: None };
        for header in read.headers.iter() {
            let value = String::from_utf8_lossy(header.value).into_owned();
            head.headers.push((header.name.to_ascii_lowercase(), value));
        }
        head.length = head.read_length()?;
        Ok(head)
    }

    fn read_length(&self) -> Result<Option<Length>, Broken> {
        match (self.has("content-length"), self.has("transfer-encoding")) {
            (false, false) => Ok(None),
            (true, true) => Err(Broken::Malformed),
            (true, false) => {
                let is_number = |text: &&str| {
                    (1..=MAX_LENGTH_DIGITS).contains(&text.len())
                        && text.bytes().all(|c| c.is_ascii_digit())
                };
                let text =
                    self.only("content-length").filter(is_number).ok_or(Broken::Malformed)?;
                text.parse().map(|size| Some(Length::Sized(size))).map_err(|_| Broken::TooLarge)
            }
            (false, true) => match self.only("transfer-encoding") {
                Some(value) if value.eq_ignore_ascii_case("chunked") => Ok(Some(Length::Chunked)),
                _ => Err(Broken::Malformed),
            },
        }
    }
}

/// Each CR has an LF after it, each LF has a CR before it, and no line continues the one before.
fn has_strict_lines(bytes: &[u8]) -> bool {
    let next = bytes.iter().skip(1).chain([&0]);
    let mut previous = 0;
    bytes.iter().zip(next).all(|(c, next)| {
        let is_strict = match c {
            b'\r' => *next == b'\n',
            b'\n' => previous == b'\r' && *next != b' ' && *next != b'\t',
            _ => true,
        };
        previous = *c;
        is_strict
    })
}

/// Reads answers from a connection, and keeps the bytes that came after them.
pub(crate) struct Reader<S> {
    pub stream: S,
    buffer: Vec<u8>,
    start: usize,
}

impl<S: Read> Reader<S> {
    pub fn new(stream: S) -> Self {
        Reader { stream, buffer: Vec::new(), start: 0 }
    }

    fn unread(&self) -> &[u8] {
        self.buffer.get(self.start..).unwrap_or_default()
    }

    /// Tells if bytes came that belong to no answer.
    pub fn has_unread(&self) -> bool {
        !self.unread().is_empty()
    }

    /// Reads at least one more byte.
    fn fill(&mut self) -> Result<(), Broken> {
        if self.start == self.buffer.len() || self.start > READ_SIZE {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        let old = self.buffer.len();
        self.buffer.resize(old + READ_SIZE, 0);
        let read = loop {
            let free = self.buffer.get_mut(old..).unwrap_or_default();
            match self.stream.read(free) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                read => break read,
            }
        };
        self.buffer.truncate(old + read.as_ref().map_or(0, |count| *count));
        match read {
            Ok(0) => Err(Broken::Closed),
            Ok(_) => Ok(()),
            // TLS reports an end without its own closing message in this way.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Err(Broken::Closed),
            Err(error) => Err(Broken::Io(error)),
        }
    }

    pub fn read_head(&mut self) -> Result<Head, Broken> {
        let mut seen = 0;
        loop {
            let unread = self.unread();
            // Without this, the client would wait for the rest of a head that it refuses anyway.
            let has_start = unread.iter().zip(b"HTTP/1.1 ").all(|(c, expected)| c == expected);
            let new = unread.get(seen..).unwrap_or_default();
            let end = new.windows(4).position(|part| part == b"\r\n\r\n").map(|at| seen + at + 4);
            let has_bare_end = new.windows(2).any(|pair| matches!(pair, [c, b'\n'] if *c != b'\r'));
            if !has_start || (end.is_none() && has_bare_end) {
                return Err(Broken::Malformed);
            }
            if end.unwrap_or(unread.len()) > MAX_HEAD {
                return Err(Broken::TooLarge);
            }
            if let Some(end) = end {
                let head = Head::parse(unread.get(..end).unwrap_or_default());
                self.start += end;
                return head;
            }
            seen = unread.len().saturating_sub(3);
            self.fill()?;
        }
    }

    /// Reads a body with at most `max` bytes. A larger one is an error before the client keeps its bytes.
    pub fn read_body(&mut self, length: Length, max: usize) -> Result<Vec<u8>, Broken> {
        let mut body = Vec::new();
        match length {
            Length::Sized(size) if size > max => return Err(Broken::TooLarge),
            Length::Sized(size) => self.take(size, &mut body)?,
            Length::Chunked => loop {
                let size = self.read_chunk_size()?;
                if size > max - body.len() {
                    return Err(Broken::TooLarge);
                }
                self.take(size, &mut body)?;
                // After the last chunk, this refuses the headers that HTTP permits there.
                self.expect_line_end()?;
                if size == 0 {
                    break;
                }
            },
        }
        Ok(body)
    }

    /// Reads one line without its end. It returns nothing when the body ended correctly after the last line. A line
    /// with more than `max` bytes, or without an end, is an error.
    pub fn read_line(&mut self, place: &mut Place, max: usize) -> Result<Option<Vec<u8>>, Broken> {
        let mut line = Vec::new();
        loop {
            if place.left == 0 && !self.next_part(place)? {
                return if line.is_empty() { Ok(None) } else { Err(Broken::Malformed) };
            }
            if !self.has_unread() {
                self.fill()?;
            }
            let unread = self.unread();
            let part = unread.get(..place.left).unwrap_or(unread);
            let end = part.iter().position(|c| *c == b'\n');
            let text = part.get(..end.unwrap_or(part.len())).unwrap_or_default();
            if text.len() > max - line.len() {
                return Err(Broken::TooLarge);
            }
            line.extend_from_slice(text);
            let count = text.len() + usize::from(end.is_some());
            place.left -= count;
            self.start += count;
            if end.is_some() {
                return Ok(Some(line));
            }
        }
    }

    /// Goes to the next chunk. It returns false at the end of the body.
    fn next_part(&mut self, place: &mut Place) -> Result<bool, Broken> {
        match place.next {
            Next::End => return Ok(false),
            Next::FirstChunk => {}
            Next::Chunk => self.expect_line_end()?,
        }
        place.left = self.read_chunk_size()?;
        place.next = Next::Chunk;
        if place.left == 0 {
            self.expect_line_end()?;
            place.next = Next::End;
        }
        Ok(place.left > 0)
    }

    fn take(&mut self, mut size: usize, body: &mut Vec<u8>) -> Result<(), Broken> {
        while size > 0 {
            if !self.has_unread() {
                self.fill()?;
            }
            let unread = self.unread();
            let part = unread.get(..size).unwrap_or(unread);
            let count = part.len();
            body.extend_from_slice(part);
            size -= count;
            self.start += count;
        }
        Ok(())
    }

    fn next_byte(&mut self) -> Result<u8, Broken> {
        loop {
            if let Some(byte) = self.unread().first().copied() {
                self.start += 1;
                return Ok(byte);
            }
            self.fill()?;
        }
    }

    fn expect_line_end(&mut self) -> Result<(), Broken> {
        if self.next_byte()? == b'\r' && self.next_byte()? == b'\n' {
            Ok(())
        } else {
            Err(Broken::Malformed)
        }
    }

    /// Reads only digits and the end of the line. The server sends nothing else there.
    fn read_chunk_size(&mut self) -> Result<usize, Broken> {
        let mut size = 0;
        for count in 0..=MAX_CHUNK_DIGITS {
            let c = self.next_byte()?;
            if c == b'\r' && count > 0 {
                return if self.next_byte()? == b'\n' { Ok(size) } else { Err(Broken::Malformed) };
            }
            let digit = char::from(c).to_digit(16).ok_or(Broken::Malformed)?;
            if count == MAX_CHUNK_DIGITS {
                break;
            }
            size = size * 16 + digit as usize;
        }
        Err(Broken::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives the bytes in parts of this size, and then the end of the connection.
    struct Parts<'a>(&'a [u8], usize);

    impl Read for Parts<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let size = self.0.len().min(self.1).min(into.len());
            let (part, rest) = self.0.split_at(size);
            into[..size].copy_from_slice(part);
            self.0 = rest;
            Ok(size)
        }
    }

    const SIZED: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\nhello world";
    const CHUNKED: &[u8] =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\nX:\r\n\r\n5\r\nhello\r\n006\r\n world\r\n0\r\n\r\n";

    #[test]
    fn lines_are_the_same_in_parts_of_each_size() {
        let read = |length: Length, bytes: &[u8], part: usize, max: usize| {
            let mut reader = Reader::new(Parts(bytes, part));
            let mut place = Place::start(length);
            let mut lines = Vec::new();
            while let Some(line) = reader.read_line(&mut place, max)? {
                lines.push(String::from_utf8(line).unwrap());
            }
            // The next answer stays where it is.
            assert!(reader.read_line(&mut place, max)?.is_none());
            assert_eq!(reader.next_byte()?, b'!');
            Ok::<_, Broken>(lines)
        };
        let chunked: &[u8] = b"2\r\nab\r\n3\r\nc\n\n\r\n1\r\nd\r\n1\r\n\n\r\n0\r\n\r\n!";
        for part in 1..20 {
            let sized = read(Length::Sized(7), b"abc\n\nd\n!", part, 3).unwrap();
            assert_eq!(sized, ["abc", "", "d"], "{part}");
            assert_eq!(read(Length::Chunked, chunked, part, 3).unwrap(), sized, "{part}");
            for (length, bytes) in
                [(Length::Sized(7), &b"abc\n\nd\n!"[..]), (Length::Chunked, chunked)]
            {
                assert!(matches!(read(length, bytes, part, 2), Err(Broken::TooLarge)), "{part}");
            }
            for (length, bytes) in [
                (Length::Sized(5), &b"abc\nd!"[..]),
                (Length::Chunked, b"1\r\na\r\n0\r\n\r\n!"),
                (Length::Chunked, b"2\r\na\n0\r\n\r\n!"),
            ] {
                assert!(matches!(read(length, bytes, part, 3), Err(Broken::Malformed)), "{part}");
            }
        }
    }

    /// Returns the status, the body, and the number of bytes after the answer.
    fn read(bytes: &[u8], part: usize) -> Result<(u16, Vec<u8>, usize), Broken> {
        let mut reader = Reader::new(Parts(bytes, part));
        let head = reader.read_head()?;
        let body = reader.read_body(head.length.ok_or(Broken::Malformed)?, 1000)?;
        Ok((head.status, body, reader.unread().len() + reader.stream.0.len()))
    }

    #[test]
    fn a_complete_answer_does_not_depend_on_its_parts() {
        for answer in [SIZED, CHUNKED] {
            for part in 1..=answer.len() {
                assert_eq!(read(answer, part).unwrap(), (200, b"hello world".to_vec(), 0));
            }
            assert_eq!(read(&[answer, b"HTTP"].concat(), 7).unwrap().2, 4);
        }
    }

    #[test]
    fn a_cut_answer_is_never_complete() {
        for answer in [SIZED, CHUNKED] {
            for end in 0..answer.len() {
                for part in [1, 1000] {
                    assert!(matches!(read(&answer[..end], part), Err(Broken::Closed)), "{end}");
                }
            }
        }
    }

    /// An independent and slow reader of the strict form, for answers of this test only.
    fn expected(bytes: &[u8]) -> Option<(Vec<u8>, usize)> {
        let end = bytes.windows(4).position(|part| part == b"\r\n\r\n")? + 4;
        let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
        let values = |name: &str| -> Vec<String> {
            let fields = head.split("\r\n").filter_map(|line| line.split_once(':'));
            fields
                .filter(|(other, _)| *other == name)
                .map(|(_, value)| value.trim().to_owned())
                .collect()
        };
        let (sizes, codings) = (values("content-length"), values("transfer-encoding"));
        if let ([size], []) = (sizes.as_slice(), codings.as_slice()) {
            let size: usize = size.parse().ok()?;
            return Some((bytes.get(end..end + size)?.to_vec(), bytes.len() - end - size));
        }
        if !sizes.is_empty() || codings != ["chunked"] {
            return None;
        }
        let (mut at, mut body) = (end, Vec::new());
        loop {
            let line = bytes[at..].windows(2).position(|pair| pair == b"\r\n")?;
            let size =
                usize::from_str_radix(std::str::from_utf8(&bytes[at..at + line]).ok()?, 16).ok()?;
            at += line + 2;
            body.extend_from_slice(bytes.get(at..at.checked_add(size)?)?);
            at += size;
            if bytes.get(at..at + 2)? != b"\r\n" {
                return None;
            }
            at += 2;
            if size == 0 {
                return Some((body, bytes.len() - at));
            }
        }
    }

    #[test]
    fn a_changed_byte_never_gives_a_wrong_frame() {
        // A fixed start gives the same changes in each run.
        let mut random = 0x9E37_79B9_7F4A_7C15_u64;
        let mut accepted = 0;
        for answer in [SIZED, CHUNKED] {
            for at in 0..answer.len() {
                for _ in 0..100 {
                    random ^= random << 13;
                    random ^= random >> 7;
                    random ^= random << 17;
                    let mut changed = answer.to_vec();
                    changed[at] = random as u8;
                    let text = String::from_utf8_lossy(&changed);
                    let once = read(&changed, 1).ok();
                    assert_eq!(once, read(&changed, 1000).ok(), "{text:?}");
                    if let Some((_, body, rest)) = once {
                        accepted += 1;
                        assert_eq!(Some((body, rest)), expected(&changed), "{text:?}");
                    }
                }
            }
        }
        assert!(accepted > 100, "the test must also see answers that are still valid");
    }

    #[test]
    fn another_form_is_refused() {
        let answer = |headers: &str, body: &str| format!("HTTP/1.1 200 OK\r\n{headers}\r\n{body}");
        let chunked = |body: &str| answer("Transfer-Encoding: chunked\r\n", body);
        for text in [
            "HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "HTTP/2 200 OK\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "\r\nHTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "HTTP/1.1 20 OK\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "HTTP/1.1 999 OK\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "HTTP/1.1 200 OK\nContent-Length: 0\n\n".to_owned(),
            "HTTP/1.1 200 OK\r\nContent-Length: 0\nX: y\r\n\r\n".to_owned(),
            answer("", "hello"),
            answer("Content-Length: 5\r\nContent-Length: 5\r\n", "hello"),
            answer("Content-Length: 5, 5\r\n", "hello"),
            answer("Content-Length: +5\r\n", "hello"),
            answer("Content-Length: -5\r\n", "hello"),
            answer("Content-Length: 0x5\r\n", "hello"),
            answer("Content-Length:\r\n", ""),
            answer("Content-Length : 5\r\n", "hello"),
            answer("Content-Length: 5\r\n X: y\r\n", "hello"),
            answer("Content-Length: 99999999999999999999\r\n", ""),
            answer("Content-Length: 1001\r\n", ""),
            answer("Content-Length: 5\r\nTransfer-Encoding: chunked\r\n", "0\r\n\r\n"),
            answer("Transfer-Encoding: gzip, chunked\r\n", "0\r\n\r\n"),
            answer("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n", "0\r\n\r\n"),
            answer("Transfer-Encoding: identity\r\n", "0\r\n\r\n"),
            chunked("5;a=b\r\nhello\r\n0\r\n\r\n"),
            chunked("5 \r\nhello\r\n0\r\n\r\n"),
            chunked("000000005\r\nhello\r\n0\r\n\r\n"),
            chunked("ffffffff\r\n"),
            chunked("\r\n"),
            chunked("5\nhello\n0\n\n"),
            chunked("5\r\nhello!\r\n0\r\n\r\n"),
            chunked("0\r\nX: y\r\n\r\n"),
            answer(&"X: y\r\n".repeat(101), ""),
            answer(&format!("X: {}\r\n", "y".repeat(MAX_HEAD)), ""),
        ] {
            for part in [1, 100_000] {
                let refused = matches!(
                    read(text.as_bytes(), part),
                    Err(Broken::Malformed | Broken::TooLarge)
                );
                assert!(refused, "{:?}", text.get(..80).unwrap_or(&text));
            }
        }
    }

    #[test]
    fn many_small_chunks_do_not_fill_the_memory() {
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        let bytes = [head, b"1\r\na\r\n".repeat(99_999), b"0\r\n\r\n".to_vec()].concat();
        let mut reader = Reader::new(Parts(&bytes, 7));
        let head = reader.read_head().unwrap();
        assert_eq!(reader.read_body(head.length.unwrap(), 100_000).unwrap().len(), 99_999);
        assert!(reader.buffer.capacity() <= 8 * READ_SIZE);
    }

    #[test]
    fn a_request_has_each_header_once_and_no_line_from_a_value() {
        let token = Token::new("secret").unwrap();
        let head = |path, value| {
            let (host, headers) = ("127.0.0.1:80", [("X", value)]);
            let token = Some(&token);
            RequestHead { method: "PUT", path, host, token, headers: &headers, length: Some(3) }
                .write()
        };
        let written = head("/a", "b c").unwrap();
        let text = concat!(
            "PUT /a HTTP/1.1\r\nHost: 127.0.0.1:80\r\nX: b c\r\nContent-Length: 3\r\n",
            "Authorization: Bearer secret\r\n\r\n"
        );
        assert_eq!(std::str::from_utf8(&written).unwrap(), text);
        assert_eq!(written.capacity(), HEAD_SIZE);
        let long = "a".repeat(HEAD_SIZE);
        for value in ["", "a\rb", "a\nb", "a\0b", "a\x7fb", "a\tb", "\u{e9}", &long] {
            assert!(head("/a", value).is_err());
        }
        for path in ["", "a", "/a b", "/a\r\nX: y", "/\u{e9}"] {
            assert!(head(path, "b").is_err());
        }
    }
}
