//! `shown()`: whether a mod copy is on screen now. Copies of one polling mod
//! run in the real mod host, one per block; which blocks are on screen comes
//! from the model's tabs and the layout's nodes, the way the window counts
//! them (`AppWindow::visible`, then `set_shown_copies`).
use super::*;
use crate::layout::Content;
use crate::model::{Model, Tab};
use gpui::{IntoElement, Render, TestAppContext};
use herdr_shell::{ShellRoot, ShellRuntime, policy::Policy};
use std::sync::atomic::{AtomicU64, Ordering};

/// Polls like a mod that checks before doing slow work: notes its block and
/// what `shown()` says, once a second.
const PROBE: &str = r#"
import { View, div } from "gpui-kit";
import { props, shown } from "herdr";
import { note } from "fixture";
export default class extends View {
  init(_, cx) {
    cx.spawn(async (cx) => {
      for (;;) {
        note(props().block, shown());
        await cx.sleep(1000);
      }
    });
  }
  render() { return div(); }
}"#;

struct Empty;
impl Render for Empty {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div()
    }
}

/// The probe loaded once per block, each copy with its own `herdr` module.
struct Copies {
    dir: PathBuf,
    ids: BTreeMap<String, u64>,
    seen: Rc<RefCell<BTreeMap<String, bool>>>,
    _roots: Vec<gpui::Entity<ShellRoot>>,
}

impl Copies {
    fn load(cx: &mut TestAppContext, blocks: &[&str]) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        cx.update(herdr_shell::init);
        let dir = crate::test_tmp().join(format!("herdr-shown-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), PROBE).unwrap();
        let seen = Rc::new(RefCell::new(BTreeMap::new()));
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|_, _| Empty);
        let mut ids = BTreeMap::new();
        let mut roots = Vec::new();
        for (i, block) in blocks.iter().enumerate() {
            let copy = 900 + i as u64;
            let calls = seen.clone();
            herdr_shell::policy::set_default(Policy::new()
                .with_host_module(module(Instance { name: "probe".into(), props: json!({ "block": block }) }, copy)).unwrap()
                .with_host_module(HostModule::new("fixture").function("note", move |a| {
                    calls.borrow_mut().insert(a.string(0)?.to_owned(), a.boolean(1)?);
                    Ok(HostValue::Null)
                })).unwrap());
            roots.push(window.update(cx, |_, window, cx| runtime.try_load(&dir, window, cx).unwrap()).unwrap());
            ids.insert(block.to_string(), copy);
        }
        Self { dir, ids, seen, _roots: roots }
    }

    /// Publishes what's on screen for `chrome` and `model`, lets every copy
    /// poll once more and returns what each one saw.
    fn poll(&self, cx: &mut TestAppContext, chrome: &Node, model: &Model) -> BTreeMap<String, bool> {
        set_shown_copies(on_screen(chrome, model).iter().filter_map(|b| self.ids.get(b).copied()).collect());
        self.seen.borrow_mut().clear();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        self.seen.borrow().clone()
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        set_shown_copies(Default::default());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The mod blocks on screen: the layout's visible blocks and, where the
/// layout shows the tab, the shown tab's (as `AppWindow::visible` counts them).
fn on_screen(chrome: &Node, model: &Model) -> Vec<String> {
    let mut blocks = chrome.visible_blocks();
    if blocks.iter().any(|n| matches!(n.content(), Some(Content::Context { .. })))
        && let Some(tab) = model.active_tab()
    {
        blocks.extend(tab.shown().visible_blocks());
    }
    blocks.into_iter().filter(|n| matches!(n.content(), Some(Content::Mod { .. }))).map(|n| n.id.clone()).collect()
}

fn node(value: Value) -> Node {
    serde_json::from_value(value).unwrap()
}

fn probe(block: &str) -> Node {
    node(json!({ "id": block, "type": "block", "content": { "mod": "probe", "props": { "block": block } } }))
}

fn seen(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
    pairs.iter().map(|(b, s)| (b.to_string(), *s)).collect()
}

#[gpui::test]
fn a_copy_is_shown_only_on_the_shown_tab(cx: &mut TestAppContext) {
    let chrome = node(json!({ "id": "main", "type": "block", "content": { "tab": "active" } }));
    let mut model = Model::default();
    model.add_space("space", "", "/", Tab::with_pane("one", "", probe("on-one")));
    model.add_tab("space", Tab::with_pane("two", "", probe("on-two")));
    model.select_tab("one");
    let copies = Copies::load(cx, &["on-one", "on-two"]);

    assert_eq!(copies.poll(cx, &chrome, &model), seen(&[("on-one", true), ("on-two", false)]));
    model.select_tab("two");
    assert_eq!(copies.poll(cx, &chrome, &model), seen(&[("on-one", false), ("on-two", true)]),
        "the value follows the shown tab");
    model.select_tab("one");
    assert_eq!(copies.poll(cx, &chrome, &model), seen(&[("on-one", true), ("on-two", false)]));
}

#[gpui::test]
fn a_pane_beside_a_zoomed_one_is_not_shown(cx: &mut TestAppContext) {
    let chrome = node(json!({ "id": "main", "type": "block", "content": { "tab": "active" } }));
    let mut model = Model::default();
    let mut tab = Tab::with_pane("one", "", probe("left"));
    tab.root.split("left", crate::layout::Axis::Row, probe("right"), "split".into());
    model.add_space("space", "", "/", tab);
    let copies = Copies::load(cx, &["left", "right"]);

    assert_eq!(copies.poll(cx, &chrome, &model), seen(&[("left", true), ("right", true)]));
    model.tab_mut("one").unwrap().zoomed = Some("left".into());
    assert_eq!(copies.poll(cx, &chrome, &model), seen(&[("left", true), ("right", false)]));
}

#[gpui::test]
fn hidden_columns_and_a_stacks_other_children_are_not_shown(cx: &mut TestAppContext) {
    let mut chrome = node(json!({ "id": "root", "type": "row", "children": [
        { "id": "side", "type": "column", "children": [
            { "id": "in-side", "type": "block", "content": { "mod": "probe", "props": { "block": "in-side" } } }
        ] },
        { "id": "drawer", "type": "column", "hidden": true, "children": [
            { "id": "in-drawer", "type": "block", "content": { "mod": "probe", "props": { "block": "in-drawer" } } }
        ] },
        { "id": "cards", "type": "stack", "active": "front", "children": [
            { "id": "front", "type": "block", "content": { "mod": "probe", "props": { "block": "front" } } },
            { "id": "back", "type": "block", "content": { "mod": "probe", "props": { "block": "back" } } }
        ] }
    ] }));
    let model = Model::default();
    let copies = Copies::load(cx, &["in-side", "in-drawer", "front", "back"]);

    assert_eq!(copies.poll(cx, &chrome, &model),
        seen(&[("in-side", true), ("in-drawer", false), ("front", true), ("back", false)]));
    chrome.find_mut("drawer").unwrap().hidden = false;
    chrome.find_mut("side").unwrap().hidden = true;
    if let crate::layout::Kind::Stack { active, .. } = &mut chrome.find_mut("cards").unwrap().kind {
        *active = Some("back".into());
    }
    assert_eq!(copies.poll(cx, &chrome, &model),
        seen(&[("in-side", false), ("in-drawer", true), ("front", false), ("back", true)]),
        "the value follows the layout");
}
