//! Opt-in smoke test. Only synthetic media and a disposable registration are sent.
use rcs_net::{ClientEvent, ClientSession, ConnectionRoute, HostServer, HostServerConfig};
use rcs_protocol::{MediaCodec, StreamProfile};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires RCS_TEST_RELAY=host:port and RCS_TEST_TOKEN"]
async fn live_relay() -> anyhow::Result<()> {
    let addr = std::env::var("RCS_TEST_RELAY")?;
    let id = format!("test-{}-{}", std::process::id(), rcs_net::now_micros());
    let token = std::env::var("RCS_TEST_TOKEN")?;
    let mut host = HostServer::bind(HostServerConfig {
        bind_addr: "0.0.0.0:0".parse()?,
        token: "live-test".into(),
        relay_token: token.clone(),
        host_name: "RCS test".into(),
        width: 1280,
        height: 720,
        fps: 60,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: None,
        relay_addr: Some(addr.clone()),
        device_id: Some(id.clone()),
        platform: Some("test".into()),
    })?;
    let sender = host.media_sender();
    sender.set_max_video_bitrate(8000);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if rcs_net::list_online_peers(&addr, &token)
                .await?
                .iter()
                .any(|p| p.device_id == id)
            {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await??;
    eprintln!("Registration and discovery OK");
    let mut client = ClientSession::connect_via_relay(
        &addr,
        token,
        id,
        "live-test".into(),
        "test".into(),
        StreamProfile::Office,
        true,
    )
    .await?;
    assert_eq!(client.route, ConnectionRoute::PublicRelay);
    client
        .send_input(rcs_protocol::InputEvent::NextDisplay)
        .await?;
    tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(event) = host.next_event().await {
            if matches!(
                event,
                rcs_net::HostEvent::Input(rcs_protocol::InputEvent::NextDisplay)
            ) {
                return Ok(());
            }
        }
        anyhow::bail!("host disconnected before display switch")
    })
    .await??;
    eprintln!("Display switch command received");
    let frame = vec![0x42; 3200];
    sender
        .send_video_frame(MediaCodec::H264AnnexB, true, 55555, &frame)
        .await;
    match tokio::time::timeout(Duration::from_secs(5), client.next_event()).await? {
        Some(ClientEvent::VideoFrame(f)) => assert_eq!(f.data.as_ref(), frame.as_slice()),
        other => anyhow::bail!("expected video, got {other:?}"),
    }
    client.close();
    host.close();
    Ok(())
}
