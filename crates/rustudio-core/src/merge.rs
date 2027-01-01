//! Three-way merge of a place: brings what was changed in a copy of a place
//! (by an agent working in its own editor) back into the open one.
//!
//! - [`stamp`] writes the copy. Every instance in it carries a `UniqueId`
//!   that is its number in the stamp, so it is found again whatever it was
//!   renamed to or moved under.
//! - The editor that opens the copy saves it once untouched (`base`) and
//!   again when the work is done (`result`). Both went through the same load
//!   and save, so only real changes differ between them.
//! - [`plan`] compares the two and checks each change against the open place:
//!   where the person changed the same thing meanwhile, it is a conflict.
//! - [`apply`] makes the changes as one undo step. A conflict keeps the
//!   person's version unless told otherwise.

use std::collections::{HashMap, HashSet};

use rbx_dom_weak::types::{Content, Ref, UniqueId, Variant};
use rbx_dom_weak::{ustr, Ustr, WeakDom};

use crate::doc::{self, Change, Document};

/// Ids and server-side values that say nothing about the work done.
const SKIP_PROPS: &[&str] = &["UniqueId", "HistoryId", "SourceAssetId", "ScriptGuid", "CurrentCamera"];

/// What a copy was made from.
pub struct Stamp {
    nonce: i64,
    /// The open place's instance by its number in the copy.
    refs: Vec<Ref>,
    /// The open place as it was when the copy was made (shares its storage).
    orig: WeakDom,
}

/// An instance's identity in `base` and `result`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Root,
    Stamp(usize),
    /// One the worker's editor made itself (a service, the camera), or a new one.
    Path(String),
}

struct Index {
    by_key: HashMap<Key, Ref>,
    keys: HashMap<Ref, Key>,
    /// Parents before children.
    order: Vec<Ref>,
}

enum Op {
    Set { target: Ref, name: Ustr, value: Option<Variant> },
    Rename { target: Ref, name: String },
    /// `parent` is an instance of `result`.
    Move { target: Ref, parent: Ref },
    /// `root` and `parent` are instances of `result`.
    Add { root: Ref, parent: Ref },
    Remove { target: Ref },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Moved,
    Renamed,
    Changed,
}

pub struct Item {
    pub kind: Kind,
    pub path: String,
    pub class: String,
    /// The property, the new name or the new parent.
    pub detail: String,
    /// Why the person's version and this change clash.
    pub conflict: Option<String>,
    op: Op,
}

pub struct Plan {
    pub items: Vec<Item>,
    /// Changes that can't be brought over at all.
    pub notes: Vec<String>,
    result: WeakDom,
    /// `result`'s instances in the open place.
    map: HashMap<Ref, Ref>,
}

impl Plan {
    pub fn conflicts(&self) -> usize {
        self.items.iter().filter(|i| i.conflict.is_some()).count()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub applied: usize,
    /// Conflicts left as the person has them.
    pub kept: usize,
    /// Changes whose place is gone.
    pub skipped: usize,
}

/// The open place as a binary place file to work in, and what is needed to
/// merge it back.
pub fn stamp(d: &Document) -> Result<(Stamp, Vec<u8>), String> {
    let (mut dom, roots) = d.save_snapshot();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |t| (t.as_nanos() as i64 & 0x3fff_ffff_ffff_ffff) | 1);
    let mut refs = Vec::new();
    for root in &roots {
        refs.extend(dom.descendants_of(*root).map(|i| i.referent()));
    }
    for (n, r) in refs.iter().enumerate() {
        let index = u32::try_from(n + 1).map_err(|_| "the place has too many instances")?;
        if let Some(i) = dom.get_by_ref_mut(*r) {
            i.properties.insert(ustr("UniqueId"), Variant::UniqueId(UniqueId::new(index, 1, nonce)));
        }
    }
    let mut out = Vec::new();
    doc::local_to_writer(&dom, &roots, false, &mut out)?;
    Ok((Stamp { nonce, refs, orig: d.dom.clone() }, out))
}

