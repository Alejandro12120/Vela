use std::{cell::Cell, collections::HashMap, fs, path::Path, rc::Rc};

use gpui::{Entity, Focusable, TestAppContext, VisualTestContext};

use super::{Pane, Source, bind_keys};
use crate::{components::text_input, context_menu::Action};

fn open_pane<'a>(
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Pane>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        text_input::bind_keys(cx);
        bind_keys(cx);
    });
    let root = root.to_path_buf();
    let (pane, cx) = cx.add_window_view(|window, cx| {
        let mut pane = Pane::new(
            Source::Local,
            root,
            Rc::new(std::cell::RefCell::new(HashMap::new())),
            Rc::new(Cell::new(false)),
            cx.focus_handle(),
            cx.focus_handle(),
            cx,
        );
        pane.start(window, cx);
        pane
    });
    cx.run_until_parked();
    (pane, cx)
}

#[gpui::test]
async fn scrolling_the_file_list_dismisses_its_menu(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..100 {
        fs::write(dir.path().join(format!("{index:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);

    pane.update_in(cx, |pane, window, cx| {
        pane.open_menu(
            Some(0),
            gpui::point(gpui::px(200.), gpui::px(130.)),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert!(pane.read_with(cx, |pane, _| pane.menu.is_some()));

    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(gpui::px(20.), gpui::px(130.)),
        delta: gpui::ScrollDelta::Lines(gpui::point(0., -3.)),
        ..Default::default()
    });

    pane.update_in(cx, |pane, window, _| {
        assert!(pane.menu.is_none());
        assert!(pane.list_focus.is_focused(window));
        assert!(pane.scroll.0.borrow().base_handle.offset().y < gpui::px(0.));
    });
}

#[gpui::test]
async fn a_scroll_without_movement_keeps_the_file_menu_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..100 {
        fs::write(dir.path().join(format!("{index:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);

    pane.update_in(cx, |pane, window, cx| {
        pane.open_menu(
            Some(0),
            gpui::point(gpui::px(200.), gpui::px(130.)),
            window,
            cx,
        );
    });
    cx.run_until_parked();

    // macOS sends these as fingers land on and lift off the trackpad around a
    // physical two-finger click.
    for touch_phase in [gpui::TouchPhase::Started, gpui::TouchPhase::Moved] {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(20.), gpui::px(130.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(0.))),
            touch_phase,
            ..Default::default()
        });
    }
    cx.run_until_parked();

    assert!(pane.read_with(cx, |pane, _| pane.menu.is_some()));
}

#[gpui::test]
async fn trackpad_press_jitter_keeps_the_file_menu_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..100 {
        fs::write(dir.path().join(format!("{index:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);

    pane.update_in(cx, |pane, window, cx| {
        pane.open_menu(
            Some(0),
            gpui::point(gpui::px(200.), gpui::px(130.)),
            window,
            cx,
        );
    });
    cx.run_until_parked();

    // Pressing two fingers down on the trackpad moves them slightly, so macOS
    // sends a few small scroll deltas around the secondary click.
    let jitter = [
        (gpui::TouchPhase::Started, 0., 0.),
        (gpui::TouchPhase::Moved, 2., -3.),
        (gpui::TouchPhase::Moved, -1., 2.),
        (gpui::TouchPhase::Ended, 0., 1.),
    ];
    for (touch_phase, x, y) in jitter {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(20.), gpui::px(130.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(x), gpui::px(y))),
            touch_phase,
            ..Default::default()
        });
    }
    cx.run_until_parked();
    assert!(pane.read_with(cx, |pane, _| pane.menu.is_some()));

    // Scrolling on past half a row still dismisses it.
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(gpui::px(20.), gpui::px(130.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-6.))),
        touch_phase: gpui::TouchPhase::Moved,
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(pane.read_with(cx, |pane, _| pane.menu.is_none()));
}

#[gpui::test]
async fn enter_commits_inline_rename(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "contenido").unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);

    pane.update_in(cx, |pane, window, cx| pane.dev_state("rename", window, cx));
    cx.run_until_parked();
    cx.simulate_input("b");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(dir.path().join("b.txt").exists());
    assert!(!dir.path().join("a.txt").exists());
}

#[gpui::test]
async fn enter_commits_new_folder_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);

    let root = dir.path().to_path_buf();
    pane.update_in(cx, |pane, window, cx| pane.new_folder(root, window, cx));
    cx.run_until_parked();
    cx.simulate_input("nueva");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["nueva"]);
}

