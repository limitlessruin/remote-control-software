//! Opt-in test against a running Windows host. It changes the size of that desktop for a moment.
use rcs_net::{ClientEvent, ClientSession};
use rcs_protocol::{DisplayInfo, Resolution, StreamProfile};
use std::time::Duration;

/// Reads until the host describes its desktop.
async fn display(client: &mut ClientSession) -> DisplayInfo {
    let wait = async {
        loop {
            if let ClientEvent::Display(info) = client.next_event().await.expect("connection ended") {
                return info;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait).await.expect("no display info")
}

/// Counts the frames of some seconds. Keeps those since the last key frame if RCS_TEST_VIDEO is a folder.
async fn record(client: &mut ClientSession, name: &str) -> u32 {
    client.request_keyframe().await.unwrap();
    let (mut video, mut frames) = (Vec::new(), 0);
    let end = tokio::time::Instant::now() + Duration::from_secs(4);
    while let Ok(Some(event)) = tokio::time::timeout_at(end, client.next_event()).await {
        if let ClientEvent::VideoFrame(frame) = event {
            if frame.is_keyframe { video.clear(); }
            video.extend_from_slice(&frame.data);
            frames += 1;
        }
    }
    println!("{frames} frames {name}");
    if let Ok(folder) = std::env::var("RCS_TEST_VIDEO") {
        std::fs::write(format!("{folder}/rcs-live-{name}.h264"), &video).unwrap();
    }
    frames
}

#[tokio::test]
#[ignore = "requires RCS_TEST_HOST=ip:port, RCS_TEST_TOKEN and consent at the monitor"]
async fn follows_the_clients_shape_and_goes_back() {
    let addr: std::net::SocketAddr = std::env::var("RCS_TEST_HOST").unwrap().parse().unwrap();
    let token = std::env::var("RCS_TEST_TOKEN").unwrap();
    let open = || ClientSession::connect(addr, token.clone(), "RCS test".into(), StreamProfile::Balanced);
    let mut client = open().await.unwrap();
    let before = display(&mut client).await;
    println!("before {before:?}");
    assert_eq!(before.current, before.original);

    record(&mut client, "before").await;
    client.set_resolution(Resolution::Shape(2360, 1640)).await.unwrap();
    let changed = display(&mut client).await;
    println!("changed to {:?}, error {:?}", changed.current, changed.error);
    let frames = record(&mut client, "after").await;
    client.shutdown().await;

    tokio::time::sleep(Duration::from_secs(14)).await;
    let mut client = open().await.unwrap();
    let after = display(&mut client).await;
    println!("after {:?}", after.current);
    client.shutdown().await;
    assert_ne!(changed.current, before.current);
    assert!(frames > 0);
    assert_eq!(after.current, before.current);
}
