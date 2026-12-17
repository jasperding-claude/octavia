use opcua::{
    nodes::Variable,
    server::{
        diagnostics::NamespaceMetadata,
        node_manager::memory::{simple_node_manager, SimpleNodeManager},
        ServerBuilder, ServerHandle,
    },
    types::*,
};
use std::path::Path;
use tokio::{net::TcpListener, task::JoinHandle};

pub struct Server {
    pub port: u16,
    pub handle: ServerHandle,
    task: JoinHandle<Result<(), String>>,
}
impl Server {
    pub async fn start(dir: &Path, port: u16, initial: i16, count: u32) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = dir.to_owned();
        let (server, handle) = tokio::task::spawn_blocking(move || {
            let mut builder = ServerBuilder::new_sample();
            if count < 1000 {
                builder.limits_mut().operational.max_nodes_per_read = 4;
            }
            let (server, handle) = builder
                .discovery_urls(vec!["/".into()])
                .host("127.0.0.1")
                .port(port)
                .pki_dir(dir)
                .trust_client_certs(true)
                .with_node_manager(simple_node_manager(
                    NamespaceMetadata {
                        namespace_uri: "urn:octavia:test".into(),
                        ..Default::default()
                    },
                    "test",
                ))
                .build()
                .unwrap();
            let nm = handle
                .node_managers()
                .get_by_name::<SimpleNodeManager>("test")
                .unwrap();
            let ns = handle.get_namespace_index("urn:octavia:test").unwrap();
            assert_eq!(ns, 2);
            let values: Vec<Variant> = vec![
                initial.into(),
                true.into(),
                (-1i8).into(),
                2u8.into(),
                3u16.into(),
                (-4i32).into(),
                5u32.into(),
                (-6i64).into(),
                7u64.into(),
                1.5f32.into(),
                2.5f64.into(),
                "hello".into(),
                LocalizedText::new("en", "text").into(),
                DateTime::ymd(2020, 1, 1).into(),
                u64::MAX.into(),
            ];
            let vars = (1..=count)
                .map(|i| {
                    let name = format!("v{i}");
                    let mut v = Variable::new(
                        &NodeId::new(ns, i),
                        name.as_str(),
                        name.as_str(),
                        values
                            .get(i as usize - 1)
                            .cloned()
                            .unwrap_or_else(|| i.into()),
                    );
                    v.set_writable(true);
                    v.set_user_access_level(v.access_level());
                    v
                })
                .collect();
            assert!(nm
                .address_space()
                .write()
                .add_variables(vars, &NodeId::objects_folder_id())
                .into_iter()
                .all(|v| v));
            (server, handle)
        })
        .await
        .unwrap();
        if count == 16 {
            let manager = handle
                .node_managers()
                .get_by_name::<SimpleNodeManager>("test")
                .unwrap();
            let subscriptions = handle.subscriptions().clone();
            let stop = handle.token().clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
                let mut n = 16u32;
                loop {
                    tokio::select! {_=stop.cancelled()=>return,_=tick.tick()=>{}}
                    n += 1;
                    manager
                        .set_value(
                            &subscriptions,
                            &NodeId::new(2, 16u32),
                            None,
                            DataValue::new_now(n),
                        )
                        .unwrap();
                }
            });
        }
        let task = tokio::spawn(server.run_with(listener));
        Self { port, handle, task }
    }
    pub fn url(&self) -> String {
        format!("opc.tcp://127.0.0.1:{}/", self.port)
    }
    pub async fn stop(self) {
        self.handle.cancel();
        self.task.await.unwrap().unwrap();
    }
}
