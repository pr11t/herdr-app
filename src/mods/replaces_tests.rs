//! `"replaces": "<name>"` in a mod's mod.json: the mod answers to that
//! shipped mod's name instead of its own. Folders are scanned by `scan`'s own
//! code (`scan_in`, with scratch folders); the window looks every layout
//! block, `openOverlay` and command up by name in what that returns.
use super::*;
use crate::layout::Content;
use gpui::{IntoElement, Render, TestAppContext};
use herdr_shell::{ShellRuntime, policy::Policy};
use std::sync::atomic::{AtomicU64, Ordering};

/// A scratch home with a mods folder (and no frame mods), removed when
/// dropped.
struct Mods(PathBuf);

impl Mods {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = crate::test_tmp().join(format!("herdr-replaces-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    /// A view mod named `name` with this mod.json.
    fn add(&self, name: &str, manifest: &str) -> &Self {
        self.add_view(name, manifest, "export default class {}")
    }

    fn add_view(&self, name: &str, manifest: &str, main: &str) -> &Self {
        let dir = self.dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), main).unwrap();
        std::fs::write(dir.join("mod.json"), manifest).unwrap();
        self
    }

    /// What the window would know the mods by.
    fn scan(&self) -> BTreeMap<String, Found> {
        scan_in(&self.0.join("mods"), &self.0.join("frame"), &BTreeMap::new())
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.0.join("mods").join(name)
    }
}

