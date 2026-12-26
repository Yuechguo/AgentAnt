//! CLI subprocesses share a private HOME. A loopback fixture stands in for the
//! service; the complete membership workflow runs in tests/lab/test_identity_cli.py.

use std::{
    fs::{self, DirBuilder, OpenOptions, Permissions},
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use uuid::Uuid;

const LOGIN: &str = "login --proof-file proof --device desk --key login-desk";
const ISSUE: &str = "session issue g --agent route-a --key first";

struct Fixture {
    home: PathBuf,
    server: TcpListener,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.home).unwrap();
    }
}

impl Fixture {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("ant-cli-{}", Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&home).unwrap();
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(home.join("proof"))
            .unwrap();
        writeln!(file, "private-proof").unwrap();
        Self {
            home,
            server: TcpListener::bind("127.0.0.1:0").unwrap(),
        }
    }

    fn run(&self, args: &str, exit: i32) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_antcolony"))
            .current_dir(&self.home)
            .env_remove("ANTCOLONY_TOKEN")
            .env("HOME", &self.home)
            .env(
                "ANTCOLONY_URL",
                format!("http://{}", self.server.local_addr().unwrap()),
            )
            .args(args.split_whitespace())
            .output()
            .unwrap();
        for stream in [&out.stdout, &out.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("private-"));
        }
        assert_eq!(out.status.code(), Some(exit), "{args}");
        assert_eq!(out.stdout.is_empty(), exit != 0);
        assert_eq!(out.stderr.is_empty(), exit == 0);
        serde_json::from_slice(if exit == 0 { &out.stdout } else { &out.stderr }).unwrap()
    }

    fn reply(&self, args: &str, bearer: &str, status: u16, body: Value, exit: i32) -> Value {
        let server = self.server.try_clone().unwrap();
        let body = body.to_string();
        let request = thread::spawn(move || {
            let (socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
            }
            let size = headers
                .to_ascii_lowercase()
                .lines()
                .find_map(|s| s.strip_prefix("content-length: ")?.parse().ok())
                .unwrap_or(0);
            reader.read_exact(&mut vec![0u8; size]).unwrap();
            write!(reader.get_mut(), "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            headers
        });
        let result = self.run(args, exit);
        let headers = request.join().unwrap();
        assert!(headers.contains(&format!("Bearer {bearer}\r\n")));
        if status == 201 || headers.starts_with("DELETE") {
            assert!(headers.to_ascii_lowercase().contains("idempotency-key: "));
        }
        result
    }

    fn login(&self, device: &str) -> Value {
        let response = json!({"status":"logged_in","workspace_id":"lab","owner_id":"user-a",
            "device_id":device,"login_id":Uuid::new_v4(),"expires_at":4_102_444_800_u64,
            "token":format!("private-login-{device}")});
        self.reply(
            &format!("login --device {device} --proof-file proof --key login-{device}"),
            "private-proof",
            201,
            response,
            0,
        )
    }

    fn data(&self) -> PathBuf {
        let dir = self.home.join(".antcolony");
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        let mut data = None;
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            if path.file_name().unwrap() != ".lock" {
                assert!(data.replace(path).is_none());
            }
        }
        data.unwrap()
    }
}

fn issued(agent: &str) -> Value {
    json!({"status":"issued","group_id":"g","agent_id":agent,"membership_epoch":1,
        "session_id":Uuid::new_v4(),"device_id":"desk","expires_at":4_102_444_800_u64,
        "token":format!("private-session-{agent}")})
}

