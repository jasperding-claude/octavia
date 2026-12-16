use octavia_plugin_host::{read_key, sign_plugin_dir};
fn main() -> anyhow::Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [dir, key] = args.as_slice() else {
        anyhow::bail!("usage: octavia-plugin-sign DIR PRIVATE_KEY")
    };
    let (id, seed) = read_key(key.as_ref())?;
    Ok(sign_plugin_dir(
        dir,
        &id,
        &ed25519_dalek::SigningKey::from_bytes(&seed),
    )?)
}