impl Stamp {
    fn number(&self, dom: &WeakDom, r: Ref) -> Option<usize> {
        match dom.get_by_ref(r)?.properties.get(&ustr("UniqueId")) {
            Some(Variant::UniqueId(u)) if u.random() == self.nonce && u.time() == 1 => {
                (u.index() as usize).checked_sub(1).filter(|n| *n < self.refs.len())
            }
            _ => None,
        }
    }

    fn index(&self, dom: &WeakDom) -> Index {
        let mut ix = Index { by_key: HashMap::new(), keys: HashMap::new(), order: Vec::new() };
        let root = dom.root_ref();
        ix.by_key.insert(Key::Root, root);
        ix.keys.insert(root, Key::Root);
        let mut stack = vec![root];
        while let Some(p) = stack.pop() {
            let Some(inst) = dom.get_by_ref(p) else { continue };
            let base = match &ix.keys[&p] {
                Key::Root => String::new(),
                Key::Stamp(n) => format!("@{n}"),
                Key::Path(s) => s.clone(),
            };
            let mut seen: HashMap<String, usize> = HashMap::new();
            for c in inst.children() {
                let Some(ci) = dom.get_by_ref(*c) else { continue };
                let key = match self.number(dom, *c).map(Key::Stamp).filter(|k| !ix.by_key.contains_key(k)) {
                    Some(k) => k,
                    None => {
                        let step = format!("{base}/{}:{}", ci.class, ci.name);
                        let n = seen.entry(step.clone()).or_default();
                        *n += 1;
                        Key::Path(format!("{step}#{n}"))
                    }
                };
                ix.by_key.insert(key.clone(), *c);
                ix.keys.insert(*c, key);
                ix.order.push(*c);
                stack.push(*c);
            }
        }
        ix
    }
}

/// A value that is what an instance without the property has. (A binary
/// place stores a property for all instances of a class or for none, so one
/// instance's change makes the others' defaults appear.)
fn is_unset(class: &str, name: &str, v: &Variant) -> bool {
    let empty = match v {
        Variant::Ref(r) => r.is_none(),
        Variant::String(s) => s.is_empty(),
        Variant::BinaryString(b) => AsRef::<[u8]>::as_ref(b).is_empty(),
        Variant::SharedString(s) => s.data().is_empty(),
        Variant::Attributes(a) => a.is_empty(),
        Variant::Tags(t) => t.is_empty(),
        Variant::ContentId(c) => c.as_str().is_empty(),
        Variant::Content(c) => c.as_uri().is_none_or(str::is_empty) && c.as_object().is_none(),
        Variant::UniqueId(u) => u.is_nil(),
        _ => false,
    };
    empty
        || [doc::class_default(class, name), doc::studio_default(class, name), doc::constructor_default(class, name)]
            .iter()
            .flatten()
            .any(|d| d == v)
}

fn same_value(a: (&Index, &Variant), b: (&Index, &Variant)) -> bool {
    let same_ref = |x: Ref, y: Ref| a.0.keys.get(&x) == b.0.keys.get(&y);
    match (a.1, b.1) {
        (Variant::Ref(x), Variant::Ref(y)) => same_ref(*x, *y),
        (Variant::Content(x), Variant::Content(y)) => match (x.as_object(), y.as_object()) {
            (Some(x), Some(y)) => same_ref(x, y),
            _ => x == y,
        },
        (x, y) => x == y,
    }
}

fn path(dom: &WeakDom, r: Ref) -> String {
    let mut names = Vec::new();
    let mut cur = r;
    while let Some(i) = dom.get_by_ref(cur) {
        if cur == dom.root_ref() {
            break;
        }
        names.push(i.name.as_str());
        cur = i.parent();
    }
    names.reverse();
    names.join(".")
}

/// The camera people and agents look around with isn't part of the work.
fn is_view_camera(dom: &WeakDom, r: Ref) -> bool {
    dom.get_by_ref(r).is_some_and(|i| i.class == "Camera" && dom.get_by_ref(i.parent()).is_some_and(|p| p.class == "Workspace"))
}

