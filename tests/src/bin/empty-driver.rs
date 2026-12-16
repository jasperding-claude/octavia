//! 用 sidecar 脚手架写的空驱动（验收用例 M0-04）。
//! 只实现 `Describe` 与 `Health`，其余方法返回 unimplemented。

use std::pin::Pin;
use std::process::ExitCode;

use octavia_sdk::proto::common::v1::{
    Empty, HealthReply, HealthStatus, OpenReply, PluginKind, SampleBatch,
};
use octavia_sdk::proto::driver::v1::driver_server::Driver;
use octavia_sdk::proto::driver::v1::{
    DeviceRef, DriverInfo, OpenSessionRequest, ReadBatchReply, ReadBatchRequest, SubscribeRequest,
    ValidateAddressReply, ValidateAddressRequest, WriteReply, WriteRequest,
};
use octavia_sdk::sidecar;
use tokio_stream::Stream;
use tonic::{Request, Response, Status};

const ID: &str = "octavia.driver.empty";

struct EmptyDriver;

#[tonic::async_trait]
impl Driver for EmptyDriver {
    async fn describe(&self, _: Request<Empty>) -> Result<Response<DriverInfo>, Status> {
        Ok(Response::new(DriverInfo {
            plugin: Some(sidecar::plugin_info(
                PluginKind::Driver,
                ID,
                env!("CARGO_PKG_VERSION"),
                r#"{"type":"object"}"#,
            )),
            supports_write: false,
            supports_subscribe: false,
            max_batch: 0,
        }))
    }

    async fn validate_address(
        &self,
        _: Request<ValidateAddressRequest>,
    ) -> Result<Response<ValidateAddressReply>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    async fn open_session(
        &self,
        _: Request<OpenSessionRequest>,
    ) -> Result<Response<OpenReply>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    async fn close_session(&self, _: Request<DeviceRef>) -> Result<Response<Empty>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    async fn read_batch(
        &self,
        _: Request<ReadBatchRequest>,
    ) -> Result<Response<ReadBatchReply>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    async fn write(&self, _: Request<WriteRequest>) -> Result<Response<WriteReply>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    type SubscribeStream = Pin<Box<dyn Stream<Item = Result<SampleBatch, Status>> + Send>>;

    async fn subscribe(
        &self,
        _: Request<SubscribeRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        Err(Status::unimplemented("空驱动"))
    }

    async fn health(&self, _: Request<Empty>) -> Result<Response<HealthReply>, Status> {
        Ok(Response::new(HealthReply {
            status: HealthStatus::Serving.into(),
            message: String::new(),
            details: Default::default(),
        }))
    }
}

fn main() -> ExitCode {
    sidecar::run_driver(EmptyDriver)
}