#[gpui::test]
async fn new_text_file_never_overwrites_a_local_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("untitled.txt");
    fs::write(&original, b"keep this").unwrap();
    let path = Source::Local
        .create_file(dir.path().to_owned(), &cx.executor())
        .await
        .unwrap();

    assert_eq!(path, dir.path().join("untitled 2.txt"));
    assert_eq!(fs::read(path).unwrap(), b"");
    assert_eq!(fs::read(original).unwrap(), b"keep this");
}

#[gpui::test]
async fn enter_commits_new_text_file_with_an_edited_extension(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);

    pane.update_in(cx, |pane, window, cx| {
        pane.menu_action(Action::NewFile, window, cx)
    });
    cx.run_until_parked();
    let file = dir.path().join("untitled.txt");
    assert!(file.is_file());

    cx.simulate_input("x");
    pane.read_with(cx, |pane, cx| {
        assert_eq!(
            pane.rename.as_ref().unwrap().input.read(cx).value(),
            "x.txt"
        );
    });
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    cx.simulate_keystrokes(select_all);
    cx.simulate_input("x.py");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert_eq!(fs::read(dir.path().join("x.py")).unwrap(), b"");
    assert!(!file.exists());
}

#[gpui::test]
async fn path_completion_keeps_editing_and_enter_navigates(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Documents")).unwrap();
    fs::create_dir(dir.path().join("Downloads")).unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    pane.update_in(cx, |pane, window, cx| {
        pane.input.read(cx).focus_handle(cx).focus(window, cx);
        assert!(pane.completion_names.is_empty());
        pane.completion_cache.insert(
            dir.path().to_owned(),
            vec![
                ("Documents".into(), true),
                ("Downloads".into(), true),
                ("Dog.txt".into(), false),
            ],
        );
        pane.input
            .update(cx, |input, _| input.select_bytes(0..input.value().len()));
    });
    cx.simulate_input("do");
    cx.run_until_parked();
    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.completion_names, ["Documents", "Downloads"]);
        assert_eq!(pane.completion_highlight, None);
    });
    cx.simulate_keystrokes("down tab");
    cx.run_until_parked();
    pane.read_with(cx, |pane, cx| {
        assert_eq!(pane.input.read(cx).value(), "Documents/");
        assert_eq!(pane.tree.root, dir.path());
    });
    // A new edit in the same parent reuses its cached listing.
    pane.update_in(cx, |pane, window, cx| {
        pane.input
            .update(cx, |input, cx| input.set_value("do", window, cx));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.tree.root, dir.path().join("Documents"));
        assert!(pane.completion_names.is_empty());
        assert!(pane.completion_cache.is_empty());
    });
}

#[gpui::test]
async fn path_escape_closes_suggestions_without_changing_the_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    pane.update_in(cx, |pane, window, cx| {
        pane.input.read(cx).focus_handle(cx).focus(window, cx);
        pane.completion_cache
            .insert(dir.path().to_owned(), vec![("Documents".into(), true)]);
        pane.input
            .update(cx, |input, _| input.select_bytes(0..input.value().len()));
    });
    cx.simulate_input("doc");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    pane.read_with(cx, |pane, cx| {
        assert!(pane.completion_names.is_empty());
        assert_eq!(pane.input.read(cx).value(), "doc");
    });
}

