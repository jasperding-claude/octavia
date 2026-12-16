wit_bindgen::generate!({path:"../../wit/processor.wit"});
struct Passthrough;
impl Guest for Passthrough {
    fn describe() -> String {
        r#"{"name":"passthrough","version":"0.1.0","params_schema":{}}"#.into()
    }
    fn configure(_: u32, _: String) -> Result<(), String> {
        Ok(())
    }
    fn process(batch: Vec<Sample>) -> Vec<Output> {
        batch
            .into_iter()
            .map(|s| Output {
                value: s.value,
                quality: s.quality,
                keep: true,
                flags: 0,
            })
            .collect()
    }
    fn snapshot() -> Vec<u8> {
        vec![]
    }
    fn restore(_: Vec<u8>) -> Result<(), String> {
        Ok(())
    }
}
// SAFETY: wit-bindgen owns the component ABI and emits the only exports for this world.
#[allow(unsafe_code)]
mod abi {
    use super::*;
    export!(Passthrough);
}

#[test]
fn ac_m0_01_passthrough() {
    Passthrough::configure(1, "anything".into()).unwrap();
    let out = Passthrough::process(vec![Sample {
        point: 1,
        ts: 2,
        value: -3.5,
        quality: 0x8001,
    }]);
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].value, out[0].quality, out[0].keep, out[0].flags),
        (-3.5, 0x8001, true, 0)
    );
    assert!(Passthrough::snapshot().is_empty());
    Passthrough::restore(vec![]).unwrap();
}
