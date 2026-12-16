use super::*;
use tokio_stream::StreamExt;

fn point(address: &str) -> PointRef {
    PointRef {
        handle: 1,
        address: address.into(),
        data_type: "float".into(),
        ..Default::default()
    }
}
fn request() -> ReadBatchRequest {
    ReadBatchRequest {
        device_id: "d".into(),
        points: vec![point("const(v=5)")],
        period_ms: 30,
    }
}
fn connect() -> ConnectRequest {
    ConnectRequest {
        device_id: "d".into(),
        params_json: "{}".into(),
    }
}
async fn open() -> Simulator {
    let s = Simulator::default();
    s.open_session(Request::new(connect())).await.unwrap();
    s
}
async fn read(s: &Simulator) -> Value {
    Sample::try_from(
        s.read_batch(Request::new(request()))
            .await
            .unwrap()
            .into_inner()
            .samples
            .remove(0),
    )
    .unwrap()
    .value
}
fn write(address: &str, v: Value) -> Request<WriteRequest> {
    Request::new(WriteRequest {
        device_id: "d".into(),
        point: Some(point(address)),
        value: Some(v.into()),
    })
}

#[tokio::test]
async fn describe() {
    let info = Simulator::default()
        .describe(Request::new(Empty {}))
        .await
        .unwrap()
        .into_inner();
    assert!(info.supports_write && info.supports_subscribe && info.max_batch > 0);
    let p = info.plugin.unwrap();
    assert_eq!(p.id, "octavia.driver.simulator");
    assert!(
        serde_json::from_str::<Json>(&p.params_schema).unwrap()["description"]
            .as_str()
            .unwrap()
            .contains("steps")
    )
}
#[tokio::test]
async fn health() {
    assert!(
        Simulator::default()
            .health(Request::new(Empty {}))
            .await
            .unwrap()
            .into_inner()
            .healthy
    )
}
#[tokio::test]
async fn validate_address() {
    let s = Simulator::default();
    for (a, valid) in [
        ("sine()+const(v=1)", true),
        ("square(period=0)", false),
        ("const(v=x)", false),
        ("walk(min=3,max=2)", false),
        ("sine(foo=2)", false),
        ("unknown()", false),
    ] {
        assert_eq!(
            s.validate_address(Request::new(point(a)))
                .await
                .unwrap()
                .into_inner()
                .valid,
            valid
        )
    }
}
#[tokio::test]
async fn open_session() {
    let s = open().await;
    for params in [
        "[",
        "null",
        r#"{"faults":[{"type":"foo"}]}"#,
        r#"{"faults":[{"type":"freeze","probability":2}]}"#,
    ] {
        assert!(s
            .open_session(Request::new(ConnectRequest {
                params_json: params.into(),
                ..connect()
            }))
            .await
            .is_err())
    }
    assert_eq!(read(&s).await, Value::F64(5.))
}
#[tokio::test]
async fn close_session() {
    let s = open().await;
    let close = || {
        Request::new(DeviceRef {
            device_id: "d".into(),
        })
    };
    s.close_session(close()).await.unwrap();
    assert!(s.close_session(close()).await.is_err());
    assert!(s.read_batch(Request::new(request())).await.is_err())
}
#[tokio::test]
async fn read_batch() {
    let s = open().await;
    let mut r = request();
    for (ty, v) in [
        ("int", Value::I64(5)),
        ("bool", Value::Bool(true)),
        ("string", Value::Str("5".into())),
    ] {
        r.points[0].data_type = ty.into();
        let raw = s
            .read_batch(Request::new(r.clone()))
            .await
            .unwrap()
            .into_inner()
            .samples
            .remove(0);
        assert_eq!(Sample::try_from(raw).unwrap().value, v)
    }
    r.points.clear();
    assert!(s.read_batch(Request::new(r)).await.is_err())
}
#[tokio::test]
async fn write_override_and_comm() {
    let s = open().await;
    assert!(s.write(write("_fault", Value::I64(1))).await.is_err());
    s.write(write("const(v=5)", Value::F64(17.))).await.unwrap();
    assert_eq!(read(&s).await, Value::F64(17.));
    s.write(write(
        "_fault",
        Value::Str(json!({"type":"comm","for":"5s"}).to_string()),
    ))
    .await
    .unwrap();
    assert_eq!(
        s.read_batch(Request::new(request()))
            .await
            .unwrap_err()
            .code(),
        tonic::Code::Unavailable
    );
    assert_eq!(
        s.open_session(Request::new(connect()))
            .await
            .unwrap_err()
            .code(),
        tonic::Code::Unavailable
    );
    s.close_session(Request::new(DeviceRef {
        device_id: "d".into(),
    }))
    .await
    .unwrap();
    s.open_session(Request::new(connect())).await.unwrap();
    assert_eq!(read(&s).await, Value::F64(5.))
}
#[tokio::test]
async fn subscribe() {
    let s = open().await;
    let mut r = request();
    r.period_ms = 0;
    assert!(s.subscribe(Request::new(r)).await.is_err());
    let mut stream = s
        .subscribe(Request::new(request()))
        .await
        .unwrap()
        .into_inner();
    let t = Instant::now();
    for _ in 0..3 {
        assert_eq!(stream.next().await.unwrap().unwrap().samples.len(), 1)
    }
    assert!(t.elapsed() >= Duration::from_millis(55))
}
#[test]
fn ac_m3_07_waveforms() {
    for (a, t, y) in [
        ("const(v=3)+sine(amp=2,period=4,offset=1)", 1., 6.),
        ("square(period=2)", 1.5, -1.),
        ("triangle()", 0.5, 1.),
        ("sawtooth()", 0.75, 0.5),
        ("steps(values=1;5;3,hold=2s)", 8., 5.),
        ("lag(target=10,tau=1)", 1., 10. * (1. - (-1f64).exp())),
        ("walk(step=2,seed=1)", 1., -2.),
    ] {
        assert!((parse(a, 0).unwrap()(t) - y).abs() < 1e-9, "{a}")
    }
    for a in ["walk(step=3,seed=7)", "lag(target=2,noise=1,seed=7)"] {
        let mut w = parse(a, 0).unwrap();
        w(12.);
        assert_eq!(w(4.), parse(a, 1).unwrap()(4.))
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("test.csv");
    std::fs::write(&path, "a,b\n1,2\n3,4\n").unwrap();
    let mut w = parse(
        &format!("csv(file={},column=b,speed=2,loop=true)", path.display()),
        0,
    )
    .unwrap();
    assert_eq!([w(0.), w(0.5), w(1.)], [2., 4., 2.])
}
#[test]
fn ac_m3_07_faults() {
    let mut s =
        Session::new(json!({"faults":[{"type":"slow","delay":"20ms"},{"type":"freeze"}]})).unwrap();
    s.open = true;
    let (batch, delay) = s.batch(vec![point("sawtooth()")]).unwrap();
    assert_eq!(delay, Duration::from_millis(20));
    assert_eq!(
        Sample::try_from(batch.samples[0].clone()).unwrap().value,
        Value::F64(-1.)
    );
    for (spec, expected) in [
        (json!({"type":"spike","magnitude":10}), 11.),
        (json!({"type":"drift","rate":4}), 3.),
        (json!({"type":"limit","value":100,"direction":"below"}), 99.),
        (json!({"type":"invalid","value":"negative"}), -1.),
        (json!({"type":"invalid","value":"inf"}), f64::INFINITY),
        (json!({"type":"invalid","value":"-inf"}), f64::NEG_INFINITY),
    ] {
        let mut f = Fault::new(spec, 0, None).unwrap();
        let mut x = 1.;
        for _ in 0..if f.spec["type"] == "spike" { 2 } else { 1 } {
            f.apply(1, 0.5, 0., &mut x, &mut Quality::good())
        }
        assert_eq!(x, expected)
    }
    let mut f = Fault::new(
        json!({"type":"quality","quality":"uncertain","every":"2s","points":[1]}),
        0,
        None,
    )
    .unwrap();
    assert_eq!(f.active(2.5, Some(&point("a"))), Some(2.));
    assert!(f.active(3., None).is_none());
    let mut q = Quality::good();
    f.apply(1, 2.5, 2., &mut 0., &mut q);
    assert_eq!(q, Quality::uncertain(Quality::INVALID_VALUE))
}

#[tokio::test]
async fn ac_m3_07_scoped_faults_and_probability() {
    let s = Simulator::default();
    let params = json!({"seed":17,"faults":[
        {"type":"invalid","value":"inf","probability":0,"for":"1h"},
        {"type":"limit","points":["const(v=0)"],"value":90,"for":"1h"},
        {"type":"quality","points":[2],"quality":"bad","subcode":4,"for":"1h"}
    ]});
    s.open_session(Request::new(ConnectRequest {
        params_json: params.to_string(),
        ..connect()
    }))
    .await
    .unwrap();
    let mut r = request();
    r.points.push(PointRef {
        handle: 2,
        ..point("const(v=0)")
    });
    let batch = s.read_batch(Request::new(r)).await.unwrap().into_inner();
    let samples = batch
        .samples
        .into_iter()
        .map(Sample::try_from)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(samples[0].value, Value::F64(5.));
    assert!(samples[0].quality.is_good());
    assert_eq!(samples[1].value, Value::F64(91.));
    assert_eq!(samples[1].quality, Quality::bad(Quality::OUT_OF_RANGE));
}
