//! Starts the program `lobster`, whose path is in `LOBSTER_BIN`, with its own database in the temporary folder.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use lobsterdb::Client;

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
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let bin = PathBuf::from(std::env::var_os("LOBSTER_BIN").expect("LOBSTER_BIN is not set"));
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("lobsterdb-rust-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        // This fails when the folder exists, so no other data is in danger.
        fs::create_dir(&folder).unwrap();
        let database = folder.join("test.lobster");
        run(&bin, &[command], &database, &[]);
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

    pub fn named_token(&self, name: &str, role: &str) -> String {
        let database = self.folder.join("test.lobster");
        let text = run(&self.bin, &["token", "add"], &database, &[name, "--role", role]);
        text.split_whitespace().find(|word| word.starts_with("lob_")).unwrap().to_owned()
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
    let mut tcp = TcpStream::connect(address).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    tcp.write_all(&[head.as_bytes(), &request.body].concat()).unwrap();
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
