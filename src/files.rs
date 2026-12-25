//! Files in records, and the rules for their names.

use std::fmt;
use std::str::FromStr;

use rustls::SupportedCipherSuite::{Tls12, Tls13};
use rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256;

use crate::error::Error;
use crate::json;
use crate::json::ObjectWriter;
use crate::value::is_plain;

/// A field of the type file in a record.
#[derive(Clone, PartialEq, Eq)]
pub struct FilePlace {
    /// The name of the collection.
    pub collection: String,
    /// The id of the record.
    pub id: i64,
    /// The name of the field.
    pub field: String,
}

impl FilePlace {
    /// Makes a place.
    pub fn new(collection: impl Into<String>, id: i64, field: impl Into<String>) -> Self {
        FilePlace { collection: collection.into(), id, field: field.into() }
    }

    pub(crate) fn path(&self) -> Result<String, Error> {
        if !is_plain(&self.collection) || !is_plain(&self.field) || self.id <= 0 {
            return Err(Error::refuse("a file needs a collection, an id and a field"));
        }
        let (collection, field) = (percent_encode(&self.collection), percent_encode(&self.field));
        Ok(format!("/v1/file?collection={collection}&field={field}&id={}", self.id))
    }
}

/// Hides the names.
impl fmt::Debug for FilePlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FilePlace")
    }
}

/// The SHA-256 of the content of a file. Two files with the same content have the same hash, also when their names
/// and media types are different.
///
/// It is as private as the file: with it, somebody can check a guess of the content. So `{:?}` hides it, and only
/// [`FileHash::as_str`] shows it. Do not write it into a log.
///
/// ```
/// use lobsterdb::FileHash;
///
/// let hash = FileHash::of(b"abc");
/// assert!(hash.as_str().starts_with("ba7816bf"));
/// assert_eq!(hash.as_str().parse::<FileHash>()?, hash);
/// assert!("".parse::<FileHash>().is_err());
/// # Ok::<(), lobsterdb::Error>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FileHash(String);

impl FileHash {
    /// Calculates the hash of a content.
    pub fn of(content: &[u8]) -> Self {
        // The library for TLS has this function already, and both kinds of its suites have it at the same place.
        let suite = match &TLS13_AES_128_GCM_SHA256 {
            Tls12(suite) => &suite.common,
            Tls13(suite) => &suite.common,
        };
        let sum = suite.hash_provider.hash(content);
        FileHash(sum.as_ref().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Shows the hash: 64 of the characters `0` to `9` and `a` to `f`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn into_text(self) -> String {
        self.0
    }
}

/// Accepts only the form of the server, without capital letters and spaces.
impl FromStr for FileHash {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let is_right =
            text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        if is_right {
            Ok(FileHash(text.to_owned()))
        } else {
            Err(Error::refuse("the hash of a file must have 64 of the characters 0-9 and a-f"))
        }
    }
}

/// Hides the hash.
impl fmt::Debug for FileHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileHash")
    }
}

/// What a field must have now, so that [`Client::upload_file_expecting`](crate::Client::upload_file_expecting)
/// saves a file in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpectedFile {
    /// The file with this hash.
    Hash(FileHash),
    /// No file.
    NoFile,
}

/// A file to save.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NewFile {
    /// The name without a path.
    pub name: String,
    /// The media type. With `None`, the server takes it from the name.
    pub media_type: Option<String>,
    /// The bytes of the file.
    pub content: Vec<u8>,
}

impl NewFile {
    /// Makes a file whose media type the server takes from the name.
    pub fn new(name: impl Into<String>, content: impl Into<Vec<u8>>) -> Self {
        NewFile { name: name.into(), media_type: None, content: content.into() }
    }

    /// Writes the file as a value of a record.
    pub(crate) fn write(&self, out: &mut String) -> Result<(), Error> {
        self.check_name()?;
        let mut object = ObjectWriter::start(out);
        json::write_text(object.name("name"), &self.name);
        if let Some(kind) = &self.media_type {
            json::write_text(object.name("type"), kind);
        }
        write_base64(object.name("content"), &self.content);
        object.end();
        Ok(())
    }

    /// Refuses also the characters that nobody sees and those that change the direction of the text: they
    /// can hide the real ending of a name. An old file can have such a name, so a download permits it.
    pub(crate) fn check_name(&self) -> Result<(), Error> {
        if is_file_name(&self.name) && !self.name.chars().any(is_invisible) {
            Ok(())
        } else {
            Err(Error::refuse("the name of the file is not valid"))
        }
    }
}

/// Hides the name and the content.
impl fmt::Debug for NewFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NewFile({} bytes)", self.content.len())
    }
}

/// A file from the database. Its name and content come from the person who saved it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct File {
    /// The name. Do not make a path from it.
    pub name: String,
    /// The bytes of the file.
    pub content: Vec<u8>,
    /// The hash of the content. The client has compared both. It is `None` when an older server did not send one, and
    /// then nothing was compared.
    pub sha256: Option<FileHash>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the name, the content and the hash.
impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "File({} bytes)", self.content.len())
    }
}

/// Describes a file in the result of a query.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileInfo {
    /// The name. Do not make a path from it.
    pub name: String,
    /// The media type.
    pub media_type: String,
    /// The number of bytes.
    pub size: i64,
    /// The hash of the content. It is `None` when an older server did not send one. That does not mean that there is
    /// no file.
    pub sha256: Option<FileHash>,
}