/// Whether anything at or under `r` changed in the open place since the stamp.
fn touched(orig: &WeakDom, now: &WeakDom, r: Ref) -> bool {
    let (Some(a), Some(b)) = (orig.get_by_ref(r), now.get_by_ref(r)) else { return true };
    a.name != b.name
        || a.children() != b.children()
        || props_differ(a, b)
        || a.children().iter().any(|c| touched(orig, now, *c))
}

fn props_differ(a: &rbx_dom_weak::Instance, b: &rbx_dom_weak::Instance) -> bool {
    a.properties.iter().any(|(k, v)| !SKIP_PROPS.contains(&k.as_str()) && b.properties.get(k) != Some(v))
        || b.properties.iter().any(|(k, _)| !SKIP_PROPS.contains(&k.as_str()) && a.properties.get(k).is_none())
}

/// What `result` changed since `base`, checked against the open place.
pub fn plan(stamp: &Stamp, base: &WeakDom, result: WeakDom, d: &Document) -> Plan {
    let (bi, ri) = (stamp.index(base), stamp.index(&result));
    let mut items = Vec::new();
    let mut notes = Vec::new();
    let mut map: HashMap<Ref, Ref> = HashMap::from([(result.root_ref(), d.dom.root_ref())]);
    // Instances that only the worker's editor has: nothing of theirs is merged.
    let mut ignored: HashSet<Ref> = HashSet::new();
    // New instances that come over with an ancestor.
    let mut carried: HashSet<Ref> = HashSet::new();
    for r in &ri.order {
        if let Key::Stamp(n) = &ri.keys[r] {
            map.insert(*r, stamp.refs[*n]);
        }
    }
    for &r in &ri.order {
        let inst = result.get_by_ref(r).unwrap();
        let class = inst.class.as_str();
        let parent = inst.parent();
        let key = &ri.keys[&r];
        let item = |kind, detail: String, conflict, op| Item { kind, path: path(&result, r), class: class.to_string(), detail, conflict, op };
        let in_base = bi.by_key.get(key).copied();
        let (Some(br), Key::Stamp(n)) = (in_base, key) else {
            // A service, whoever made it, is the open place's one.
            if parent == result.root_ref() {
                match d.find_child(d.dom.root_ref(), class) {
                    Some(s) => {
                        map.insert(r, s);
                    }
                    None if in_base.is_some() => {
                        ignored.insert(r);
                    }
                    None if doc::is_service(class) => {
                        carried.insert(r);
                        items.push(item(Kind::Added, String::new(), None, Op::Add { root: r, parent }));
                    }
                    None => {
                        ignored.insert(r);
                        notes.push(format!("{} can't be placed directly under the game", path(&result, r)));
                    }
                }
                continue;
            }
            if in_base.is_some() || ignored.contains(&parent) {
                ignored.insert(r);
            } else if carried.contains(&parent) {
                carried.insert(r);
            } else {
                carried.insert(r);
                let gone = map.get(&parent).is_none_or(|p| !d.exists(*p));
                if gone {
                    notes.push(format!("{}: its parent was deleted in your place", path(&result, r)));
                } else {
                    items.push(item(Kind::Added, String::new(), None, Op::Add { root: r, parent }));
                }
            }
            continue;
        };
        let target = stamp.refs[*n];
        let was = base.get_by_ref(br).unwrap();
        let orig = stamp.orig.get_by_ref(target);
        let now = d.dom.get_by_ref(target);
        let before = items.len();
        if was.name != inst.name {
            let clash = now.zip(orig).filter(|(n, o)| n.name != o.name && n.name != inst.name).map(|(n, _)| format!("you renamed it to {}", n.name));
            items.push(item(Kind::Renamed, format!("was {}", was.name), clash, Op::Rename { target, name: inst.name.clone() }));
        }
        if bi.keys.get(&was.parent()) != ri.keys.get(&parent) && !ignored.contains(&parent) {
            let clash = now.zip(orig).filter(|(n, o)| n.parent() != o.parent()).map(|_| "you moved it too".to_string());
            let gone = map.get(&parent).is_some_and(|p| !d.exists(*p));
            let clash = clash.or_else(|| gone.then(|| "you deleted what it went into".to_string()));
            items.push(item(Kind::Moved, format!("was {}", path(base, br)), clash, Op::Move { target, parent }));
        }
        if !is_view_camera(&result, r) {
            let mut names: Vec<Ustr> = was.properties.iter().chain(inst.properties.iter()).map(|(k, _)| *k).collect();
            names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            names.dedup();
            for name in names {
                if SKIP_PROPS.contains(&name.as_str()) {
                    continue;
                }
                let (old, new) = (was.properties.get(&name), inst.properties.get(&name));
                let same = match (old, new) {
                    (Some(a), Some(b)) => same_value((&bi, a), (&ri, b)),
                    (Some(v), None) | (None, Some(v)) => is_unset(class, &name, v),
                    (None, None) => true,
                };
                if same {
                    continue;
                }
                let clash = now.zip(orig).and_then(|(n, o)| {
                    let (n, o) = (n.properties.get(&name), o.properties.get(&name));
                    (n != o && n != new).then(|| "you changed it too".to_string())
                });
                items.push(item(Kind::Changed, name.to_string(), clash, Op::Set { target, name, value: new.cloned() }));
            }
        }
        if now.is_none() && items.len() > before {
            items.truncate(before);
            notes.push(format!("{}: changed by the agent, deleted in your place", path(&result, r)));
        }
    }
    for &br in &bi.order {
        let Key::Stamp(n) = &bi.keys[&br] else { continue };
        if ri.by_key.contains_key(&bi.keys[&br]) {
            continue;
        }
        let was = base.get_by_ref(br).unwrap();
        // Under something else that was deleted: goes with it.
        if !bi.keys.get(&was.parent()).is_some_and(|k| ri.by_key.contains_key(k)) {
            continue;
        }
        let target = stamp.refs[*n];
        if !d.exists(target) {
            continue;
        }
        if !d.can_edit_structure(target) {
            notes.push(format!("{} can't be deleted", path(base, br)));
            continue;
        }
        let conflict = touched(&stamp.orig, &d.dom, target).then(|| "you changed it, or something in it".to_string());
        items.push(Item { kind: Kind::Removed, path: path(base, br), class: was.class.to_string(), detail: String::new(), conflict, op: Op::Remove { target } });
    }
    Plan { items, notes, result, map }
}

