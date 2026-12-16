//! 由 `proto/` 生成的 gRPC 代码。模块路径与 `.proto` 的 `package` 一一对应，
//! 例如 `octavia.driver.v1` 对应 `proto::driver::v1`。

/// `octavia.common.v1`：共用类型。
pub mod common {
    pub mod v1 {
        #![allow(clippy::all)]
        tonic::include_proto!("octavia.common.v1");
    }
}

/// `octavia.driver.v1`：驱动契约。
pub mod driver {
    pub mod v1 {
        #![allow(clippy::all)]
        tonic::include_proto!("octavia.driver.v1");
    }
}

/// `octavia.storage.v1`：存储契约。
pub mod storage {
    pub mod v1 {
        #![allow(clippy::all)]
        tonic::include_proto!("octavia.storage.v1");
    }
}

/// `octavia.sink.v1`：输出契约。
pub mod sink {
    pub mod v1 {
        #![allow(clippy::all)]
        tonic::include_proto!("octavia.sink.v1");
    }
}