/// Hides the name and the hash.
impl fmt::Debug for FileInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FileInfo({} bytes)", self.size)
    }
}

/// Refuses names that could be a path when somebody saves the file.
pub(crate) fn is_file_name(name: &str) -> bool {
    is_plain(name) && !name.contains(['/', '\\', ':']) && !name.trim_matches([' ', '.']).is_empty()
}

/// The Unicode categories Cf, Zl and Zp.
fn is_invisible(c: char) -> bool {
    matches!(u32::from(c),
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
        | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// Encodes a text for an address or a header. The result has no space, line end or separator.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.bytes() {
        if is_unreserved(c) {
            out.push(c.into());
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

fn is_unreserved(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-._~".contains(&c)
}

/// Reads the name in `Content-Disposition`. The header must have exactly the form of the server.
pub(crate) fn download_name(header: &str) -> Option<String> {
    let encoded = header.strip_prefix("attachment; filename*=UTF-8''")?;
    let mut name = Vec::with_capacity(encoded.len());
    let mut rest = encoded.bytes();
    while let Some(c) = rest.next() {
        name.push(match c {
            b'%' => hex(rest.next()?)? * 16 + hex(rest.next()?)?,
            b'~' => return None,
            c if is_unreserved(c) => c,
            _ => return None,
        });
    }
    String::from_utf8(name).ok().filter(|name| is_file_name(name))
}

fn hex(c: u8) -> Option<u8> {
    char::from(c).to_digit(16)?.try_into().ok()
}

/// Returns the type without its parameters, in small letters, for a text such as
/// `text/plain; charset=utf-8`.
pub(crate) fn media_type(text: &str) -> Option<String> {
    if text.len() > 255 || !text.bytes().all(|c| (b' '..=b'~').contains(&c)) {
        return None;
    }
    let (kind, mut rest) = text.split_at(text.find(';').unwrap_or(text.len()));
    let (main, sub) = kind.trim_matches(' ').split_once('/')?;
    if !is_token(main) || !is_token(sub) {
        return None;
    }
    while !rest.is_empty() {
        rest = rest.strip_prefix(';')?.trim_start_matches(' ');
        if rest.is_empty() {
            break;
        }
        let (name, value) = rest.split_once('=')?;
        if !is_token(name) {
            return None;
        }
        rest = after_parameter(value)?.trim_start_matches(' ');
    }
    Some(format!("{main}/{sub}").to_ascii_lowercase())
}

/// Returns the text after a token or a text in quotes.
fn after_parameter(text: &str) -> Option<&str> {
    let Some(quoted) = text.strip_prefix('"') else {
        let (value, rest) = text.split_at(text.find([';', ' ']).unwrap_or(text.len()));
        return is_token(value).then_some(rest);
    };
    let mut is_escaped = false;
    for (at, c) in quoted.char_indices() {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '"' => return quoted.get(at + 1..),
            _ => {}
        }
    }
    None
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c))
}

/// Writes bytes as base64 with its quotes.
fn write_base64(out: &mut String, bytes: &[u8]) {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(bytes.len().div_ceil(3) * 4 + 2);
    out.push('"');
    for part in bytes.chunks(3) {
        let bits = part.iter().fold(0_usize, |bits, byte| bits << 8 | usize::from(*byte))
            << (8 * (3 - part.len()));
        for letter in 0..4 {
            let at = bits >> (18 - 6 * letter) & 63;
            let c =
                if letter > part.len() { b'=' } else { LETTERS.get(at).copied().unwrap_or(b'=') };
            out.push(c.into());
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_has_the_usual_form() {
        for (bytes, text) in
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")]
        {
            let mut out = String::new();
            write_base64(&mut out, bytes.as_bytes());
            assert_eq!(out, format!("\"{text}\""));
        }
        let mut out = String::new();
        write_base64(&mut out, &[0xFB, 0xFF, 0xFE]);
        assert_eq!(out, "\"+//+\"");
    }

    #[test]
    fn a_media_type_has_two_tokens() {
        for (text, kind) in [
            ("text/plain", "text/plain"),
            ("Text/Plain; charset=utf-8", "text/plain"),
            ("a/b; c=\"d;\\\" e\" ; f=g", "a/b"),
            ("application/json;", "application/json"),
        ] {
            assert_eq!(media_type(text).as_deref(), Some(kind), "{text}");
        }
        for text in
            ["", "text", "text/", "/plain", "a/b/c", "a/b; c", "a/b; c=\"d", "a/b\r\nX: y", "a b/c"]
        {
            assert_eq!(media_type(text), None, "{text}");
        }
    }

    #[test]
    fn a_download_name_has_exactly_one_form() {
        let name = |text: &str| download_name(&format!("attachment; filename*=UTF-8''{text}"));
        assert_eq!(name("a%20b%C3%A9.txt").as_deref(), Some("a bé.txt"));
        for text in ["", "a b", "a%2", "a%zz", "a%2Fb", "%5C", "a%00", "..", "%FF", "a~b", "C%3A"] {
            assert_eq!(name(text), None, "{text}");
        }
        assert_eq!(download_name("attachment; filename=\"a.txt\""), None);
    }
}
