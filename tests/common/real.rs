//! Starts the program `honk`, whose path is in `HONK_BIN`, with its own database in the temporary folder.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use honkdb::{Client, FileHash};
use rcgen::{KeyPair, PKCS_ED25519, SigningKey};
use serde_json::{Value as Json, json};

use super::{Reply, Request, Server};

pub struct RealServer {
    pub folder: PathBuf,
    bin: PathBuf,
    /// Starts the server, also a second time on the same port.
    serve: Command,
    process: Child,
    port: u16,
}

impl RealServer {
    /// `command` makes the database: `new` or `demo`. The server can make backups.
    pub fn start(command: &str) -> Self {
        Self::start_with(command, |serve, folder| {
            serve.arg("--backup-dir").arg(folder);
        })
    }

    /// `add` gives the server more options. It gets the folder of the database.
    pub fn start_with(command: &str, add: impl FnOnce(&mut Command, &Path)) -> Self {
        Self::start_after(command, None, add)
    }

    /// The owner of the file makes the `changes` before the server starts.
    pub fn start_after(
        command: &str,
        changes: Option<&Json>,
        add: impl FnOnce(&mut Command, &Path),
    ) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let bin = PathBuf::from(std::env::var_os("HONK_BIN").expect("HONK_BIN is not set"));
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("honkdb-rust-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        // This fails when the folder exists, so no other data is in danger.
        fs::create_dir(&folder).unwrap();
        let database = folder.join("test.honk");
        run(&bin, &[command], &database, &[]);
        if let Some(changes) = changes {
            let file = folder.join("changes.json");
            fs::write(&file, json!({ "changes": changes }).to_string()).unwrap();
            run(&bin, &["schema", "apply"], &database, &["--file", file.to_str().unwrap()]);
        }
        let log = File::create(folder.join("log")).unwrap();
        let mut more = Command::new(&bin);
        add(&mut more, &folder);
        let command = |port: u16| {
            let mut serve = Command::new(&bin);
            serve.arg("serve").arg(&database).args(["--listen", &format!("127.0.0.1:{port}")]);
            serve.args(more.get_args()).env_clear().stdin(Stdio::null());
            serve.stdout(log.try_clone().unwrap()).stderr(log.try_clone().unwrap());
            serve
        };
        // The server chooses a free port itself, so no other program can take it before.
        let process = command(0).spawn().unwrap();
        let mut server =
            RealServer { folder, serve: command(0), bin: bin.clone(), process, port: 0 };
        server.port = server.port_of_log();
        server.serve = command(server.port);
        server.wait();
        server
    }