/// Makes the plan's changes as one undo step named `label`.
/// `take_theirs`: conflicts get the agent's version instead of staying as they are.
pub fn apply(plan: Plan, d: &mut Document, label: &str, take_theirs: bool) -> Applied {
    let Plan { items, mut result, map, .. } = plan;
    let mut done = Applied::default();
    let mut changes = Vec::new();
    let mut new_roots = Vec::new();
    // What should have been moved and wasn't: it must not go with its old parent.
    let mut stranded: Vec<Ref> = Vec::new();
    let items: Vec<Item> = items
        .into_iter()
        .filter(|i| {
            let keep = i.conflict.is_none() || take_theirs;
            done.kept += usize::from(!keep);
            if let (false, Op::Move { target, .. }) = (keep, &i.op) {
                stranded.push(*target);
            }
            keep
        })
        .collect();
    // Old instances that were moved into new ones stay out of what is carried over.
    for i in &items {
        if let Op::Add { root, .. } = &i.op {
            let old: Vec<Ref> = result.descendants_of(*root).map(|i| i.referent()).filter(|r| map.contains_key(r)).collect();
            let top = result.root_ref();
            for r in old {
                result.transfer_within(r, top);
            }
        }
    }
    let at = |r: Ref| map.get(&r).copied().unwrap_or(r);
    for i in &items {
        let Op::Add { root, parent } = &i.op else { continue };
        let parent = at(*parent);
        if !d.exists(parent) {
            done.skipped += 1;
            continue;
        }
        let tree: Vec<Ref> = result.descendants_of(*root).map(|i| i.referent()).collect();
        for r in tree {
            if let Some(inst) = result.get_by_ref_mut(r) {
                let refs: Vec<(Ustr, Variant)> = inst.properties.iter().filter_map(|(k, v)| Some((*k, moved_ref(v, &at)?))).collect();
                for (k, v) in refs {
                    inst.properties.insert(k, v);
                }
            }
        }
        result.transfer(*root, &mut d.dom, parent);
        changes.push(Change::Create { r: *root, parent });
        new_roots.push(*root);
        done.applied += 1;
    }
    for i in items {
        let ok = match i.op {
            Op::Add { .. } => continue,
            Op::Move { target, parent } => {
                let parent = at(parent);
                match d.reparent_live(target, parent) {
                    Some(old) if d.dom.get_by_ref(target).is_some_and(|i| i.parent() == parent) => {
                        changes.push(Change::Parent { r: target, old, new: parent });
                        true
                    }
                    _ => {
                        stranded.push(target);
                        false
                    }
                }
            }
            Op::Rename { target, name } => d.dom.get_by_ref_mut(target).is_some_and(|inst| {
                let old = std::mem::replace(&mut inst.name, name.clone());
                changes.push(Change::Name { r: target, old, new: name });
                true
            }),
            Op::Set { target, name, value } => {
                let value = value.map(|v| moved_ref(&v, &at).unwrap_or(v));
                d.dom.get_by_ref_mut(target).is_some_and(|inst| {
                    let old = match &value {
                        Some(v) => inst.properties.insert(name, v.clone()),
                        None => inst.properties.remove(&name),
                    };
                    changes.push(Change::Prop { r: target, name, old, new: value });
                    true
                })
            }
            Op::Remove { target } if stranded.iter().any(|s| is_inside(&d.dom, *s, target)) => false,
            Op::Remove { target } => match d.remove_to_limbo(target) {
                Some((r, parent)) => {
                    changes.push(Change::Remove { r, parent });
                    true
                }
                None => false,
            },
        };
        if ok {
            done.applied += 1;
        } else {
            done.skipped += 1;
        }
    }
    d.renew_script_guids(&new_roots);
    d.strip_cloned_ids(&new_roots);
    d.record_changes(label, changes);
    done
}

