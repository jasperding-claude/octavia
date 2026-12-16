use super::*;
use auth::Role::*;
use schemars::JsonSchema;
use serde::Deserialize;

macro_rules! args{
($name:ident {$($key:ident:$ty:ty),*})=>{
#[derive(Deserialize,JsonSchema)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
#[allow(dead_code)]
struct $name{$($key:$ty),*}
}}
args!(Empty {});
args!(Id { id: String });
args!(Instance { instance: String });
args!(Diff { from: u64, to: u64 });
args!(Doc { doc: Value });
args!(Apply{doc:Value,base_version:u64,dry_run:Option<bool>});
args!(Version { version: u64 });
args!(Points{device:Option<String>});
args!(Read{ids:Vec<String>});
args!(Write {
    id: String,
    value: Value
});
args!(History{points:Vec<String>,from:i64,to:i64,buckets:Option<u32>});
args!(Events{from:i64,to:i64,kind:Option<String>,limit:Option<usize>});
args!(Shelve{id:String,until:Option<i64>,r#for:Option<String>});
args!(Reload {
    id: String,
    path: String
});
args!(Fault{device:String,r#type:String,points:Option<Vec<String>>,r#for:Option<String>,delay:Option<String>,quality:Option<String>,value:Option<Value>,rate:Option<f64>,magnitude:Option<f64>,every:Option<String>,probability:Option<f64>});
args!(Name { name: String });
args!(Create {
    name: String,
    role: auth::Role
});

pub(super) struct Spec {
    pub tool: Tool,
    pub role: auth::Role,
    pub read: bool,
    pub check: fn(Value) -> Result<()>,
}
fn spec<T: JsonSchema + serde::de::DeserializeOwned + 'static>(
    name: &'static str,
    role: auth::Role,
    read: bool,
    destructive: bool,
    idem: bool,
) -> Spec {
    let tool = Tool::new(name, name.replace('.', " "), JsonObject::new())
        .with_input_schema::<T>()
        .with_annotations(
            ToolAnnotations::new()
                .read_only(read)
                .destructive(destructive)
                .idempotent(idem),
        );
    Spec {
        tool,
        role,
        read,
        check: |v| {
            serde_json::from_value::<T>(v)?;
            Ok(())
        },
    }
}
pub(super) fn specs(dev: bool) -> Vec<Spec> {
    let mut tools = vec![
        spec::<Empty>("node.health", Viewer, true, false, true),
        spec::<Empty>("node.info", Viewer, true, false, true),
        spec::<Empty>("config.get", Viewer, true, false, true),
        spec::<Empty>("config.history", Viewer, true, false, true),
        spec::<Diff>("config.diff", Viewer, true, false, true),
        spec::<Doc>("config.validate", Engineer, true, false, true),
        spec::<Apply>("config.apply", Engineer, false, true, false),
        spec::<Version>("config.rollback", Engineer, false, true, false),
        spec::<Empty>("device.list", Viewer, true, false, true),
        spec::<Id>("device.get", Viewer, true, false, true),
        spec::<Points>("point.list", Viewer, true, false, true),
        spec::<Read>("point.read", Viewer, true, false, true),
        spec::<Write>("point.write", Engineer, false, true, false),
        spec::<History>("history.query", Viewer, true, false, true),
        spec::<Events>("events.query", Viewer, true, false, true),
        spec::<Empty>("alarm.list", Viewer, true, false, true),
        spec::<Id>("alarm.ack", Operator, false, false, true),
        spec::<Shelve>("alarm.shelve", Operator, false, false, false),
        spec::<Id>("alarm.unshelve", Operator, false, false, true),
        spec::<Empty>("plugin.list", Viewer, true, false, true),
        spec::<Instance>("plugin.restart", Engineer, false, true, false),
        spec::<Reload>("processor.reload", Engineer, false, true, false),
        spec::<Fault>("simulator.inject_fault", Operator, false, true, false),
        spec::<Empty>("token.list", Admin, true, false, true),
        spec::<Create>("token.create", Admin, false, false, false),
        spec::<Name>("token.revoke", Admin, false, true, true),
    ];
    if dev {
        tools.push(spec::<Instance>("sidecar.kill", Admin, false, true, false))
    }
    tools
}
