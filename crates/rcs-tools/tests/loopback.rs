use rcs_net::{session::set_local_ssh_service, HostServer, HostServerConfig};
use rcs_protocol::MediaCodec;
use rcs_tools::Tools;
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn host() -> HostServer {
    HostServer::bind(HostServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        token: "test-only".into(),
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

#[tokio::test]
async fn disabled_or_invalid_token_cannot_open_tools() {
    let server = host();
    let address = server.local_addr().unwrap().to_string();
    for token in ["wrong", "test-only"] {
        let result =
            rcs_net::ClientSession::ssh_stream("", "", &address, token.into(), false).await;
        assert!(result.is_err());
        if token == "test-only" {
            assert!(result.err().unwrap().to_string().contains("允许 SSH 工具"));
        }
    }
    assert_eq!(server.media_sender().client_count().await, 0);
    server.close();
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

struct Fixture(Child, std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        set_local_ssh_service(None);
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = fs::remove_dir_all(&self.1);
    }
}

#[test]
#[ignore = "requires python and asyncssh, run separately with --ignored"]
fn ssh_tools_over_rcs() {
    let root = std::env::temp_dir().join(format!("rcs-loopback-{}", rand::random::<u64>()));
    fs::create_dir(&root).unwrap();
    let remote = root.join("host");
    fs::create_dir(&remote).unwrap();
    let child = Command::new("python")
        .arg("tests/fixture.py")
        .arg(&remote)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut fixture = Fixture(child, root.clone());
    let port = BufReader::new(fixture.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    set_local_ssh_service(Some(port));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async { host() });
    let mut tools = Tools::default();
    let address = server.local_addr().unwrap().to_string();
    let send = |tools: &mut Tools, v: Value| assert_eq!(tools.dispatch(&v.to_string()), "");
    send(
        &mut tools,
        json!({"op":"open","target":{"address":address,"token":"test-only","relay":"","device":"","force":false}}),
    );
    let key = wait(&mut tools, "verify", 0);
    send(
        &mut tools,
        json!({"op":"login","login":{"user":"fixture","password":"fixture-test","fingerprint":key["fingerprint"]}}),
    );
    wait(&mut tools, "ready", 0);
    assert_eq!(rcs_net::session::ssh_connections(), 1);
    assert_eq!(runtime.block_on(server.media_sender().client_count()), 0);
    send(
        &mut tools,
        json!({"op":"list","id":1,"remote":true,"path":"/","mkdir":"test"}),
    );
    let listing = wait(&mut tools, "end", 1);
    assert_eq!(listing["data"]["entries"][0]["name"], "test", "{listing}");
    let name = "中文.bin";
    let data = vec![0x93; 512_379];
    fs::write(root.join(name), &data).unwrap();
    let file = json!({"local":root,"remote":"/test","upload":true,"size":data.len(),"name":name});
    send(&mut tools, json!({"op":"transfer","id":2,"file":file}));
    let up = wait(&mut tools, "end", 2);
    assert_eq!(up["data"], "done", "{up}");
    assert!(data == fs::read(remote.join("test").join(name)).unwrap());
    send(&mut tools, json!({"op":"transfer","id":3,"file":file}));
    assert!(!wait(&mut tools, "end", 3)["error"].is_null());
    fs::remove_file(root.join(name)).unwrap();
    let mut download = file.clone();
    download["upload"] = json!(false);
    send(&mut tools, json!({"op":"transfer","id":4,"file":download}));
    let down = wait(&mut tools, "end", 4);
    assert_eq!(down["data"], "done", "{down}");
    assert!(data == fs::read(root.join(name)).unwrap());
    send(&mut tools, json!({"op":"terminal","id":5}));
    wait(&mut tools, "output", 5);
    send(&mut tools, json!({"op":"input","id":5,"data":"test\r"}));
    wait(&mut tools, "output", 5);
    send(&mut tools, json!({"op":"stop","id":5}));
    wait(&mut tools, "end", 5);
    let local = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    send(
        &mut tools,
        json!({"op":"forward","id":6,"local":local.port(),"host":"127.0.0.1","port":8080}),
    );
    wait(&mut tools, "listening", 6);
    let mut socket = TcpStream::connect(local).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    socket.write_all(b"ping").unwrap();
    let mut msg = [0; 4];
    socket.read_exact(&mut msg).unwrap();
    assert_eq!(&msg, b"ping");
    send(&mut tools, json!({"op":"close"}));
    let deadline = Instant::now() + Duration::from_secs(3);
    while rcs_net::session::ssh_connections() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rcs_net::session::ssh_connections(), 0);
    assert!(TcpStream::connect_timeout(&local, Duration::from_millis(200)).is_err());

    send(
        &mut tools,
        json!({"op":"open","target":{"address":address,"token":"test-only","relay":"","device":"","force":false}}),
    );
    wait(&mut tools, "verify", 0);
    send(
        &mut tools,
        json!({"op":"login","login":{"user":"fixture","password":"fixture-test","fingerprint":key["fingerprint"]}}),
    );
    wait(&mut tools, "ready", 0);
    send(
        &mut tools,
        json!({"op":"forward","id":7,"local":local.port(),"host":"127.0.0.1","port":8080}),
    );
    wait(&mut tools, "listening", 7);
    set_local_ssh_service(None);
    wait(&mut tools, "error", 0);
    assert_eq!(rcs_net::session::ssh_connections(), 0);
    assert!(TcpStream::connect_timeout(&local, Duration::from_millis(200)).is_err());
    server.close();
}
