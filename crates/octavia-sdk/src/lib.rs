//! Octavia 插件 SDK。
//!
//! 插件作者只依赖这个 crate：
//! - [`model`]：引擎内部的数据模型（值、质量码、采样、事件）及其与 gRPC 类型的转换；
//! - [`proto`]：由 `proto/` 生成的 gRPC 代码（驱动、存储、输出契约）；
//! - [`sidecar`]：sidecar 脚手架，负责参数解析、日志、本机套接字监听和退出处理。

pub mod model;
pub mod proto;
pub mod sidecar;

/// 本 SDK 实现的插件契约版本，sidecar 在 `Describe` 里原样返回。
/// 与 `proto/` 的 v1 包、`wit/` 的 `octavia:processor@1.0.0` 对应。
pub const SDK_VERSION: &str = "1.0.0";
