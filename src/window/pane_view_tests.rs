//! `pane.view {mod?, pane?, props?}`: a mod shown in a terminal's pane in
//! place of the terminal. The real window on a core that's never there
//! (`hc::offline`), its mods in the real mod host, one test per process (the
//! mod host and the home are per process), as `window::tests` runs them.
use super::{AppWindow, VIEW};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

/// Shown by `pane.view`: notes its props, the commands it gets and the keys
/// it's given, through shared values the test reads back.
const VIEWER: &str = r#"
import { View, div } from "gpui-kit";
import { props, setShared, nextCommand } from "herdr";
export default class extends View {
  init(_, cx) {
    this.handle = cx.focus_handle();
    setShared("test.props", props());
    cx.spawn(async () => {
      for (;;) {
        const c = await nextCommand();
        setShared("test.command", c);
        if (c === "focus") this.handle.focus();
      }
    });
  }
  render() {
    return div().size_full().track_focus(this.handle)
      .on_key_down((e, cx) => { setShared("test.key", e.key); cx.stop_propagation(); });
  }
}"#;

/// A block beside the tab, there with or without a view: tells what
/// `focused()` says when it gets `reporter.report`.
const REPORTER: &str = r#"
import { View, div } from "gpui-kit";
import { focused, setShared, nextCommand } from "herdr";
export default class extends View {
  init(_, cx) {
    cx.spawn(async () => {
      for (;;) {
        if ((await nextCommand()) === "report") setShared("test.focused", focused());
      }
    });
  }
  render() { return div(); }
}"#;

fn in_own_process(name: &str) {
    let home = crate::test_tmp().join(format!("herdr-pane-view-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("window::pane_view_tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("HERDR_APP_HOME", &home)
        .env("HERDR_TEST_WINDOW", name)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && log.contains("1 passed"), "{log}");
}

fn running_alone(name: &str) -> bool {
    std::env::var("HERDR_TEST_WINDOW").as_deref() == Ok(name)
}

/// The window showing the tab beside the reporter, past the first-run
/// welcome, with one space: tab `tb1`, its terminal pane `p1` (terminal
/// `t1`) and a mod pane `m1` beside it.
fn open_window(cx: &mut TestAppContext) -> (gpui::Entity<AppWindow>, &mut VisualTestContext) {
    let home = crate::mods::app_dir();
    crate::mods::write_workspace().unwrap();
    for (name, main) in [("viewer", VIEWER), ("reporter", REPORTER)] {
        let folder = home.join("mods").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mod.json"), r#"{ "place": "none" }"#).unwrap();
        std::fs::write(folder.join("main.js"), main).unwrap();
    }
    std::fs::create_dir_all(home.join("layouts")).unwrap();
    let layout = json!({ "id": "root", "type": "row", "children": [
        { "id": "main", "type": "block", "content": { "tab": "active" } },
        { "id": "side", "type": "block", "size": { "px": 100 }, "content": { "mod": "reporter" } }
    ] });
    std::fs::write(home.join("layouts/test.json"), layout.to_string()).unwrap();
    cx.update(crate::mods::init);
    let requests = crate::mods::install_policy();
    crate::mods::set_shared("layout".into(), json!("test"));
    crate::mods::set_shared("frame.welcomed".into(), json!("test"));
    let (view, cx) = cx.add_window_view(|window, cx| AppWindow::with_file_events(crate::hc::offline(), requests, Some(crate::files::FileEvents::for_test(home.clone())), window, cx));
    cx.update(|window, cx| view.update(cx, |this, cx| {
        this.model.add_space("sp1", "", "/tmp", crate::model::Tab::new("tb1", "", "p1", "t1"));
        this.model.split_with("p1", crate::layout::Axis::Row, crate::layout::Node::block("m1", crate::layout::Content::Mod { name: "viewer".into(), props: json!({}) }));
        this.model.focus_pane("p1");
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);
    }));
    settle(cx);
    (view, cx)
}