#[gpui::test]
async fn path_common_prefix_and_blur_preserve_navigation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    pane.update_in(cx, |pane, window, cx| {
        pane.input.read(cx).focus_handle(cx).focus(window, cx);
        pane.completion_cache.insert(
            dir.path().to_owned(),
            vec![("Documents".into(), true), ("documentary".into(), true)],
        );
        pane.input
            .update(cx, |input, _| input.select_bytes(0..input.value().len()));
    });
    cx.simulate_input("do");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    pane.read_with(cx, |pane, cx| {
        assert_eq!(pane.input.read(cx).value(), "document");
        assert_eq!(pane.tree.root, dir.path());
        assert_eq!(pane.completion_highlight, None);
        assert_eq!(pane.completion_cache.len(), 1);
    });
    pane.update_in(cx, |pane, window, cx| pane.list_focus.focus(window, cx));
    cx.run_until_parked();
    pane.read_with(cx, |pane, _| {
        assert!(pane.completion_cache.is_empty());
        assert!(pane.completion_names.is_empty());
        assert!(pane.completion_query.is_none());
        assert!(pane.completion_task.is_none());
    });
}

#[gpui::test]
async fn clicking_headers_sorts_cached_rows_and_toggles_only_that_pane(cx: &mut TestAppContext) {
    use gpui::Modifiers;
    use vela_core::settings::{FileSort, SortColumn};
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("z-small"), "1").unwrap();
    fs::write(dir.path().join("a-large"), "1234").unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    let size = cx.debug_bounds("Size").unwrap().center();
    cx.simulate_click(size, Modifiers::none());
    pane.read_with(cx, |pane, cx| {
        assert_eq!(
            pane.tree.sort,
            FileSort {
                column: SortColumn::Size,
                descending: false
            }
        );
        assert_eq!(pane.tree.rows[0].entry().unwrap().name, "z-small");
        assert_eq!(
            cx.global::<crate::file_layout::FileLayout>()
                .settings
                .left
                .sort,
            FileSort::default()
        );
    });
    cx.simulate_click(size, Modifiers::none());
    pane.read_with(cx, |pane, _| {
        assert!(pane.tree.sort.descending);
        assert_eq!(pane.tree.rows[0].entry().unwrap().name, "a-large");
    });
}

