//! Octavia 命令行。阶段 1 在 M7 实现，M0 只打印版本。

fn main() {
    println!("octavia {}", env!("CARGO_PKG_VERSION"));
}
