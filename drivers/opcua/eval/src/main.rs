use open62541::{ua, ClientBuilder};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let c = ClientBuilder::default()
        .connect(&std::env::args().nth(1).ok_or("expected endpoint")?)?
        .into_async();
    let nodes: Vec<_> = (1..=1000)
        .map(|i| (ua::NodeId::numeric(2, i), ua::AttributeId::VALUE))
        .collect();
    for _ in 0..6 {
        let t = std::time::Instant::now();
        let v = c.read_many_attributes(&nodes).await?;
        println!("open62541 {:?}", t.elapsed());
        assert_eq!(v.len(), 1000);
        assert!(v.iter().all(|x| x.value().is_some()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires the C fixture built by build.sh"]
async fn subscription_restart() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};
    use tokio::{
        process::Command,
        time::{sleep, timeout},
    };
    let url = "opc.tcp://127.0.0.1:14840/";
    let start = || async {
        let mut child = Command::new("../../../target/opcua-eval/server")
            .arg(url)
            .kill_on_drop(true)
            .stdout(std::process::Stdio::null())
            .spawn()?;
        sleep(Duration::from_millis(300)).await;
        assert!(child.try_wait()?.is_none());
        Ok::<_, std::io::Error>(child)
    };
    let mut server = start().await?;
    let client = ClientBuilder::default().connect(url)?.into_async();
    let sub = client.create_subscription().await?;
    let node = ua::NodeId::numeric(2, 1);
    let req = open62541::MonitoredItemCreateRequestBuilder::new([node.clone()])
        .sampling_interval(Some(Duration::from_millis(100)))
        .queue_size(1)
        .discard_oldest(true);
    let (_, mut item) = open62541::AsyncMonitoredItem::create(&sub, req)
        .await?
        .remove(0)?;
    let wait = Duration::from_secs(3);
    let first = timeout(wait, item.next())
        .await?
        .ok_or("no initial value")?;
    let value = ua::DataValue::new(ua::Variant::scalar(ua::UInt32::new(123)));
    client.write_value(&node, &value).await?;
    let next = timeout(wait, item.next()).await?.ok_or("no change")?;
    assert_ne!(first.value(), next.value());
    let t = Instant::now();
    server.kill().await?;
    let _new_server = start().await?;
    let result = timeout(Duration::from_secs(10), item.next()).await;
    println!("original stream after {:?}: {result:?}", t.elapsed());
    println!(
        "read on original client: {:?}",
        timeout(wait, client.read_value(&node)).await
    );
    let fresh = ClientBuilder::default().connect(url)?.into_async();
    let sub = fresh.create_subscription().await?;
    let mut monitor = sub.create_monitored_item(&node).await?;
    assert!(timeout(wait, monitor.next()).await?.is_some());
    Ok(())
}