#[gpui::test]
async fn columns_follow_the_allocated_width_after_a_quiet_resize(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, cx) = open_pane(dir.path(), cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Permissions").is_some());
    cx.simulate_resize(gpui::size(gpui::px(300.), gpui::px(700.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Size").is_some());
    assert!(cx.debug_bounds("Modified").is_none());
    assert!(cx.debug_bounds("Permissions").is_none());
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(700.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Permissions").is_some());
}

#[gpui::test]
async fn marquee_threshold_scroll_cancel_and_empty_click(cx: &mut TestAppContext) {
    use crate::tree::Selection;
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};
    let dir = tempfile::tempdir().unwrap();
    for i in 0..60 {
        fs::write(dir.path().join(format!("{i:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);
    pane.update_in(cx, |pane, window, cx| {
        assert_eq!(
            Modifiers {
                control: true,
                ..Default::default()
            }
            .secondary(cx),
            !cfg!(target_os = "macos")
        );
        pane.tree.select(0, Selection::Single);
        let bounds = pane.marquee_bounds.get();
        let start = point(bounds.left() + px(200.), bounds.top() + px(4.));
        let down = MouseDownEvent {
            position: start,
            ..Default::default()
        };
        pane.begin_marquee(&down, window, cx);
        pane.move_marquee(
            &MouseMoveEvent {
                position: start + point(px(2.), px(1.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            },
            window,
            cx,
        );
        assert!(!pane.suppress_click);
        pane.end_marquee(&MouseUpEvent::default(), window, cx);
        assert_eq!(pane.tree.selected.len(), 1);
        pane.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-250.)));
        pane.begin_marquee(&down, window, cx);
        pane.move_marquee(
            &MouseMoveEvent {
                position: start + point(px(20.), px(50.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            },
            window,
            cx,
        );
        assert!(pane.suppress_click);
        assert_eq!(pane.tree.selected.len(), 3);
        assert!(
            pane.tree
                .selected
                .contains(dir.path().join("010.txt").as_path())
        );
        pane.cancel_marquee(cx);
        assert_eq!(pane.tree.selected.len(), 1);
        assert!(
            pane.tree
                .selected
                .contains(dir.path().join("000.txt").as_path())
        );
        pane.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(0.)));
        pane.begin_marquee(
            &MouseDownEvent {
                position: point(start.x, bounds.top() + px(2000.)),
                ..Default::default()
            },
            window,
            cx,
        );
        pane.end_marquee(&MouseUpEvent::default(), window, cx);
        assert!(pane.tree.selected.is_empty());
    });
}

#[gpui::test]
async fn row_click_modifiers_and_marquee_release_suppression(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let dir = tempfile::tempdir().unwrap();
    for i in 0..8 {
        fs::write(dir.path().join(format!("{i:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);
    let bounds = pane.read_with(cx, |p, _| p.marquee_bounds.get());
    let first = point(bounds.left() + px(190.), bounds.top() + px(12.));
    let second = first + point(px(0.), px(25.));
    cx.simulate_click(first, Modifiers::none());
    cx.simulate_click(
        second,
        Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..Default::default()
        },
    );
    assert_eq!(pane.read_with(cx, |p, _| p.tree.selected.len()), 2);
    cx.simulate_click(
        second,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        first + point(px(10.), px(50.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        first + point(px(10.), px(50.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert_eq!(pane.read_with(cx, |p, _| p.tree.selected.len()), 3);
    cx.simulate_click(first, Modifiers::none());
    assert_eq!(pane.read_with(cx, |p, _| p.tree.selected.len()), 1);
    cx.simulate_click(first + point(px(0.), px(300.)), Modifiers::none());
    assert!(pane.read_with(cx, |p, _| p.tree.selected.is_empty()));
}

#[gpui::test]
async fn clicking_a_name_selects_the_row(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let dir = tempfile::tempdir().unwrap();
    for i in 0..4 {
        fs::write(dir.path().join(format!("{i:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);
    let bounds = pane.read_with(cx, |p, _| p.marquee_bounds.get());
    // The icon and name handle starts near the left edge of the row.
    let name = point(bounds.left() + px(40.), bounds.top() + px(37.));
    cx.simulate_click(name, Modifiers::none());
    pane.read_with(cx, |p, _| {
        assert_eq!(p.tree.selected.len(), 1);
        assert!(
            p.tree
                .selected
                .contains(dir.path().join("001.txt").as_path())
        );
        assert!(p.marquee.is_none());
    });
    cx.simulate_click(
        name + point(px(0.), px(25.)),
        Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..Default::default()
        },
    );
    assert_eq!(pane.read_with(cx, |p, _| p.tree.selected.len()), 2);
}

#[gpui::test]
async fn double_clicking_a_folder_name_opens_it(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point, px};
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    let bounds = pane.read_with(cx, |p, _| p.marquee_bounds.get());
    let name = point(bounds.left() + px(40.), bounds.top() + px(12.));
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_event(MouseDownEvent {
        position: name,
        button: MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    cx.simulate_event(MouseUpEvent {
        position: name,
        button: MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    cx.run_until_parked();
    pane.read_with(cx, |p, _| {
        assert_eq!(p.tree.root, folder);
        assert!(p.marquee.is_none());
    });
}

#[gpui::test]
async fn clicking_a_disclosure_arrow_does_not_arm_a_marquee(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseMoveEvent, point, px};
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("inner.txt"), "").unwrap();
    fs::write(dir.path().join("note.txt"), "").unwrap();
    let (pane, cx) = open_pane(dir.path(), cx);
    let bounds = pane.read_with(cx, |p, _| p.marquee_bounds.get());
    // The 18 px disclosure arrow follows the row's 8 px leading padding.
    let arrow = point(bounds.left() + px(17.), bounds.top() + px(12.));
    let before = pane.read_with(cx, |p, _| p.tree.selected.clone());
    cx.simulate_click(arrow, Modifiers::none());
    cx.run_until_parked();
    pane.read_with(cx, |p, _| {
        assert!(p.tree.expanded.contains(folder.as_path()));
        assert!(p.marquee.is_none());
    });
    // Moving afterwards with no button held must not draw a box.
    cx.simulate_mouse_move(arrow + point(px(30.), px(60.)), None, Modifiers::none());
    pane.read_with(cx, |p, _| {
        assert!(p.marquee.is_none());
        assert_eq!(p.tree.selected, before);
    });

    // A marquee whose release never reached the list ends on the next
    // button-less move instead of following the pointer.
    let start = point(bounds.left() + px(200.), bounds.top() + px(4.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    pane.update_in(cx, |pane, window, cx| {
        assert!(pane.marquee.is_some());
        pane.move_marquee(
            &MouseMoveEvent {
                position: start + point(px(20.), px(40.)),
                ..Default::default()
            },
            window,
            cx,
        );
        assert!(pane.marquee.is_none());
    });
}

#[gpui::test]
async fn pressing_blank_space_of_a_selected_row_does_not_start_a_box(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let dir = tempfile::tempdir().unwrap();
    for i in 0..6 {
        fs::write(dir.path().join(format!("{i:03}.txt")), "").unwrap();
    }
    let (pane, cx) = open_pane(dir.path(), cx);
    let bounds = pane.read_with(cx, |p, _| p.marquee_bounds.get());
    // x = 190 is past the name, in the gap before the metadata columns.
    let first = point(bounds.left() + px(190.), bounds.top() + px(12.));
    let second = first + point(px(0.), px(25.));
    cx.simulate_click(first, Modifiers::none());
    cx.simulate_click(
        second,
        Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..Default::default()
        },
    );
    assert_eq!(pane.read_with(cx, |p, _| p.tree.selected.len()), 2);

    // Pressing and dragging from a selected row's blank space is a file drag
    // (wired when the pane has operations), never a selection box.
    let end = first + point(px(10.), px(75.));
    cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    pane.read_with(cx, |p, _| {
        assert!(p.marquee.is_none());
        assert_eq!(p.tree.selected.len(), 2);
    });
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    pane.read_with(cx, |p, _| {
        assert!(p.marquee.is_none());
        assert_eq!(p.tree.selected.len(), 2);
        assert!(
            p.tree
                .selected
                .contains(dir.path().join("000.txt").as_path())
        );
        assert!(
            p.tree
                .selected
                .contains(dir.path().join("001.txt").as_path())
        );
    });

    // The same blank space on an unselected row still starts a box.
    let fourth = first + point(px(0.), px(75.));
    cx.simulate_mouse_down(fourth, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        fourth + point(px(10.), px(25.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    pane.read_with(cx, |p, _| {
        assert!(p.marquee.is_some());
        assert_eq!(p.tree.selected.len(), 2);
        assert!(
            p.tree
                .selected
                .contains(dir.path().join("003.txt").as_path())
        );
        assert!(
            p.tree
                .selected
                .contains(dir.path().join("004.txt").as_path())
        );
    });
    cx.simulate_mouse_up(
        fourth + point(px(10.), px(25.)),
        MouseButton::Left,
        Modifiers::none(),
    );
}

#[gpui::test]
async fn refresh_toolbar_shows_shortcut_tooltip(cx: &mut TestAppContext) {
    let executor = cx.executor();
    let dir = tempfile::tempdir().unwrap();
    let (_, cx) = open_pane(dir.path(), cx);
    let button = cx.debug_bounds("refresh").unwrap();
    cx.simulate_mouse_move(button.center(), None, gpui::Modifiers::none());
    executor.advance_clock(std::time::Duration::from_millis(600));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tooltip").is_some());
    assert!(
        cx.debug_bounds(crate::keybindings::shortcut(
            "tooltip-title-Refresh · ⌘R",
            "tooltip-title-Refresh · Ctrl+R"
        ))
        .is_some()
    );
}