impl Drop for Mods {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn names(found: &BTreeMap<String, Found>) -> Vec<&str> {
    found.keys().map(String::as_str).collect()
}

#[test]
fn a_replacement_answers_to_the_shipped_name() {
    let mods = Mods::new();
    mods.add("spaces", r#"{"place":"left"}"#)
        .add("my-spaces", r#"{"place":"none","size":0.3,"focusable":true,"replaces":"spaces"}"#)
        .add("files", r#"{}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["files", "spaces"], "the replacement isn't there twice");
    let spaces = &found["spaces"];
    assert_eq!(spaces.dir, mods.dir("my-spaces"), "the shipped name loads the replacement");
    assert_eq!(spaces.hint.place.as_deref(), Some("none"), "and takes its mod.json");
    assert_eq!(spaces.hint.size, Some(0.3));
    assert!(spaces.hint.focusable && spaces.has_view);
    assert!(spaces.manifest_error.is_none());
    assert_eq!(found["files"].dir, mods.dir("files"), "the other mods stay as they are");
}

#[test]
fn a_replacement_of_a_missing_mod_keeps_its_own_name_and_says_why() {
    let mods = Mods::new();
    mods.add("lost", r#"{"replaces":"nothing-here"}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["lost"], "no mod appears under the missing name");
    assert_eq!(found["lost"].dir, mods.dir("lost"));
    let error = found["lost"].manifest_error.as_deref().unwrap();
    assert!(error.contains("replaces \"nothing-here\""), "{error}");
}

#[test]
fn a_mod_cant_replace_itself() {
    let mods = Mods::new();
    mods.add("loop", r#"{"replaces":"loop"}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["loop"]);
    assert_eq!(found["loop"].dir, mods.dir("loop"));
    let error = found["loop"].manifest_error.as_deref().unwrap();
    assert!(error.contains("replaces \"loop\", which is this mod itself"), "{error}");
}

#[test]
fn only_the_first_replacement_of_a_mod_takes_its_place() {
    let mods = Mods::new();
    mods.add("spaces", r#"{}"#)
        .add("a-spaces", r#"{"replaces":"spaces"}"#)
        .add("b-spaces", r#"{"replaces":"spaces"}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["b-spaces", "spaces"]);
    assert_eq!(found["spaces"].dir, mods.dir("a-spaces"), "the first by name wins");
    assert!(found["spaces"].manifest_error.is_none());
    assert_eq!(found["b-spaces"].dir, mods.dir("b-spaces"), "the second keeps its own name");
    let error = found["b-spaces"].manifest_error.as_deref().unwrap();
    assert!(error.contains("already replaced"), "{error}");
}

#[test]
fn a_replacement_cant_be_replaced() {
    // "spaces" (a replacement under the shipped name) isn't a shipped mod to
    // stand in for: the second one keeps its name.
    let mods = Mods::new();
    mods.add("spaces", r#"{}"#)
        .add("a-mine", r#"{"replaces":"spaces"}"#)
        .add("b-theirs", r#"{"replaces":"a-mine"}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["b-theirs", "spaces"]);
    assert_eq!(found["spaces"].dir, mods.dir("a-mine"));
    assert!(found["b-theirs"].manifest_error.is_some(), "a-mine's own name is gone");
}

#[test]
fn a_manifest_that_cant_be_read_replaces_nothing() {
    let mods = Mods::new();
    mods.add("files", r#"{"place":"left"}"#)
        .add("broken-files", r#"{"replaces":"files",}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["broken-files", "files"]);
    assert_eq!(found["files"].dir, mods.dir("files"), "the original stays");
    assert_eq!(found["files"].hint.place.as_deref(), Some("left"));
    assert_eq!(found["broken-files"].dir, mods.dir("broken-files"));
}

#[test]
fn a_manifest_with_an_error_replaces_nothing() {
    // Valid JSON that names a replacement, but declares link handlers
    // without link.js: Herdr reports the manifest, and the original stays.
    let mods = Mods::new();
    mods.add("files", r#"{}"#)
        .add("odd-files", r#"{"replaces":"files","link_handlers":[{"kind":"url","pattern":"^http://localhost:"}]}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["files", "odd-files"]);
    assert_eq!(found["files"].dir, mods.dir("files"), "the original stays");
    let error = found["odd-files"].manifest_error.as_deref().unwrap();
    assert!(error.contains("link.js"), "the manifest's own error is kept: {error}");
}

#[test]
fn a_mod_without_replaces_is_unchanged() {
    let mods = Mods::new();
    mods.add("spaces", r#"{}"#).add("files", r#"{"replaces":null}"#);
    let found = mods.scan();

    assert_eq!(names(&found), ["files", "spaces"]);
    assert!(found.values().all(|f| f.manifest_error.is_none() && f.hint.replaces.is_none()));
}

struct Empty;
impl Render for Empty {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div()
    }
}

/// End to end in the real mod host: a layout block naming the shipped mod
/// runs the replacement's code.
#[gpui::test]
fn a_layout_naming_the_shipped_mod_runs_the_replacement(cx: &mut TestAppContext) {
    let say = |who: &str| format!(r#"
import {{ View, div }} from "gpui-kit";
import {{ note }} from "fixture";
export default class extends View {{
  init() {{ note("{who}"); }}
  render() {{ return div(); }}
}}"#);
    let mods = Mods::new();
    mods.add_view("spaces", r#"{}"#, &say("shipped"))
        .add_view("my-spaces", r#"{"replaces":"spaces"}"#, &say("replacement"));
    let found = mods.scan();
    let block: crate::layout::Node = serde_json::from_value(json!(
        { "id": "side", "type": "block", "content": { "mod": "spaces" } }
    )).unwrap();
    let Some(Content::Mod { name, .. }) = block.content() else { panic!("a mod block") };

    cx.update(herdr_shell::init);
    let ran = Rc::new(RefCell::new(Vec::<String>::new()));
    let notes = ran.clone();
    herdr_shell::policy::set_default(Policy::new()
        .with_host_module(HostModule::new("fixture").function("note", move |a| {
            notes.borrow_mut().push(a.string(0)?.to_owned());
            Ok(HostValue::Null)
        })).unwrap());
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let dir = found[name].dir.clone();
    let _root = window.update(cx, |_, window, cx| runtime.try_load(&dir, window, cx).unwrap()).unwrap();
    cx.run_until_parked();

    assert_eq!(*ran.borrow(), ["replacement"]);
}