#[test]
fn sessions_are_selected_by_scope_not_last_login_and_replays_preserve_secrets() {
    let f = Fixture::new();
    let login = f.login("desk");
    let first_inode = f.data().metadata().unwrap().ino();
    let session = f.reply(ISSUE, "private-login-desk", 201, issued("route-a"), 0);
    let path = f.data();
    assert_ne!(first_inode, path.metadata().unwrap().ino());
    let bytes = fs::read_to_string(&path).unwrap();
    assert!(!bytes.contains("private-proof"));
    assert_eq!(
        f.reply(LOGIN, "private-proof", 201, login.clone(), 0),
        login
    );
    assert_eq!(
        f.reply(ISSUE, "private-login-desk", 201, session.clone(), 0),
        session
    );
    assert!(fs::read_to_string(&path).unwrap() == bytes);

    let other = f.reply(
        "session issue g --agent notes-a --key second",
        "private-login-desk",
        201,
        issued("notes-a"),
        0,
    );
    let choice = f.run("inbox g", 2);
    assert_eq!(choice["code"], "selection_required");
    assert_eq!(choice["options"].as_array().unwrap().len(), 2);
    f.run("--agent notes-a inbox other", 3);
    f.run("--group other --agent notes-a inbox g", 2);
    f.run("--server http://127.0.0.1:1 groups", 3);
    f.reply(
        "--agent notes-a members g",
        "private-session-notes-a",
        200,
        json!({"members":[]}),
        0,
    );
    f.login("laptop");
    assert_eq!(f.run("agents", 2)["code"], "selection_required");
    assert_eq!(
        f.run("inbox g --agent route-a", 2)["code"],
        "selection_required"
    );
    f.run("--device laptop inbox g", 3);
    f.reply(
        "--device desk --agent route-a members g",
        "private-session-route-a",
        200,
        json!({"members":[]}),
        0,
    );
    let selected = format!(
        "--session {} members g",
        session["session_id"].as_str().unwrap()
    );
    f.reply(
        &selected,
        "private-session-route-a",
        200,
        json!({"members":[]}),
        0,
    );
    f.reply(
        &format!(
            "--device desk session revoke {} --key revoke",
            other["session_id"].as_str().unwrap()
        ),
        "private-login-desk",
        200,
        json!({"status":"revoked","session_id":other["session_id"]}),
        0,
    );
    f.run("--device desk --agent notes-a inbox g", 3);
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("private-session-notes-a")
    );
    f.reply(
        "logout --device desk",
        "private-login-desk",
        200,
        json!({"status":"logged_out","login_id":login["login_id"]}),
        0,
    );
    f.run(&selected, 3);
    let remaining = fs::read_to_string(&path).unwrap();
    assert!(!remaining.contains("private-login-desk") && !remaining.contains("private-session-"));
    f.reply(
        "agents",
        "private-login-laptop",
        200,
        json!({"agents":[]}),
        0,
    );
}

#[test]
fn malformed_or_reflected_credentials_are_neither_emitted_nor_saved() {
    let f = Fixture::new();
    f.reply(
        LOGIN,
        "private-proof",
        401,
        json!({"code":"unauthenticated","request_id":"r","retryable":false,
               "safe_message":"rejected private-proof"}),
        3,
    );
    f.run("groups", 3);
    f.login("desk");
    let echo = json!({"code":"forbidden","request_id":"private-login-desk","retryable":false,
                      "safe_message":"not allowed"});
    f.reply("agents", "private-login-desk", 403, echo, 3);
    f.reply(
        "agents",
        "private-login-desk",
        200,
        json!({"agents":[{"agent_id":"private-login-desk"}]}),
        5,
    );
    let result = f.reply(ISSUE, "private-login-desk", 201, issued("wrong"), 6);
    assert_eq!(result["code"], "outcome_unknown");
    f.run("inbox g", 3);
    assert!(
        !fs::read_to_string(f.data())
            .unwrap()
            .contains("private-session-")
    );
}

#[test]
fn unsafe_proof_and_store_paths_are_rejected_before_exchange() {
    let f = Fixture::new();
    let file = f.home.join("proof");
    let link = f.home.join("link");
    fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    f.run(LOGIN, 2);
    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
    symlink(&file, &link).unwrap();
    f.run("login --proof-file link --device desk", 2);
    fs::remove_file(&link).unwrap();
    fs::hard_link(&file, &link).unwrap();
    f.run(LOGIN, 2);
    fs::remove_file(&link).unwrap();
    f.run("login --proof-file sub/../proof --device desk", 2);
    f.run("login --proof-file proof --device ../desk", 2);
    let dir = f.home.join(".antcolony");
    symlink(&f.home, &dir).unwrap();
    f.run(LOGIN, 2);
    fs::remove_file(&dir).unwrap();
    f.login("desk");
    let path = f.data();
    fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
    f.run("groups", 2);
    fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    f.run(LOGIN, 2);
    fs::remove_file(&path).unwrap();
    symlink(&file, &path).unwrap();
    f.run("groups", 2);
    f.run(LOGIN, 2);
}
