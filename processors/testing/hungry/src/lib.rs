wit_bindgen::generate!({path:"../../../wit/processor.wit"});
struct Hungry;
impl Guest for Hungry {
    fn describe() -> String {
        r#"{"name":"hungry","version":"0.1.0","params_schema":{}}"#.into()
    }
    fn configure(_: u32, _: String) -> Result<(), String> {
        Ok(())
    }
    fn process(_: Vec<Sample>) -> Vec<Output> {
        std::hint::black_box(vec![1u8; 32 << 20]);
        vec![]
    }
    fn snapshot() -> Vec<u8> {
        vec![]
    }
    fn restore(_: Vec<u8>) -> Result<(), String> {
        Ok(())
    }
}
#[allow(unsafe_code)]
mod abi {
    use super::*;
    export!(Hungry);
}
