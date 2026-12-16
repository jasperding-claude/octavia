fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = "../../proto";
    println!("cargo:rerun-if-changed={dir}");
    let mut config = tonic_prost_build::Config::new();
    config.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);
    let files = ["common", "driver", "storage", "sink"].map(|name| format!("{dir}/{name}.proto"));
    tonic_prost_build::configure()
        .include_file("octavia.rs")
        .generate_default_stubs(true)
        .build_transport(false)
        .compile_with_config(config, &files, &[dir.to_string()])?;
    Ok(())
}