fn is_inside(dom: &WeakDom, r: Ref, top: Ref) -> bool {
    std::iter::successors(dom.get_by_ref(r).map(|i| i.parent()), |p| dom.get_by_ref(*p).map(|i| i.parent())).any(|p| p == top)
}

/// A reference value pointed at the open place's instance.
fn moved_ref(v: &Variant, at: &impl Fn(Ref) -> Ref) -> Option<Variant> {
    match v {
        Variant::Ref(r) if r.is_some() => Some(Variant::Ref(at(*r))),
        Variant::Content(c) => c.as_object().map(|r| Variant::Content(Content::from_referent(at(r)))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::Vector3;
    use rbx_dom_weak::InstanceBuilder;

    fn add(d: &mut Document, parent: Ref, class: &str, name: &str) -> Ref {
        d.insert(parent, InstanceBuilder::new(class).with_name(name))
    }

    fn named(d: &Document, name: &str) -> Ref {
        d.find_named(d.dom.root_ref(), name).unwrap_or_else(|| panic!("no {name}"))
    }

    fn set(d: &mut Document, name: &str, prop: &str, v: impl Into<Variant>) {
        let r = named(d, name);
        d.set_props("set", vec![(r, ustr(prop), v.into())], None);
    }

    fn source(d: &Document, name: &str) -> String {
        match d.prop(named(d, name), "Source") {
            Some(Variant::String(s)) => s,
            v => panic!("{name}: {v:?}"),
        }
    }

    fn place() -> Document {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let house = add(&mut d, ws, "Model", "House");
        let door = add(&mut d, house, "Part", "Door");
        add(&mut d, house, "Part", "Wall");
        add(&mut d, house, "Part", "Roof");
        d.set_props("pp", vec![(house, ustr("PrimaryPart"), Variant::Ref(door))], None);
        let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let s = add(&mut d, sss, "Script", "Main");
        d.set_props("src", vec![(s, ustr("Source"), Variant::String("print(1)".into()))], None);
        d
    }

    /// The copy as the worker's editor opens it, and its untouched save.
    fn copy(d: &Document) -> (Stamp, WeakDom, Document) {
        let (stamp, bytes) = stamp(d).unwrap();
        let worker = Document::from_place_bytes(&bytes, "copy".into()).unwrap();
        let base = Document::decode(&worker.encode_all(false).unwrap()).unwrap();
        (stamp, base, worker)
    }

    fn done(worker: &Document) -> WeakDom {
        Document::decode(&worker.encode_all(false).unwrap()).unwrap()
    }

    fn listing(p: &Plan) -> Vec<String> {
        p.items.iter().map(|i| format!("{:?} {} {} {:?}", i.kind, i.path, i.detail, i.conflict)).collect()
    }

    #[test]
    fn untouched_copy_changes_nothing() {
        let mut d = place();
        let (stamp, base, worker) = copy(&d);
        let p = plan(&stamp, &base, done(&worker), &d);
        assert_eq!(listing(&p), Vec::<String>::new());
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        let undo = d.undo_len();
        assert_eq!(apply(p, &mut d, "Agent", false), Applied::default());
        assert_eq!(d.undo_len(), undo);
    }

    #[test]
    fn brings_work_over_beside_the_persons_own_and_undoes_in_one_step() {
        let mut d = place();
        let (stamp, base, mut w) = copy(&d);
        // The agent: a new sensor that refers to the door, an edit, a rename and a delete.
        let house = named(&w, "House");
        let door = named(&w, "Door");
        let sensor = add(&mut w, house, "Part", "Sensor");
        let link = add(&mut w, sensor, "ObjectValue", "Link");
        w.set_props("v", vec![(link, ustr("Value"), Variant::Ref(door))], None);
        set(&mut w, "Main", "Source", "print(2)".to_string());
        set(&mut w, "Wall", "Anchored", true);
        w.rename(door, "FrontDoor");
        w.remove(&[named(&w, "Roof")]);
        // The person, meanwhile.
        set(&mut d, "Wall", "Transparency", 0.5f32);
        let ws = d.workspace().unwrap();
        add(&mut d, ws, "Part", "Mine");
        let (my_door, before) = (named(&d, "Door"), d.encode_all(false).unwrap());

        let p = plan(&stamp, &base, done(&w), &d);
        assert_eq!(p.conflicts(), 0, "{:?}", listing(&p));
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        assert_eq!(p.items.len(), 5, "{:?}", listing(&p));
        let a = apply(p, &mut d, "Agent", false);
        assert_eq!(a, Applied { applied: 5, kept: 0, skipped: 0 });
        assert_eq!(source(&d, "Main"), "print(2)");
        assert_eq!(d.prop(named(&d, "Wall"), "Anchored"), Some(Variant::Bool(true)));
        assert_eq!(d.prop(named(&d, "Wall"), "Transparency"), Some(Variant::Float32(0.5)));
        assert_eq!(named(&d, "FrontDoor"), my_door);
        assert_eq!(d.prop(named(&d, "Link"), "Value"), Some(Variant::Ref(my_door)));
        assert_eq!(d.prop(named(&d, "House"), "PrimaryPart"), Some(Variant::Ref(my_door)));
        assert!(d.find_named(d.dom.root_ref(), "Roof").is_none());
        named(&d, "Mine");

        assert_eq!(d.undo().as_deref(), Some("Agent"));
        assert_eq!(d.encode_all(false).unwrap(), before);
        assert!(d.redo().is_some());
        assert_eq!(source(&d, "Main"), "print(2)");
    }

    #[test]
    fn a_clash_keeps_the_persons_version_unless_told() {
        for theirs in [false, true] {
            let mut d = place();
            let (stamp, base, mut w) = copy(&d);
            set(&mut w, "Main", "Source", "agent".to_string());
            w.remove(&[named(&w, "Wall")]);
            set(&mut d, "Main", "Source", "person".to_string());
            set(&mut d, "Wall", "Size", Vector3::new(9., 9., 9.));
            let p = plan(&stamp, &base, done(&w), &d);
            assert_eq!(p.conflicts(), 2, "{:?}", listing(&p));
            let a = apply(p, &mut d, "Agent", theirs);
            assert_eq!((a.applied, a.kept), if theirs { (2, 0) } else { (0, 2) });
            assert_eq!(source(&d, "Main"), if theirs { "agent" } else { "person" });
            assert_eq!(d.find_named(d.dom.root_ref(), "Wall").is_none(), theirs);
        }
    }

    #[test]
    fn old_instances_moved_into_new_ones_keep_their_identity() {
        let mut d = place();
        let (stamp, base, mut w) = copy(&d);
        let ws = w.workspace().unwrap();
        let yard = add(&mut w, ws, "Folder", "Yard");
        assert_eq!(w.reparent(&[named(&w, "House")], yard), 1);
        let house = named(&d, "House");
        let p = plan(&stamp, &base, done(&w), &d);
        assert_eq!(p.items.len(), 2, "{:?}", listing(&p));
        assert_eq!(apply(p, &mut d, "Agent", false).applied, 2);
        assert_eq!(named(&d, "House"), house);
        assert_eq!(d.dom.get_by_ref(house).unwrap().parent(), named(&d, "Yard"));
        assert_eq!(d.dom.get_by_ref(named(&d, "Door")).unwrap().parent(), house);
        d.undo();
        assert_eq!(d.dom.get_by_ref(house).unwrap().parent(), d.workspace().unwrap());
        assert!(d.find_named(d.dom.root_ref(), "Yard").is_none());
    }

    #[test]
    fn work_on_something_the_person_deleted_is_left_out_and_said() {
        let mut d = place();
        let (stamp, base, mut w) = copy(&d);
        set(&mut w, "Wall", "Anchored", true);
        let house = named(&w, "House");
        add(&mut w, house, "Part", "Chimney");
        d.remove(&[named(&d, "House")]);
        let p = plan(&stamp, &base, done(&w), &d);
        assert!(p.items.is_empty(), "{:?}", listing(&p));
        assert_eq!(p.notes.len(), 2, "{:?}", p.notes);
    }

    #[test]
    fn what_cannot_move_is_not_deleted_with_its_old_parent() {
        for (new_folder, theirs) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut d = place();
            let ws = d.workspace().unwrap();
            add(&mut d, ws, "Folder", "Garage");
            let (stamp, base, mut w) = copy(&d);
            // The agent takes the wall out of the house and deletes the house. The person deletes where it went.
            let garage = named(&w, "Garage");
            let to = if new_folder { add(&mut w, garage, "Folder", "Shelf") } else { garage };
            assert_eq!(w.reparent(&[named(&w, "Wall")], to), 1);
            w.remove(&[named(&w, "House")]);
            d.remove(&[named(&d, "Garage")]);
            let p = plan(&stamp, &base, done(&w), &d);
            assert!(p.conflicts() > 0 || !p.notes.is_empty(), "{:?}", listing(&p));
            apply(p, &mut d, "Agent", theirs);
            named(&d, "Wall");
        }
    }

    #[test]
    fn looking_around_is_not_a_change() {
        let d = place();
        let (stamp, base, mut w) = copy(&d);
        if let Some((cam, _)) = w.replenish_camera() {
            w.set_props("cam", vec![(cam, ustr("FieldOfView"), Variant::Float32(33.))], None);
        }
        let p = plan(&stamp, &base, done(&w), &d);
        assert!(p.items.is_empty(), "{:?}", listing(&p));
    }
}
