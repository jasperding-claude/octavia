wit_bindgen::generate!({path:"../../../wit/processor.wit"});
struct Runaway;
impl Guest for Runaway {
    fn describe() -> String {
        r#"{"name":"runaway","version":"0.1.0","params_schema":{}}"#.into()
    }
    fn configure(_: u32, _: String) -> Result<(), String> {
        Ok(())
    }
    fn process(_: Vec<Sample>) -> Vec<Output> {
        loop {
            std::hint::spin_loop()
        }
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
    export!(Runaway);
}
