//! A script scrolling a measured `list` (rows of any height) with a
//! `VirtualListScrollHandle`: a mod in the real mod host draws a list 200px
//! tall in a test window, a keystroke has it run a command on the handle or
//! the collection, and clicks down the list (`on_item_click`) read which rows
//! are on screen.
use super::*;
use gpui::{IntoElement, Render, TestAppContext, VisualTestContext, point, px};
use herdr_shell::{ShellRoot, ShellRuntime, policy::Policy};
use std::{
    ops::Deref,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

/// Rows 30, 40 and 50px tall in turn, 50 of them at first. A keystroke runs
/// the test's commands, `;`-separated: `add <n>` rows, `bottom`, or
/// `top|center <index>`.
const MOD: &str = r#"
import { View, div, LIST } from "gpui-kit";
import { VirtualListScrollHandle } from "gpui-base";
import { command, clicked } from "fixture";
const height = (i) => 30 + (i % 3) * 10;
export default class extends View {
  init(_, cx) {
    this.count = 50;
    this.rows = VirtualListScrollHandle.new();
    this.focus = cx.focus_handle();
    this.focus.focus();
  }
  render() {
    return div().size_full().track_focus(this.focus)
      .on_key_down((_, cx) => {
        for (const step of command().split(";")) {
          const [what, n] = step.split(" ");
          if (what === "add") this.count += Number(n);
          else if (what === "bottom") this.rows.scroll_to_bottom();
          else this.rows.scroll_to_item(Number(n), what);
        }
        cx.notify();
      })
      .child(div().w(200).h(200).child(ROWS
        .track_scroll(this.rows)
        .on_item_click((key) => clicked(key))));
  }
}"#;

const MEASURED: &str =
    r#"list("rows", this.count, (i) => `row-${i}`, (i) => div().w_full().h(height(i)).child(`row ${i}`))"#;
const UNIFORM: &str = r#"uniform_list("rows", this.count, (i) => `row-${i}`, (range) =>
        Array.from({ length: range.end - range.start }, (_, k) => div().w_full().h(30).child(`row ${range.start + k}`)))"#;

struct Mounted(gpui::Entity<ShellRoot>);
impl Render for Mounted {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

struct Scrolling {
    dir: PathBuf,
    command: Rc<RefCell<String>>,
    clicked: Rc<RefCell<Vec<String>>>,
    visual: VisualTestContext,
}

impl Scrolling {
    fn load(cx: &mut TestAppContext, list: &str, function: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        cx.update(herdr_shell::init);
        let dir = crate::test_tmp().join(format!(
            "herdr-list-scroll-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), MOD.replace("LIST", function).replace("ROWS", list)).unwrap();
        let command = Rc::new(RefCell::new(String::new()));
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let (next, calls) = (command.clone(), clicked.clone());
        herdr_shell::policy::set_default(Policy::new().with_host_module(
            HostModule::new("fixture")
                .function("command", move |_| Ok(HostValue::Str(next.borrow().clone())))
                .function("clicked", move |a| {
                    calls.borrow_mut().push(a.string(0)?.to_owned());
                    Ok(HostValue::Null)
                }),
        ).unwrap());
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|window, cx| Mounted(runtime.try_load(&dir, window, cx).unwrap()));
        let visual = VisualTestContext::from_window(*window.deref(), cx);
        let mut scrolling = Self { dir, command, clicked, visual };
        scrolling.settle();
        scrolling
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.visual.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            self.visual.run_until_parked();
        }
    }

    /// Runs the commands in the mod's key handler and draws what follows.
    fn run(&mut self, command: &str) {
        *self.command.borrow_mut() = command.to_owned();
        self.visual.simulate_keystrokes("a");
        self.settle();
    }

    /// The rows on screen, top to bottom: what a click every 5px down the
    /// list hears.
    fn rows(&mut self) -> Vec<String> {
        self.clicked.borrow_mut().clear();
        for y in (0..40).map(|step| 2. + step as f32 * 5.) {
            self.visual.simulate_click(point(px(20.), px(y)), Default::default());
        }
        let mut rows = self.clicked.borrow().clone();
        rows.dedup();
        rows
    }
}

impl Drop for Scrolling {
    fn drop(&mut self) {
        self.visual.update(|window, _| window.remove_window());
        self.visual.run_until_parked();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn row(i: usize) -> String {
    format!("row-{i}")
}

#[gpui::test]
fn scroll_to_item_puts_a_row_at_the_top_of_a_measured_list(cx: &mut TestAppContext) {
    let mut list = Scrolling::load(cx, MEASURED, "list");
    assert_eq!(list.rows().first(), Some(&row(0)), "it starts at the top");
    list.run("top 30");
    assert_eq!(list.rows().first(), Some(&row(30)), "down to a row never drawn");
    list.run("top 7");
    assert_eq!(list.rows().first(), Some(&row(7)), "and back up");
    list.run("top 999");
    assert!(list.rows().contains(&row(49)), "an index past the end means the last row");
}

#[gpui::test]
fn center_only_brings_a_row_into_view(cx: &mut TestAppContext) {
    let mut list = Scrolling::load(cx, MEASURED, "list");
    list.run("center 2");
    assert_eq!(list.rows().first(), Some(&row(0)), "a row already in view stays put");
    // Just below the fold, in the band the list has drawn and measured: GPUI
    // reveals by measured heights, so a row it never drew isn't checked here.
    list.run("center 7");
    let rows = list.rows();
    assert!(rows.contains(&row(7)), "the row comes into view: {rows:?}");
    assert_ne!(rows.first(), Some(&row(7)), "from above, at the bottom rather than the top: {rows:?}");
}

#[gpui::test]
fn scroll_to_bottom_counts_the_rows_added_with_it(cx: &mut TestAppContext) {
    let mut list = Scrolling::load(cx, MEASURED, "list");
    list.run("bottom");
    assert_eq!(list.rows().last(), Some(&row(49)));
    list.run("add 30;bottom");
    assert_eq!(list.rows().last(), Some(&row(79)), "the new last row, asked in the handler that added it");
}

#[gpui::test]
fn a_measured_list_keeps_its_place_when_rows_are_added(cx: &mut TestAppContext) {
    let mut list = Scrolling::load(cx, MEASURED, "list");
    list.run("top 20");
    assert_eq!(list.rows().first(), Some(&row(20)));
    list.run("add 10");
    assert_eq!(list.rows().first(), Some(&row(20)), "rows added below don't move it");
    list.run("add 5");
    assert_eq!(list.rows().first(), Some(&row(20)), "nor do more");
}

#[gpui::test]
fn a_uniform_list_ignores_a_handle(cx: &mut TestAppContext) {
    let mut list = Scrolling::load(cx, UNIFORM, "uniform_list");
    assert_eq!(list.rows().first(), Some(&row(0)));
    list.run("top 30");
    assert_eq!(list.rows().first(), Some(&row(0)), "its position is GPUI's own");
    list.run("add 30;bottom");
    assert_eq!(list.rows().first(), Some(&row(0)));
}
