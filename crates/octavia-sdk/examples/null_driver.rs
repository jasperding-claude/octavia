use clap::Parser;
use octavia_sdk::{
    proto::{
        common::Empty,
        driver::{driver_server::Driver, DriverInfo},
    },
    sidecar,
};
use tonic::{Request, Response, Status};

struct NullDriver;
#[tonic::async_trait]
impl Driver for NullDriver {
    async fn describe(&self, _: Request<Empty>) -> Result<Response<DriverInfo>, Status> {
        Ok(Response::new(sidecar::driver_info(
            "octavia.driver.null",
            env!("CARGO_PKG_VERSION"),
        )))
    }
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = sidecar::Args::parse();
    let _log_guard = sidecar::init_logging(args.log_level).map_err(anyhow::Error::from_boxed)?;
    sidecar::serve_driver(NullDriver, args.listen).await
}
