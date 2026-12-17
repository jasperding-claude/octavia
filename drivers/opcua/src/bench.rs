use super::fixture::Server;
use opcua::{
    client::{ClientBuilder, IdentityToken},
    types::*,
};
#[tokio::test(flavor = "multi_thread")]
#[ignore = "release benchmark"]
async fn ac_m8_01_read_1000() {
    let dir = tempfile::tempdir().unwrap();
    let server = if std::env::var_os("OPEN62541_BENCH").is_none() {
        Some(Server::start(&dir.path().join("server"), 0, 42, 1000).await)
    } else {
        None
    };
    let url = server
        .as_ref()
        .map(Server::url)
        .unwrap_or_else(|| "opc.tcp://127.0.0.1:4840/".into());
    let path = dir.path().join("client");
    let mut client = tokio::task::spawn_blocking(move || {
        ClientBuilder::new()
            .application_name("bench")
            .application_uri("urn:bench")
            .pki_dir(path)
            .create_sample_keypair(true)
            .client()
            .unwrap()
    })
    .await
    .unwrap();
    let (session, events) = client
        .connect_to_matching_endpoint(
            (
                url.as_str(),
                "None",
                MessageSecurityMode::None,
                UserTokenPolicy::anonymous(),
            ),
            IdentityToken::Anonymous,
        )
        .await
        .unwrap();
    let task = events.spawn();
    assert!(session.wait_for_connection().await);
    let nodes: Vec<ReadValueId> = (1u32..=1000).map(|i| NodeId::new(2, i).into()).collect();
    for _ in 0..6 {
        let t = std::time::Instant::now();
        let result = session
            .read(&nodes, TimestampsToReturn::Both, 0.)
            .await
            .unwrap();
        println!("async-opcua {:?}", t.elapsed());
        assert_eq!(result.len(), 1000);
        assert!(result
            .iter()
            .all(|x| x.value.is_some() && x.status.unwrap_or(StatusCode::Good).is_good()));
    }
    if let Some(exe) = std::env::var_os("OPEN62541_BENCH") {
        assert!(tokio::process::Command::new(exe)
            .arg(url)
            .status()
            .await
            .unwrap()
            .success());
    }
    session.disconnect().await.unwrap();
    task.await.unwrap();
    if let Some(s) = server {
        s.stop().await;
    }
}