    /// Waits until the server tells its address in its log.
    fn port_of_log(&self) -> u16 {
        for _ in 0..200 {
            let log = self.log();
            let start = log.lines().find(|line| line.starts_with(r#"{"event":"start","#));
            let port =
                start.and_then(|line| line.split_once("http://127.0.0.1:")?.1.split_once('"'));
            if let Some((port, _)) = port {
                return port.parse().unwrap();
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("the server did not start: {}", self.log());
    }

    /// Waits until the server takes connections.
    fn wait(&self) {
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("the server did not start: {}", self.log());
    }

    /// Starts the server again after [`RealServer::stop`], with the same database.
    pub fn start_again(&mut self) {
        self.process = self.serve.spawn().unwrap();
        self.wait();
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Each call makes a new token, whose name is that of its role.
    pub fn token(&self, role: &str) -> String {
        self.named_token(role, role)
    }

    /// An app that can also use the notes of agents, as far as its role permits it.
    pub fn named_token(&self, name: &str, role: &str) -> String {
        let knowledge = match role {
            "read" => "use",
            "write" => "add",
            _ => "none",
        };
        self.add_user(name, role, knowledge, &[])
    }

    /// Gives the token of an app, or the one-time password of a person.
    pub fn add_user(&self, name: &str, role: &str, knowledge: &str, more: &[&str]) -> String {
        let database = self.folder.join("test.honk");
        let options = [name, "--role", role, "--knowledge", knowledge, "--days", "1"];
        let text = run(&self.bin, &["user", "add"], &database, &[&options, more].concat());
        text.trim().to_owned()
    }

    pub fn remove_user(&self, name: &str) {
        run(&self.bin, &["user", "remove"], &self.folder.join("test.honk"), &[name]);
    }

    /// Adds a person, who joins with a one-time password.
    pub fn person(&self, name: &str, role: &str, knowledge: &str) -> Person {
        let password = self.add_user(name, role, knowledge, &["--person"]);
        let address = self.url().strip_prefix("http://").unwrap().to_owned();
        Person::join(address, &password)
    }

    /// Gives the only role of the database this rule, with the signature of a new person.
    pub fn set_role(&self, name: &str, rule: &str) {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let owner = format!("owner{}", COUNT.fetch_add(1, Ordering::Relaxed));
        self.person(&owner, "admin", "none").set_role(name, rule);
    }

    pub fn client(&self, role: &str) -> Client {
        Client::new(&self.url(), &self.token(role)).unwrap()
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.folder.join("log")).unwrap()
    }

    /// Ends the server at once, without a chance to finish its work.
    pub fn stop(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

/// Somebody who can sign. The client has no call for this, because an app cannot do it.
pub struct Person {
    pub token: String,
    key: KeyPair,
    address: String,
}

impl Person {
    fn join(address: String, password: &str) -> Self {
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        // Another public key is a text that nobody can guess here.
        let random = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let token = format!("hnk_{}", hex(random.public_key_raw()));
        let person = Person { token, key, address };
        let body = json!({
            "password": password,
            "computer": "test",
            "key_sha256": sha256(person.token.as_bytes()),
            "confirm_key": hex(person.key.public_key_raw()),
        });
        let (status, answer) = person.post("/v1/join", &body.to_string(), &[]);
        assert_eq!(status, 200, "{answer}");
        person
    }

    /// Sends a request with the signature that docs/api/README.md of HonkDB describes.
    pub fn send(&self, path: &str, body: &Json) -> (u16, Json) {
        let body = body.to_string();
        let token = ("Authorization", format!("Bearer {}", self.token));
        let (status, given) = self.post("/v1/sign", "", std::slice::from_ref(&token));
        assert_eq!(status, 200, "{given}");
        let (instance, value) =
            (given["instance"].as_str().unwrap(), given["value"].as_str().unwrap());
        let hash = sha256(body.as_bytes());
        let text = format!("honk-signature-1\n{instance}\n{value}\nPOST {path}\n{hash}\n");
        let signature = hex(&self.key.sign(text.as_bytes()).unwrap());
        self.post(path, &body, &[token, ("Honk-Signature", format!("{value}.{signature}"))])
    }

    pub fn set_role(&self, name: &str, rule: &str) {
        let roles = json!([{ "name": name, "rule": rule }]);
        let body = json!({ "changes": [{ "op": "set_roles", "roles": roles }] });
        let (status, answer) = self.send("/v1/write", &body);
        assert_eq!(status, 200, "{answer}");
    }

    fn post(&self, path: &str, body: &str, headers: &[(&str, String)]) -> (u16, Json) {
        let address = &self.address;
        let mut text = format!("POST {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n");
        for (name, value) in headers {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        if !body.is_empty() {
            text.push_str("Content-Type: application/json\r\n");
        }
        text.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        let answer = String::from_utf8(exchange(address, text.as_bytes())).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    FileHash::of(bytes).as_str().to_owned()
}

impl Drop for RealServer {
    fn drop(&mut self) {
        // The test can have stopped the server already.
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn run(bin: &Path, before: &[&str], database: &Path, after: &[&str]) -> String {
    let mut command = Command::new(bin);
    let output = command.args(before).arg(database).args(after).env_clear().output().unwrap();
    assert!(output.status.success(), "{before:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// Sends a request to the real server, and gives the bytes of its answer.
pub fn forward(request: &Request, address: &str) -> Vec<u8> {
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.path);
    for (name, value) in &request.headers {
        if !["host", "connection"].contains(&name.to_lowercase().as_str()) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str(&format!("Host: {address}\r\nConnection: close\r\n\r\n"));
    exchange(address, &[head.as_bytes(), &request.body].concat())
}

/// Sends the bytes, and gives all that comes back until the server closes the connection.
fn exchange(address: &str, bytes: &[u8]) -> Vec<u8> {
    let mut tcp = TcpStream::connect(address).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    tcp.write_all(bytes).unwrap();
    let mut answer = Vec::new();
    tcp.read_to_end(&mut answer).unwrap();
    answer
}

/// A proxy that forwards each request, but loses the answer to the first one with this method and path.
pub fn losing(server: &RealServer, method: &'static str, path: &'static str) -> Server {
    let address = server.url().strip_prefix("http://").unwrap().to_owned();
    let is_first = AtomicBool::new(true);
    Server::start(move |request| {
        let answer = forward(request, &address);
        let is_one = request.method == method && request.path.starts_with(path);
        if is_one && is_first.swap(false, Ordering::SeqCst) {
            return Reply::nothing(request);
        }
        Reply::raw(request, answer)
    })
}
