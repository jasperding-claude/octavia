//! 从仓库根目录的 proto/ 生成 gRPC 代码到 OUT_DIR。生成代码不提交进仓库。

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    let proto_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../proto");
    let files = [
        "common.proto",
        "driver.proto",
        "storage.proto",
        "sink.proto",
    ]
    .map(|f| proto_dir.join(f));
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    // 用 protoc-bin-vendored 自带的 protoc，开发机和 CI 不需要另装。
    let mut config = prost_build::Config::new();
    config.protoc_executable(protoc);
    tonic_prost_build::configure().compile_with_config(config, &files, &[proto_dir])?;
    Ok(())
}
