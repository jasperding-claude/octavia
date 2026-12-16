#[test]
fn ac_m0_03_wit_contract() {
    use wit_parser::{Resolve, WorldItem, WorldKey};
    let mut resolve = Resolve::default();
    let (package, _) = resolve.push_path("../../wit/processor.wit").unwrap();
    assert_eq!(
        resolve.packages[package].name.to_string(),
        "octavia:processor@1.0.0"
    );
    let world = &resolve.worlds[resolve.packages[package].worlds["processor"]];
    assert_eq!(world.exports.len(), 5);
    for name in ["describe", "configure", "process", "snapshot", "restore"] {
        assert!(matches!(
            world.exports.get(&WorldKey::Name(name.into())),
            Some(WorldItem::Function(_))
        ));
    }
}
