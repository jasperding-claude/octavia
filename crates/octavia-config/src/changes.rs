use crate::*;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Entity {
    Node,
    Channel,
    Device,
    Point,
    Template,
    Storage,
    Sink,
    Engine,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    Added,
    Removed,
    Changed,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    pub entity: Entity,
    pub id: String,
    pub kind: Kind,
}
#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct ConfigDiff {
    pub changes: Vec<Change>,
}
impl fmt::Display for ConfigDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in &self.changes {
            writeln!(f, "{:?} {:?} {}", c.kind, c.entity, c.id)?
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Action {
    StartPluginVersion { plugin: String },
    RestartChannel { channel: String },
    UpdatePoints { device: String },
    RebuildScan { device: String },
    ReconnectDevice { device: String },
    RestartStorage { id: String },
    RestartSink { id: String },
}
#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct ChangePlan {
    pub actions: BTreeSet<Action>,
    pub requires_engine_restart: bool,
}

type Index<'a, T> = BTreeMap<&'a str, T>;
fn compare<T: PartialEq>(
    out: &mut ConfigDiff,
    entity: Entity,
    a: Index<T>,
    b: Index<T>,
    mut visit: impl FnMut(&str, Option<&T>, Option<&T>),
) {
    for id in a.keys().chain(b.keys()).copied().collect::<BTreeSet<_>>() {
        let (old, new) = (a.get(id), b.get(id));
        if old == new {
            continue;
        }
        let kind = match (old, new) {
            (None, _) => Kind::Added,
            (_, None) => Kind::Removed,
            _ => Kind::Changed,
        };
        out.changes.push(Change {
            entity,
            id: id.into(),
            kind,
        });
        visit(id, old, new)
    }
}
#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Scope {
    Update,
    Rebuild,
    Reconnect,
}
fn calculate(old: &ConfigDocument, new: &ConfigDocument) -> (ConfigDiff, ChangePlan) {
    use Action::*;
    let mut out = ConfigDiff::default();
    let mut plan = ChangePlan::default();
    let actions = &mut plan.actions;
    let mut scopes = BTreeMap::new();
    let mut affect = |id: &str, scope: Scope| {
        let s = scopes.entry(id.to_owned()).or_insert(scope);
        *s = (*s).max(scope)
    };
    if old.node != new.node {
        out.changes.push(Change {
            entity: Entity::Node,
            id: new.node.id.clone(),
            kind: Kind::Changed,
        })
    }
    fn channels(d: &ConfigDocument) -> Index<'_, (&PluginRef, &Params)> {
        d.channels
            .iter()
            .map(|c| (c.id.as_str(), (&c.driver, &c.params)))
            .collect()
    }
    let mut restarted = BTreeSet::new();
    compare(
        &mut out,
        Entity::Channel,
        channels(old),
        channels(new),
        |id, a, b| {
            restarted.insert(id.to_owned());
            actions.insert(RestartChannel { channel: id.into() });
            if let Some((driver, _)) = b {
                if a.is_none_or(|(prev, _)| prev != driver) {
                    actions.insert(StartPluginVersion {
                        plugin: String::from((*driver).clone()),
                    });
                }
            }
        },
    );
    type DeviceSettings<'a> = (
        &'a str,
        &'a Params,
        &'a Params,
        bool,
        &'a BTreeMap<String, Period>,
    );
    fn devices(d: &ConfigDocument) -> Index<'_, DeviceSettings<'_>> {
        d.channels
            .iter()
            .flat_map(|c| {
                c.devices.iter().map(|v| {
                    (
                        v.id.as_str(),
                        (c.id.as_str(), &v.params, &v.extra, v.write, &v.scan_groups),
                    )
                })
            })
            .collect()
    }
    compare(
        &mut out,
        Entity::Device,
        devices(old),
        devices(new),
        |id, a, b| {
            let scope = match (a, b) {
                (Some((c, p, e, w, _)), Some((nc, np, ne, nw, _)))
                    if (c, p, e, w) == (nc, np, ne, nw) =>
                {
                    Scope::Rebuild
                }
                _ => Scope::Reconnect,
            };
            affect(id, scope)
        },
    );
    fn points(d: &ConfigDocument) -> Index<'_, (&str, &Point)> {
        d.channels
            .iter()
            .flat_map(|c| &c.devices)
            .flat_map(|v| v.points.iter().map(|p| (p.id.as_str(), (v.id.as_str(), p))))
            .collect()
    }
    compare(
        &mut out,
        Entity::Point,
        points(old),
        points(new),
        |_, a, b| {
            let scope = match (a, b) {
                (Some((d, p)), Some((nd, q)))
                    if d == nd
                        && (p.address != q.address
                            || p.data_type != q.data_type
                            || p.length != q.length
                            || p.scan != q.scan) =>
                {
                    Scope::Rebuild
                }
                _ => Scope::Update,
            };
            for (device, _) in [a, b].into_iter().flatten() {
                affect(device, scope)
            }
        },
    );
    fn templates(d: &ConfigDocument) -> Index<'_, &Vec<Step>> {
        d.pipeline_templates
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }
    let mut changed = BTreeSet::new();
    compare(
        &mut out,
        Entity::Template,
        templates(old),
        templates(new),
        |id, _, _| {
            changed.insert(format!("tpl/{id}"));
        },
    );
    // Propagate through nested template references, including shared dependencies.
    loop {
        let size = changed.len();
        for (name, steps) in &new.pipeline_templates {
            if steps.iter().any(|s| changed.contains(&s.operator)) {
                changed.insert(format!("tpl/{name}"));
            }
        }
        if size == changed.len() {
            break;
        }
    }
    for c in &new.channels {
        for d in &c.devices {
            if d.points
                .iter()
                .flat_map(|p| &p.pipeline)
                .any(|s| changed.contains(&s.operator))
            {
                affect(&d.id, Scope::Update)
            }
        }
    }
    for c in old.channels.iter().chain(&new.channels) {
        if restarted.contains(&c.id) {
            for d in &c.devices {
                scopes.remove(&d.id);
            }
        }
    }
    for (device, scope) in scopes {
        actions.insert(match scope {
            Scope::Update => UpdatePoints { device },
            Scope::Rebuild => RebuildScan { device },
            Scope::Reconnect => ReconnectDevice { device },
        });
    }
    fn storage(d: &ConfigDocument) -> Index<'_, &Storage> {
        d.storage.iter().map(|s| (s.id.as_str(), s)).collect()
    }
    fn sinks(d: &ConfigDocument) -> Index<'_, &Sink> {
        d.sinks.iter().map(|s| (s.id.as_str(), s)).collect()
    }
    compare(
        &mut out,
        Entity::Storage,
        storage(old),
        storage(new),
        |id, _, _| {
            actions.insert(RestartStorage { id: id.into() });
        },
    );
    compare(
        &mut out,
        Entity::Sink,
        sinks(old),
        sinks(new),
        |id, _, _| {
            actions.insert(RestartSink { id: id.into() });
        },
    );
    if old.engine != new.engine {
        plan.requires_engine_restart = true;
        out.changes.push(Change {
            entity: Entity::Engine,
            id: "engine".into(),
            kind: Kind::Changed,
        })
    }
    (out, plan)
}
pub fn diff(old: &ConfigDocument, new: &ConfigDocument) -> ConfigDiff {
    calculate(old, new).0
}
pub fn plan(old: &ConfigDocument, new: &ConfigDocument) -> ChangePlan {
    calculate(old, new).1
}
