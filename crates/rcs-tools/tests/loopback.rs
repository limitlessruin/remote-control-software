use base64::{engine::general_purpose::STANDARD, Engine};
use rcs_net::{tools::{self, ToolClient}, HostServer, HostServerConfig, ToolTarget};
use rcs_protocol::MediaCodec;
use rcs_tools::Tools;
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// The host's switch and its connection count are global.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|err| err.into_inner())
}

fn host() -> HostServer {
    host_with_token("test-only")
}

fn host_with_token(token: &str) -> HostServer {
    HostServer::bind(HostServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        token: token.into(),
        relay_token: String::new(),
        host_name: "fixture".into(),
        width: 1,
        height: 1,
        fps: 1,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: None,
        relay_addr: None,
        device_id: None,
        platform: None,
    })
    .unwrap()
}

fn target<'a>(address: &'a str, token: &'a str) -> ToolTarget<'a> {
    ToolTarget { relay: "", relay_token: "", device: "", address, token, force_relay: false }
}

fn wait(tools: &mut Tools, kind: &str, id: u32) -> Value {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        if !batch.is_empty() {
            let events: Vec<Value> = serde_json::from_str(&batch).unwrap();
            for event in events {
                if event["type"] == kind && (id == 0 || event["id"] == id) {
                    return event;
                }
                assert!(event["error"].is_null(), "{event}");
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {kind} ({id})");
}

#[tokio::test]
async fn tools_need_a_private_password() {
    let _serial = serial();
    let server = host();
    let address = server.local_addr().unwrap().to_string();
    let error = ToolClient::connect(&target(&address, "wrong")).await.err().unwrap();
    assert!(error.to_string().contains("密码不正确"), "{error:#}");
    ToolClient::connect(&target(&address, "test-only")).await.unwrap();
    assert_eq!(server.media_sender().client_count().await, 0);

    let public = host_with_token("dev-secret");
    let address = public.local_addr().unwrap().to_string();
    let error = ToolClient::connect(&target(&address, "dev-secret")).await.err().unwrap();
    assert!(error.to_string().contains("默认连接密码"), "{error:#}");
}

struct TempDir(std::path::PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn files_without_a_login() {
    let _serial = serial();
    let root = std::env::temp_dir().join(format!("rcs-files-{:x}", rand::random::<u64>()));
    let (local, remote) = (root.join("local"), root.join("remote"));
    fs::create_dir_all(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    let _cleanup = TempDir(root);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async { host() });
    let address = server.local_addr().unwrap().to_string();
    let mut tools = Tools::default();
    let send = |tools: &mut Tools, v: Value| assert_eq!(tools.dispatch(&v.to_string()), "");
    // Also reports failures, unlike `wait`.
    let end = |tools: &mut Tools, id: u32| loop {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        let events: Vec<Value> = serde_json::from_str(&batch).unwrap_or_default();
        if let Some(event) = events.into_iter().find(|e| e["type"] == "end" && e["id"] == id) {
            return event;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    send(
        &mut tools,
        json!({"op":"open","target":{"address":address,"token":"test-only","relayToken":"","relay":"","device":"","force":false}}),
    );
    wait(&mut tools, "ready", 0);

    send(&mut tools, json!({"op":"list","id":1,"remote":true,"path":remote,"mkdir":"子目录"}));
    let listing = end(&mut tools, 1);
    assert_eq!(listing["data"]["entries"][0]["name"], "子目录", "{listing}");
    assert_eq!(listing["data"]["parent"], json!(remote.parent().unwrap()));
    for (id, path, mkdir) in [(2, json!("relative"), json!(null)), (3, json!(remote), json!("../x"))] {
        send(&mut tools, json!({"op":"list","id":id,"remote":true,"path":path,"mkdir":mkdir}));
        assert!(!end(&mut tools, id)["error"].is_null());
    }

    let name = "中文.bin";
    let data: Vec<u8> = (0..20_000_003u32).map(|i| (i * 31 >> 7) as u8).collect();
    fs::write(local.join(name), &data).unwrap();
    fs::write(local.join("empty"), b"").unwrap();
    let file = |name: &str, upload: bool, size: usize| json!({"local":local,"remote":remote,"upload":upload,"size":size,"name":name});
    send(&mut tools, json!({"op":"transfer","id":10,"file":file(name, true, data.len())}));
    send(&mut tools, json!({"op":"transfer","id":11,"file":file("empty", true, 0)}));
    let first = end(&mut tools, 11);
    assert_eq!(first["data"], "done", "{first}");
    let start = Instant::now();
    while !remote.join(name).exists() && start.elapsed() < Duration::from_secs(20) {
        tools.dispatch(r#"{"op":"poll"}"#);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(data == fs::read(remote.join(name)).unwrap());

    // An existing file is never replaced, in either direction.
    for (id, upload) in [(12, true), (13, false)] {
        send(&mut tools, json!({"op":"transfer","id":id,"file":file(name, upload, data.len())}));
        let result = end(&mut tools, id);
        assert!(result["error"].as_str().unwrap().contains("已存在同名文件"), "{result}");
    }
    fs::remove_file(local.join(name)).unwrap();
    send(&mut tools, json!({"op":"transfer","id":14,"file":file(name, false, 5)}));
    assert!(!end(&mut tools, 14)["error"].is_null());
    send(&mut tools, json!({"op":"transfer","id":15,"file":file(name, false, data.len())}));
    let down = end(&mut tools, 15);
    assert_eq!(down["data"], "done", "{down}");
    assert!(data == fs::read(local.join(name)).unwrap());

    // Cancelling leaves nothing behind on the host.
    let big = fs::File::create(local.join("big")).unwrap();
    big.set_len(8 << 30).unwrap();
    send(&mut tools, json!({"op":"transfer","id":16,"file":file("big", true, 8 << 30)}));
    let has_part = || fs::read_dir(&remote).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part"));
    let start = Instant::now();
    while !has_part() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(has_part());
    send(&mut tools, json!({"op":"stop","id":16}));
    assert_eq!(end(&mut tools, 16)["data"], "cancelled");
    let start = Instant::now();
    while has_part() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!has_part() && !remote.join("big").exists());

    // Closing the workspace mid-transfer also cleans up partial files on both sides.
    send(&mut tools, json!({"op":"transfer","id":17,"file":file("big", true, 8 << 30)}));
    let start = Instant::now();
    while !has_part() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(has_part());
    send(&mut tools, json!({"op":"close"}));
    let start = Instant::now();
    while has_part() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!has_part() && !remote.join("big").exists());

    // Re-open to verify connection loss notification.
    send(
        &mut tools,
        json!({"op":"open","target":{"address":address,"token":"test-only","relayToken":"","relay":"","device":"","force":false}}),
    );
    wait(&mut tools, "ready", 0);

    runtime.block_on(async { server.close() });
    let lost = loop {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        if !batch.is_empty() {
            break batch;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(lost.contains("error"), "{lost}");
}

#[test]
fn default_password_refusal_reaches_tools_bridge() {
    let _serial = serial();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async { host_with_token("dev-secret") });
    let address = server.local_addr().unwrap().to_string();
    let mut tools = Tools::default();
    assert_eq!(
        tools.dispatch(
            &json!({"op":"open","target":{"address":address,"token":"dev-secret","relayToken":"","relay":"","device":"","force":false}}).to_string()
        ),
        ""
    );
    let start = Instant::now();
    let error = loop {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        if !batch.is_empty() {
            break batch;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(15));
    };
    assert!(error.contains("默认连接密码"), "{error}");
    runtime.block_on(async { server.close() });
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn ports_without_a_login() {
    let _serial = serial();
    // Answers each connection with everything it received, once the client has finished sending.
    let service = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = service.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for socket in service.incoming() {
            let mut socket = socket.unwrap();
            std::thread::spawn(move || {
                let mut data = Vec::new();
                socket.read_to_end(&mut data).unwrap();
                socket.write_all(&data).unwrap();
            });
        }
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async { host() });
    let address = server.local_addr().unwrap().to_string();
    let mut tools = Tools::default();
    let send = |tools: &mut Tools, v: Value| assert_eq!(tools.dispatch(&v.to_string()), "");
    send(
        &mut tools,
        json!({"op":"open","target":{"address":address,"token":"test-only","relayToken":"","relay":"","device":"","force":false}}),
    );
    wait(&mut tools, "ready", 0);
    let local = free_port();
    send(&mut tools, json!({"op":"forward","id":1,"local":local,"host":"localhost","port":port}));
    wait(&mut tools, "listening", 1);
    // More at once than the 16 streams that a normal connection allows.
    let clients: Vec<_> = (0..40u8)
        .map(|i| {
            let mut socket = TcpStream::connect(("127.0.0.1", local)).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            socket.write_all(&[i]).unwrap();
            socket
        })
        .collect();
    let clients: Vec<_> = clients
        .into_iter()
        .enumerate()
        .map(|(i, mut socket)| {
            std::thread::spawn(move || {
                let data = vec![i as u8; 300_000];
                socket.write_all(&data).unwrap();
                socket.shutdown(std::net::Shutdown::Write).unwrap();
                let mut echo = Vec::new();
                socket.read_to_end(&mut echo).unwrap();
                assert!(echo.len() == data.len() + 1 && echo.iter().all(|b| *b == i as u8));
            })
        })
        .collect();
    for client in clients {
        client.join().unwrap();
    }

    // A target that refuses is reported, and the rule stays active.
    let (bad, closed) = (free_port(), free_port());
    send(&mut tools, json!({"op":"forward","id":2,"local":bad,"host":"127.0.0.1","port":closed}));
    wait(&mut tools, "listening", 2);
    let _ = TcpStream::connect(("127.0.0.1", bad)).unwrap();
    let start = Instant::now();
    let report = loop {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        if batch.contains("forwardError") {
            break batch;
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(report.contains("无法连接"), "{report}");
    send(&mut tools, json!({"op":"stop","id":1}));
    wait(&mut tools, "end", 1);
    assert!(TcpStream::connect(("127.0.0.1", local)).is_err());
    TcpStream::connect(("127.0.0.1", bad)).unwrap();
    send(&mut tools, json!({"op":"close"}));
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", bad)).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    runtime.block_on(async { server.close() });
}

#[test]
fn terminal_without_a_login() {
    let _serial = serial();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async { host() });
    let address = server.local_addr().unwrap().to_string();
    let mut tools = Tools::default();
    let send = |tools: &mut Tools, v: Value| assert_eq!(tools.dispatch(&v.to_string()), "");
    let open = json!({"op":"open","target":{"address":address,"token":"test-only","relayToken":"","relay":"","device":"","force":false}});
    send(&mut tools, open.clone());
    wait(&mut tools, "ready", 0);
    assert_eq!(server_connections(1), 1);

    // Collects output until it contains `text`.
    let until = |tools: &mut Tools, id: u32, text: &str| {
        let (start, mut seen) = (Instant::now(), Vec::new());
        while !String::from_utf8_lossy(&seen).contains(text) {
            let waited = start.elapsed() < Duration::from_secs(20);
            assert!(waited, "no {text:?} in {:?}", String::from_utf8_lossy(&seen));
            let batch = tools.dispatch(r#"{"op":"poll"}"#);
            let events: Vec<Value> = serde_json::from_str(&batch).unwrap_or_default();
            for event in events.iter().filter(|e| e["type"] == "output" && e["id"] == id) {
                seen.extend(STANDARD.decode(event["data"].as_str().unwrap()).unwrap());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let input = |id: u32, data: &str| json!({"op":"input","id":id,"data":data});
    send(&mut tools, json!({"op":"terminal","id":1}));
    if cfg!(windows) {
        // ConPTY asks for the cursor position and waits. In the app, xterm.js answers.
        until(&mut tools, 1, "\x1b[6n");
        send(&mut tools, input(1, "\x1b[1;1R"));
    }
    send(&mut tools, json!({"op":"resize","id":1,"cols":123,"rows":45}));
    if cfg!(windows) {
        send(&mut tools, input(1, "echo \"$(6*7)中文$($Host.UI.RawUI.WindowSize.Width)\"\r"));
    } else {
        send(&mut tools, input(1, "echo $((6*7))中文$(tput cols)\r"));
    }
    until(&mut tools, 1, "42中文123");
    send(&mut tools, input(1, "exit\r"));
    let end = wait(&mut tools, "end", 1);
    assert!(end["error"].is_null(), "{end}");

    // Closing a session ends its shell, and what runs in it.
    send(&mut tools, json!({"op":"terminal","id":2}));
    #[cfg(unix)]
    {
        let file = std::env::temp_dir().join(format!("rcs-shell-{:x}", rand::random::<u64>()));
        send(&mut tools, input(2, &format!("echo $$ > '{}'; echo rea''dy\r", file.display())));
        until(&mut tools, 2, "ready");
        let pid = fs::read_to_string(&file).unwrap().trim().to_owned();
        fs::remove_file(file).unwrap();
        let alive = || {
            let kill = std::process::Command::new("kill").args(["-0", &pid]).output();
            kill.unwrap().status.success()
        };
        assert!(alive());
        send(&mut tools, json!({"op":"stop","id":2}));
        let start = Instant::now();
        while alive() {
            assert!(start.elapsed() < Duration::from_secs(5), "the shell is still running");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // The host's switch ends open connections and refuses new ones.
    tools::allow(false);
    let error = loop {
        let batch = tools.dispatch(r#"{"op":"poll"}"#);
        if batch.contains(r#""type":"error""#) {
            break batch;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(error.contains("已断开"), "{error}");
    assert_eq!(server_connections(0), 0);
    let refused = runtime.block_on(ToolClient::connect(&target(&address, "test-only")));
    assert!(refused.err().unwrap().to_string().contains("允许远程工具"));
    tools::allow(true);
    runtime.block_on(async { server.close() });
}

/// Waits a little for the count to become `expected`.
fn server_connections(expected: u32) -> u32 {
    let start = Instant::now();
    while tools::connections() != expected && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    tools::connections()
}