fn settle(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Runs a command as a script does and returns its reply.
fn run(view: &gpui::Entity<AppWindow>, name: &str, args: Value, cx: &mut VisualTestContext) -> Value {
    let reply = cx.update(|window, cx| view.update(cx, |this, cx| this.run_as(name, args, false, window, cx)));
    settle(cx);
    reply
}

fn shared(key: &str) -> Option<Value> {
    crate::mods::shared(key).filter(|v| !v.is_null())
}

/// What `focused()` tells a mod now.
fn focused(view: &gpui::Entity<AppWindow>, cx: &mut VisualTestContext) -> Value {
    crate::mods::set_shared("test.focused".into(), Value::Null);
    let r = run(view, "reporter.report", json!({}), cx);
    assert!(r.get("error").is_none(), "{r}");
    shared("test.focused").expect("the reporter answers")
}

/// Whether the pane's view is loaded and drawn, and the pane's terminal
/// (its view entity, whether it ended).
fn state(view: &gpui::Entity<AppWindow>, cx: &mut VisualTestContext) -> (bool, Option<(gpui::EntityId, bool)>) {
    cx.update(|_, cx| {
        let this = view.read(cx);
        let shown = this.views.contains_key("p1")
            && this.copies.get(&format!("p1{VIEW}")).is_some_and(|c| c.root.is_some() && c.error.is_none());
        let term = this.terms.get("p1").map(|t| (t.view.entity_id(), t.view.read(cx).ended.is_none()));
        (shown, term)
    })
}

#[test]
fn a_view_swaps_in_and_out_while_the_terminal_stays() {
    in_own_process("view_swaps_in_and_out");
}

#[gpui::test]
fn view_swaps_in_and_out(cx: &mut TestAppContext) {
    if !running_alone("view_swaps_in_and_out") {
        return;
    }
    let (view, cx) = open_window(cx);
    let (shown, term) = state(&view, cx);
    assert!(!shown);
    let term = term.expect("the pane's terminal is attached");
    assert!(term.1, "and live");
    assert_eq!(focused(&view, cx)["view"], Value::Null);

    let r = run(&view, "pane.view", json!({ "mod": "viewer", "pane": "p1", "props": { "extra": 7 } }), cx);
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(state(&view, cx), (true, Some(term)), "the view is drawn; the same terminal stays attached");
    let props = shared("test.props").expect("the view got its props");
    assert_eq!((&props["pane"], &props["terminal"], &props["extra"]), (&json!("p1"), &json!("t1"), &json!(7)));
    let f = focused(&view, cx);
    assert_eq!((&f["pane"], &f["terminal"], &f["view"]), (&json!("p1"), &json!("t1"), &json!("viewer")));
    assert!(cx.update(|_, cx| view.read(cx).model.address_of("p1")).is_some_and(|a| a == "t1"), "the model keeps the pane's terminal");

    let r = run(&view, "pane.view", json!({ "mod": "viewer", "pane": "p1" }), cx);
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(state(&view, cx), (false, Some(term)), "the same command again: the terminal again");
    assert_eq!(focused(&view, cx)["view"], Value::Null);

    // The focused pane by default; no mod brings the terminal back.
    assert!(run(&view, "pane.view", json!({ "mod": "viewer" }), cx).get("error").is_none());
    assert_eq!(state(&view, cx), (true, Some(term)));
    assert_eq!(focused(&view, cx)["view"], json!("viewer"));
    assert!(run(&view, "pane.view", json!({}), cx).get("error").is_none());
    assert_eq!(state(&view, cx), (false, Some(term)), "no mod: the terminal again");
    assert_eq!(focused(&view, cx)["view"], Value::Null);
}

#[test]
fn a_view_takes_the_keyboard() {
    in_own_process("view_takes_the_keyboard");
}

#[gpui::test]
fn view_takes_the_keyboard(cx: &mut TestAppContext) {
    if !running_alone("view_takes_the_keyboard") {
        return;
    }
    let (view, cx) = open_window(cx);
    let terminal_focused = |cx: &mut VisualTestContext| cx.update(|window, cx| view.read(cx).terms["p1"].view.read(cx).focus_target(cx).is_focused(window));
    assert!(terminal_focused(cx), "the terminal has the keyboard first");

    assert!(run(&view, "pane.view", json!({ "mod": "viewer", "pane": "p1" }), cx).get("error").is_none());
    assert_eq!(shared("test.command"), Some(json!("focus")), "the view's mod is told to take the keyboard");
    assert!(!terminal_focused(cx));
    cx.simulate_keystrokes("x");
    settle(cx);
    assert_eq!(shared("test.key"), Some(json!("x")), "keys go to the view's mod");

    // A dialog over the view closes: the terminal under the view doesn't take
    // the keyboard back.
    cx.update(|window, cx| view.update(cx, |this, cx| this.open_overlay("dialog".into(), json!({ "kind": "dialog" }), window, cx)));
    settle(cx);
    cx.update(|window, cx| view.update(cx, |this, cx| this.close_overlay("dialog", window, cx)));
    settle(cx);
    assert!(!terminal_focused(cx), "the terminal under the view stays without the keyboard");

    assert!(run(&view, "pane.view", json!({ "pane": "p1" }), cx).get("error").is_none());
    assert!(terminal_focused(cx), "the terminal again takes the keyboard back");
}

#[test]
fn a_bad_target_fails_clearly() {
    in_own_process("bad_targets_fail");
}

#[gpui::test]
fn bad_targets_fail(cx: &mut TestAppContext) {
    if !running_alone("bad_targets_fail") {
        return;
    }
    let (view, cx) = open_window(cx);
    let error = |r: Value| r.get("error").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| panic!("no error: {r}"));
    for (args, says) in [
        (json!({ "mod": "nope", "pane": "p1" }), "no mod \"nope\""),
        (json!({ "mod": "viewer", "pane": "m1" }), "no terminal pane"),
        (json!({ "mod": "viewer", "pane": "missing" }), "no terminal pane"),
    ] {
        let e = error(run(&view, "pane.view", args.clone(), cx));
        assert!(e.contains(says), "{args}: {e}");
        assert_eq!(state(&view, cx).0, false, "{args}: nothing shown");
        assert!(cx.update(|_, cx| view.read(cx).views.is_empty()), "{args}");
    }
    assert!(cx.update(|_, cx| view.read(cx).model.tab("tb1").and_then(|t| t.root.find("m1")).is_some()), "the mod pane is left as it was");
}
