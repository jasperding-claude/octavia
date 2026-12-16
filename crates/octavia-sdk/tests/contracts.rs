#[test]
fn ac_m0_03_wit_contract() {
    use wit_parser::{Resolve, WorldItem, WorldKey};
    let mut resolve = Resolve::default();
    let (package, _) = resolve.push_path("../../wit/processor.wit").unwrap();
    assert_eq!(
        resolve.packages[package].name.to_string(),
        "octavia:processor@1.0.0"
    );
    let world = &resolve.worlds[resolve.packages[package].worlds["processor"]];
    assert_eq!(world.exports.len(), 5);
    for name in ["describe", "configure", "process", "snapshot", "restore"] {
        assert!(matches!(
            world.exports.get(&WorldKey::Name(name.into())),
            Some(WorldItem::Function(_))
        ));
    }
}

#[test]
fn ac_m3_subscribe_period_wire_compatibility() -> Result<(), prost::DecodeError> {
    use octavia_sdk::proto::driver::ReadBatchRequest;
    use prost::Message;
    // A pre-M3 polling request omits field 3.
    let mut request = ReadBatchRequest::decode(&b"\x0a\x01d"[..])?;
    assert_eq!(request.device_id, "d");
    assert_eq!(request.period_ms, 0);
    request.period_ms = 250;
    let bytes = request.encode_to_vec();
    assert_eq!(bytes, b"\x0a\x01d\x18\xfa\x01");
    assert_eq!(ReadBatchRequest::decode(&bytes[..])?, request);
    Ok(())
}
