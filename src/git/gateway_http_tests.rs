use super::*;

#[test]
fn real_git_scopes_the_header_and_does_not_persist_it() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn server(expected: usize) -> (String, mpsc::Receiver<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut requests = Vec::new();
            while requests.len() < expected && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut data = Vec::new();
                        let mut buf = [0; 2048];
                        while !data.ends_with(b"\r\n\r\n") {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => data.extend_from_slice(&buf[..n]),
                            }
                        }
                        requests.push(String::from_utf8_lossy(&data).into_owned());
                        let body = b"001e# service=git-upload-pack\n00000000";
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.write_all(body);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("server: {e}"),
                }
            }
            let _ = tx.send(requests);
        });
        (address, rx)
    }
    fn git(args: &[&str], c: &Credential) -> std::process::Output {
        let mut cmd = Command::new("git");
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_CONFIG_COUNT")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .args(args);
        apply(&mut cmd, args, Some(c), None);
        let mut child = cmd.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("git exceeded deadline");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    }
    let (first, requests) = server(2);
    let (other, other_requests) = server(1);
    let prefix = format!("{first}/api/v1/forge-gateway/one/");
    let c = Credential {
        prefix: prefix.clone(),
        token: Arc::new(RwLock::new(Some("secret-token".into()))),
    };
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("clone");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "git::gateway::http_tests::child_clone",
        "--nocapture",
    ])
    .env("FJ_TEST_GATEWAY", &prefix)
    .env("FJ_TEST_DEST", &dest)
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env("GIT_CONFIG_GLOBAL", "/dev/null")
    .env_remove("GIT_CONFIG_COUNT")
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            panic!("fj clone exceeded deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let clone = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&clone.stderr);
    assert!(clone.status.success(), "{stderr}");
    assert!(!stderr.contains("secret-token"));
    assert!(!std::fs::read_to_string(dest.join(".git/config"))
        .unwrap()
        .contains("secret-token"));
    git(&["ls-remote", &format!("{first}/other/o/r.git")], &c);
    git(
        &[
            "ls-remote",
            &format!("{other}/api/v1/forge-gateway/one/o/r.git"),
        ],
        &c,
    );
    let seen = requests.recv_timeout(Duration::from_secs(16)).unwrap();
    let elsewhere = other_requests
        .recv_timeout(Duration::from_secs(16))
        .unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen[0]
        .to_ascii_lowercase()
        .contains("authorization: bearer secret-token"));
    assert!(!seen[1].to_ascii_lowercase().contains("authorization:"));
    assert!(!elsewhere[0].to_ascii_lowercase().contains("authorization:"));
}

#[test]
fn child_clone() {
    let Ok(prefix) = std::env::var("FJ_TEST_GATEWAY") else {
        return;
    };
    let dest = std::env::var("FJ_TEST_DEST").unwrap();
    *CREDENTIAL.write().unwrap() = Some(Credential {
        prefix: prefix.clone(),
        token: Arc::new(RwLock::new(Some("secret-token".into()))),
    });
    super::super::clone(&format!("{prefix}o/r.git"), Some(&dest)).unwrap();
}

#[test]
fn only_a_command_bound_for_the_gateway_is_given_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .status();
        assert!(status.unwrap().success());
    };
    let prefix = "https://platform.example/api/v1/forge-gateway/one/";
    let inside = format!("{prefix}o/r.git");
    git(&["init", "--quiet"]);
    git(&["remote", "add", "gw", &inside]);
    git(&[
        "remote",
        "add",
        "elsewhere",
        "https://forge.example/o/r.git",
    ]);
    git(&["remote", "add", "split", &inside]);
    git(&[
        "remote",
        "set-url",
        "--push",
        "split",
        "https://forge.example/o/r.git",
    ]);
    let bound = |args: &[&str]| targets(Some(dir.path()), args, prefix);
    assert!(bound(&["clone", "--", &inside]));
    assert!(bound(&["push", "gw", "topic"]));
    assert!(bound(&["fetch", "--quiet", "--", "split", "main"]));
    assert!(!bound(&["push", "split", "topic"]));
    assert!(!bound(&["push", "elsewhere", "gw"]));
    assert!(!bound(&["fetch"]));
}
