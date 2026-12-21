//! Scenarios on three screens laid out like a desk: a big screen, a second one to its
//! right, and a laptop at scale 1.25 further right.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aleph_config::{Action, Config, Mods};
use aleph_ipc::Anchor;

use super::*;

fn config(extra: &str) -> Arc<Config> {
    let text = format!("[view]\nanimation_ms = 0\n{extra}");
    Arc::new(Config::from_text(&text, Path::new("test.toml")).unwrap())
}

struct Desk {
    w: World,
    dp: OutputId,
    hdmi: OutputId,
    edp: OutputId,
}

impl Desk {
    fn new(extra: &str) -> Desk {
        let mut w = World::new(config(extra), false);
        let dp = w.output_connected(OutputIdentity::connector("DP-1"), Rect::new(0.0, 0.0, 2560.0, 1440.0), 1.0);
        let hdmi =
            w.output_connected(OutputIdentity::connector("HDMI-A-2"), Rect::new(2560.0, 180.0, 1920.0, 1080.0), 1.0);
        let edp = w.output_connected(OutputIdentity::connector("eDP-1"), Rect::new(4480.0, 180.0, 1536.0, 864.0), 1.25);
        w.take_effects();
        Desk { w, dp, hdmi, edp }
    }

    /// Opens a window on the active screen, then puts it at `rect` (canvas coordinates).
    fn open(&mut self, app: &str, rect: Rect) -> WindowId {
        let id = self.w.window_created(NewWindow { app_id: app.into(), ..NewWindow::default() });
        self.w.window_mapped(id, rect.size());
        self.w.move_window(id, rect.origin());
        self.check();
        id
    }

    /// Opens a window on a given screen (the pointer goes there first).
    fn open_on(&mut self, output: OutputId, app: &str, rect: Rect) -> WindowId {
        self.w.pointer_motion(output, Point::new(5.0, 5.0));
        self.open(app, rect)
    }

    fn run(&mut self, action: &str) {
        let action: Action = action.parse().unwrap();
        let _ = self.w.dispatch(&action);
        self.check();
    }

    fn check(&self) {
        self.w.check_invariants().unwrap();
    }

    fn current(&self, o: OutputId) -> DesktopId {
        self.w.output(o).unwrap().current
    }

    fn number_shown(&self, o: OutputId) -> u8 {
        self.w.desktop(self.current(o)).unwrap().number
    }

    fn view(&self, o: OutputId) -> View {
        self.w.desktop(self.current(o)).unwrap().view
    }

    fn warps(&mut self) -> Vec<OutputId> {
        self.w
            .take_effects()
            .into_iter()
            .filter_map(|e| match e {
                Effect::WarpPointer { output, .. } => Some(output),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn focus_carries_on_to_the_next_screen_at_the_edge() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(-300.0, -200.0, 600.0, 400.0));
    // on the second screen: one window near its left edge, one far right at the same height
    let near = d.open_on(d.hdmi, "near", Rect::new(-900.0, -100.0, 300.0, 300.0));
    let far = d.open_on(d.hdmi, "far", Rect::new(500.0, -100.0, 300.0, 300.0));
    d.w.focus_window(a).unwrap();
    d.w.take_effects();
    let dp_view = d.view(d.dp);

    d.run("focus right");
    assert_eq!(d.w.focused(), Some(near));
    assert_eq!(d.w.active_output(), Some(d.hdmi));
    assert_eq!(d.view(d.dp), dp_view, "the screen we left doesn't move");
    assert_eq!(d.warps(), vec![d.hdmi], "the pointer follows onto the other screen");

    d.run("focus right");
    assert_eq!(d.w.focused(), Some(far));
    // the laptop screen has no window: it becomes active with nothing focused
    d.run("focus right");
    assert_eq!(d.w.focused(), None);
    assert_eq!(d.w.active_output(), Some(d.edp));
    d.run("focus left");
    assert_eq!(d.w.focused(), Some(far), "coming back picks the window nearest the edge");
    d.run("focus left");
    d.run("focus left");
    assert_eq!(d.w.focused(), Some(a), "and back again");
}

#[test]
fn closing_focuses_the_previous_window_by_default() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(0.0, 0.0, 400.0, 400.0));
    let far = d.open_on(d.dp, "far", Rect::new(3000.0, 0.0, 400.0, 400.0));
    let near = d.open_on(d.dp, "near", Rect::new(500.0, 0.0, 400.0, 400.0));
    d.w.focus_window(far).unwrap();
    d.w.focus_window(a).unwrap();
    d.w.window_closed(a);
    d.check();
    assert_eq!(d.w.focused(), Some(far), "the last focused, not the nearest ({near:?})");
}

#[test]
fn closing_focuses_the_nearest_window_on_the_same_screen() {
    let mut d = Desk::new("[focus]\non_close = \"nearest\"");
    let a = d.open_on(d.dp, "a", Rect::new(800.0, 0.0, 400.0, 400.0));
    let near = d.open_on(d.dp, "near", Rect::new(1300.0, 0.0, 400.0, 400.0));
    let b = d.open_on(d.dp, "b", Rect::new(-1200.0, 0.0, 400.0, 400.0));
    // closer in the layout, but on another screen
    let _c = d.open_on(d.hdmi, "c", Rect::new(-900.0, 0.0, 300.0, 300.0));
    d.w.focus_window(b).unwrap();
    d.w.focus_window(a).unwrap();
    d.w.window_closed(a);
    d.check();
    assert_eq!(d.w.focused(), Some(near), "the nearest, not the last focused ({b:?})");
    assert_eq!(d.w.active_output(), Some(d.dp));
}

#[test]
fn focusing_a_hidden_window_switches_its_own_screen_only() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("desktop 2");
    let x = d.open("x", Rect::new(0.0, 0.0, 400.0, 400.0));
    d.run("desktop 1");
    let h = d.open_on(d.hdmi, "h", Rect::new(0.0, 0.0, 400.0, 400.0));
    assert_eq!(d.w.focused(), Some(h));
    let hdmi_view = d.view(d.hdmi);
    d.w.take_effects();

    d.w.focus_window(x).unwrap();
    d.check();
    assert_eq!(d.number_shown(d.dp), 2);
    assert_eq!(d.number_shown(d.hdmi), 1);
    assert_eq!(d.view(d.hdmi), hdmi_view);
    assert_eq!(d.warps(), vec![d.dp]);
}

#[test]
fn desktops_are_per_screen_and_the_same_key_goes_back() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("desktop 3");
    assert_eq!(d.number_shown(d.dp), 3);
    assert_eq!(d.number_shown(d.hdmi), 1);
    d.run("desktop 3");
    assert_eq!(d.number_shown(d.dp), 1, "same key again: previous desktop");
    d.run("desktop back");
    assert_eq!(d.number_shown(d.dp), 3);
    // empty desktops nobody looks at are dropped, their view remembered
    d.run("pan right 500");
    let view = d.view(d.dp);
    d.run("desktop 1");
    assert!(d.w.desktops().all(|x| !(x.owner == d.dp && x.number == 3)));
    d.run("desktop 3");
    assert_eq!(d.view(d.dp), view);
}

#[test]
fn sending_to_a_desktop_keeps_the_window_where_it_is() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(0.0, 0.0, 400.0, 400.0));
    let b = d.open_on(d.dp, "b", Rect::new(500.0, 0.0, 400.0, 400.0));
    d.w.focus_window(b).unwrap();
    d.run("send-to-desktop 2");
    assert_eq!(d.number_shown(d.dp), 1, "we stay here");
    assert_eq!(d.w.focused(), Some(a));
    assert_eq!(d.w.window(b).unwrap().rect.origin(), Point::new(500.0, 0.0));
    let two = d.w.window_desktop(b).unwrap();
    assert_eq!(d.w.desktop(two).unwrap().number, 2);
}

#[test]
fn a_window_sliding_under_a_still_pointer_doesnt_take_focus() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(-1000.0, -200.0, 400.0, 400.0));
    let b = d.open_on(d.dp, "b", Rect::new(600.0, -200.0, 400.0, 400.0));
    d.w.focus_window(a).unwrap();
    // pointer resting on empty canvas, right of the centre
    let rest = Point::new(2100.0, 720.0);
    d.w.pointer_motion(d.dp, rest);
    assert_eq!(d.w.focused(), Some(a));
    // the view moves so b slides under the pointer
    d.run("pan right 800");
    assert_eq!(d.w.window_at(d.dp, rest), Some(b));
    assert_eq!(d.w.focused(), Some(a));
    // only a real move gives it the focus
    d.w.pointer_motion(d.dp, Point::new(rest.x + 1.0, rest.y));
    assert_eq!(d.w.focused(), Some(b));
}

#[test]
fn an_unplugged_screen_gets_a_grace_period_then_its_desktops_are_adopted() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(0.0, 0.0, 400.0, 400.0));
    d.run("desktop 2");
    let b = d.open("b", Rect::new(0.0, 0.0, 400.0, 400.0));
    d.run("pan up 300");
    let view_two = d.view(d.dp);
    let dp_identity = d.w.output(d.dp).unwrap().identity.clone();

    d.w.output_disconnected(d.dp);
    d.w.advance(Duration::from_secs(1));
    d.check();
    assert!(d.w.desktops().all(|x| x.owner != d.dp || x.host == d.dp), "nothing moves within the grace period");

    d.w.advance(Duration::from_secs(4));
    d.check();
    let hosted: Vec<_> = d.w.desktops().filter(|x| x.owner == d.dp).map(|x| (x.number, x.host)).collect();
    assert!(hosted.contains(&(1, d.hdmi)) && hosted.contains(&(2, d.hdmi)), "{hosted:?}");
    let names: Vec<String> = d.w.desktop_infos().into_iter().filter(|i| i.host == "HDMI-A-2").map(|i| i.name).collect();
    assert!(names.contains(&"DP-1·2".to_string()), "{names:?}");
    // its windows are still there, and can be reached
    d.w.focus_window(a).unwrap();
    assert_eq!(d.w.window_output(a), Some(d.hdmi));

    // plugged back: everything goes home, with its views
    let back = d.w.output_connected(dp_identity, Rect::new(0.0, 0.0, 2560.0, 1440.0), 1.0);
    d.check();
    assert_eq!(back, d.dp);
    assert_eq!(d.w.window_output(a), Some(d.dp));
    assert_eq!(d.w.window_output(b), Some(d.dp));
    let two = d.w.window_desktop(b).unwrap();
    assert_eq!(d.w.desktop(two).unwrap().view, view_two);
    assert!(d.w.desktop_infos().iter().all(|i| i.host != "HDMI-A-2" || i.output == "HDMI-A-2"));
}

#[test]
fn a_screen_back_within_the_grace_period_changes_nothing() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(0.0, 0.0, 400.0, 400.0));
    let identity = d.w.output(d.dp).unwrap().identity.clone();
    d.w.output_disconnected(d.dp);
    d.w.advance(Duration::from_secs(2));
    d.w.output_connected(identity, Rect::new(0.0, 0.0, 2560.0, 1440.0), 1.0);
    d.w.advance(Duration::from_secs(10));
    d.check();
    assert_eq!(d.w.window_output(a), Some(d.dp));
    assert!(d.w.desktops().all(|x| x.host == x.owner));
}

#[test]
fn a_window_opens_where_it_was_launched() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("desktop 2");
    d.run("spawn kitty");
    let launch =
        d.w.take_effects()
            .into_iter()
            .find_map(|e| match e {
                Effect::Spawn { launch, .. } => Some(launch),
                _ => None,
            })
            .unwrap();
    // meanwhile the focus moved to another screen
    d.w.pointer_motion(d.hdmi, Point::new(10.0, 10.0));
    let id = d.w.window_created(NewWindow { app_id: "kitty".into(), launch: Some(launch), ..NewWindow::default() });
    d.w.window_mapped(id, Size::new(800.0, 600.0));
    d.check();
    assert_eq!(d.w.window_output(id), Some(d.dp));
    let desk = d.w.window_desktop(id).unwrap();
    assert_eq!(d.w.desktop(desk).unwrap().number, 2);
}

#[test]
fn a_move_before_the_window_maps_is_kept() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    let id = d.w.window_created(NewWindow { app_id: "clock".into(), ..NewWindow::default() });
    d.w.move_window(id, Point::new(123.0, 456.0));
    d.w.window_mapped(id, Size::new(600.0, 180.0));
    assert_eq!(d.w.window(id).unwrap().rect, Rect::new(123.0, 456.0, 600.0, 180.0));
}

#[test]
fn resizing_keeps_the_anchor_in_place() {
    let mut d = Desk::new("");
    let id = d.open_on(d.dp, "a", Rect::new(100.0, 100.0, 400.0, 300.0));
    // keyboard resize: the top-left corner stays
    d.run("resize 40 0");
    d.w.window_resized(id, Size::new(440.0, 300.0));
    assert_eq!(d.w.window(id).unwrap().rect, Rect::new(100.0, 100.0, 440.0, 300.0));
    // from the bottom-right: that corner stays, whatever size the app picks
    d.w.resize_window(id, Size::new(200.0, 200.0), Anchor::BottomRight);
    d.w.window_resized(id, Size::new(250.0, 210.0));
    let r = d.w.window(id).unwrap().rect;
    assert_eq!((r.right(), r.bottom()), (540.0, 400.0));
}

#[test]
fn new_windows_open_beside_the_focused_one() {
    let mut d = Desk::new("[windows]\nplacement = \"near-focus\"\n");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    let a = d.w.window_created(NewWindow::default());
    d.w.window_mapped(a, Size::new(800.0, 600.0));
    let ra = d.w.window(a).unwrap().rect;
    let b = d.w.window_created(NewWindow::default());
    d.w.window_mapped(b, Size::new(800.0, 600.0));
    let rb = d.w.window(b).unwrap().rect;
    assert_eq!(rb.x, ra.right() + 14.0);
    assert_eq!(rb.y, ra.y);
    assert_eq!(d.w.focused(), Some(b));
}

#[test]
fn overview_frames_the_desktop_and_comes_back() {
    let mut d = Desk::new("");
    d.open_on(d.dp, "a", Rect::new(-3000.0, -1000.0, 800.0, 600.0));
    d.open_on(d.dp, "b", Rect::new(3000.0, 1000.0, 800.0, 600.0));
    let before = d.view(d.dp);
    d.run("overview");
    let framed = d.view(d.dp);
    assert!(framed.zoom < 0.5);
    let vp = d.w.target_viewport(d.dp).unwrap();
    for w in d.w.windows() {
        assert!(vp.visible_canvas().contains_rect(&w.rect), "{:?} out of the overview", w.rect);
    }
    d.run("overview");
    assert_eq!(d.view(d.dp), before);
}

#[test]
fn keyboard_focus_brings_the_pointer_along() {
    let mut d = Desk::new("");
    let a = d.open_on(d.dp, "a", Rect::new(-1000.0, -200.0, 400.0, 400.0));
    let b = d.open_on(d.dp, "b", Rect::new(600.0, -200.0, 400.0, 400.0));
    d.w.focus_window(a).unwrap();
    let on_a = d.w.window_on_screen(a).unwrap().1.center();
    d.w.pointer_motion(d.dp, on_a);
    d.w.take_effects();
    d.run("focus right");
    assert_eq!(d.w.focused(), Some(b));
    let (o, p) = d.w.pointer().unwrap();
    assert_eq!(o, d.dp);
    assert_eq!(d.w.window_at(d.dp, p), Some(b), "the pointer is on the newly focused window");
}

#[test]
fn views_animate_and_report_when_they_land() {
    let mut w = World::new(Arc::new(Config::default()), false);
    let o = w.output_connected(OutputIdentity::connector("DP-1"), Rect::new(0.0, 0.0, 1920.0, 1080.0), 1.0);
    w.take_events();
    w.dispatch(&"pan right 1000".parse().unwrap()).unwrap();
    assert!(w.is_animating());
    let d = w.output(o).unwrap().current;
    w.advance(Duration::from_millis(100));
    let mid = w.displayed_view(d).unwrap().center.x;
    assert!(mid > 0.0 && mid < 1000.0);
    w.advance(Duration::from_millis(250));
    assert!(!w.is_animating());
    let events = w.take_events();
    assert!(events.iter().any(|e| matches!(e, aleph_ipc::Event::ViewSettled { .. })));
}

#[test]
fn a_window_bigger_than_the_screen_is_brought_down_to_fit() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.hdmi, Point::new(10.0, 10.0));
    let id = d.w.window_created(NewWindow::default());
    d.w.take_effects();
    d.w.window_mapped(id, Size::new(3000.0, 2000.0));
    let asked = d.w.take_effects().into_iter().find_map(|e| match e {
        Effect::Configure { window, size, .. } if window == id => size,
        _ => None,
    });
    assert_eq!(asked, Some(Size::new(1920.0 - 48.0, 1080.0 - 48.0)));
    let vp = d.w.target_viewport(d.hdmi).unwrap();
    assert!(vp.usable_canvas().contains_rect(&d.w.window(id).unwrap().rect));
}

#[test]
fn new_windows_follow_a_square_spiral() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    fn open(w: &mut World, width: f64, height: f64) -> (WindowId, Rect) {
        let id = w.window_created(NewWindow::default());
        w.window_mapped(id, Size::new(width, height));
        (id, w.window(id).unwrap().rect)
    }
    // right, down, left, left, up, up, right, right, right
    let expected = [
        (-200.0, -150.0),
        (214.0, -150.0),
        (214.0, 164.0),
        (-200.0, 164.0),
        (-614.0, 164.0),
        (-614.0, -150.0),
        (-614.0, -464.0),
        (-200.0, -464.0),
        (214.0, -464.0),
        (628.0, -464.0),
    ];
    let mut ids = Vec::new();
    for (n, (x, y)) in expected.iter().enumerate() {
        let (id, r) = open(&mut d.w, 400.0, 300.0);
        assert_eq!((r.x, r.y), (*x, *y), "window {n}");
        ids.push(id);
    }
    // a dialog opens over its window, outside the spiral
    let parent = d.w.focused().unwrap();
    let dialog = d.w.window_created(NewWindow { parent: Some(parent), ..NewWindow::default() });
    d.w.window_mapped(dialog, Size::new(200.0, 100.0));
    assert_eq!(d.w.window(dialog).unwrap().rect.center(), d.w.window(parent).unwrap().rect.center());
    // a closed window's spot is taken again
    d.w.window_closed(ids[3]);
    assert_eq!(open(&mut d.w, 400.0, 300.0).1.origin(), Point::new(-200.0, 164.0));
}

#[test]
fn spiral_windows_of_any_size_never_cover_each_other() {
    let mut d = Desk::new("");
    let sizes = [(900.0, 700.0), (300.0, 200.0), (500.0, 900.0), (1200.0, 300.0), (200.0, 200.0), (700.0, 500.0)];
    let mut rects = Vec::new();
    for n in 0..18 {
        let (w, h) = sizes[n % sizes.len()];
        let id = d.w.window_created(NewWindow::default());
        d.w.window_mapped(id, Size::new(w, h));
        rects.push(d.w.window(id).unwrap().rect);
    }
    for (a, ra) in rects.iter().enumerate() {
        for rb in &rects[a + 1..] {
            assert!(ra.intersection(rb).is_none_or(|i| i.area() < 0.5), "{ra:?} covers {rb:?}");
        }
    }
}

#[test]
fn home_shows_the_origin_and_comes_back() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("pan right 3000");
    let away = d.view(d.dp);
    d.run("home");
    let home = d.view(d.dp);
    assert!(home.center.distance2(Point::new(0.0, 0.0)) < 1e4, "near the origin: {home:?}");
    assert_eq!(home.zoom, away.zoom);
    d.run("home");
    assert_eq!(d.view(d.dp), away, "back where it was");
    // moved after going home: the next press goes home again
    d.run("home");
    d.run("pan down 500");
    d.run("home");
    assert!(d.view(d.dp).center.distance2(Point::new(0.0, 0.0)) < 1e4);
    d.check();
}

const SCENE: &str = r#"
[snap]
gap = 10

[scene.dev]
output = "HDMI-A-2"
desktop = 2
anchor = "canvas"
focus = "editor"

[[scene.dev.window]]
name = "editor"
app_id = "emacs"
command = "emacs {dir}"
rect = [0, 0, 800, 600]

[[scene.dev.window]]
name = "term"
command = "kitty --directory {dir}"
beside = { of = "editor", side = "right" }

[[scene.dev.window]]
command = "kitty"
beside = { of = "term", side = "below", align = "end" }
size = [300, 200]
"#;

/// The windows a scene asked to start: each one created from its launch and mapped at
/// `sizes` (the size the app picks when the scene doesn't say).
fn open_launched(d: &mut Desk, sizes: &[Size]) -> Vec<(String, WindowId)> {
    let spawns: Vec<(String, LaunchId)> =
        d.w.take_effects()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Spawn { command, launch } => Some((command, launch)),
                _ => None,
            })
            .collect();
    let mut out = Vec::new();
    for ((command, launch), size) in spawns.into_iter().zip(sizes) {
        let id = d.w.window_created(NewWindow { app_id: "x".into(), launch: Some(launch), ..NewWindow::default() });
        let size = d.w.window(id).unwrap().props.size.unwrap_or(*size);
        d.w.window_mapped(id, size);
        out.push((command, id));
    }
    d.check();
    out
}

#[test]
fn a_scene_opens_each_window_in_its_place() {
    let mut d = Desk::new(SCENE);
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("scene load dev dir=/src");
    let opened = open_launched(&mut d, &[Size::new(1.0, 1.0), Size::new(500.0, 400.0), Size::new(1.0, 1.0)]);
    assert_eq!(opened[0].0, "emacs /src", "variables filled in");
    assert_eq!(opened[1].0, "kitty --directory /src");
    let rect = |id| d.w.window(id).unwrap().rect;
    assert_eq!(rect(opened[0].1), Rect::new(0.0, 0.0, 800.0, 600.0));
    assert_eq!(rect(opened[1].1), Rect::new(810.0, 0.0, 500.0, 400.0), "right of the editor, top aligned");
    assert_eq!(rect(opened[2].1), Rect::new(1010.0, 410.0, 300.0, 200.0), "below the terminal, right edges lined up");
    // on HDMI's desktop 2, shown there, with the named window focused
    assert_eq!(d.w.window_output(opened[0].1), Some(d.hdmi));
    assert_eq!(d.number_shown(d.hdmi), 2);
    assert_eq!(d.w.focused(), Some(opened[0].1));

    d.run("scene close dev");
    let closed: Vec<WindowId> =
        d.w.take_effects().into_iter().filter_map(|e| if let Effect::Close(w) = e { Some(w) } else { None }).collect();
    assert_eq!(closed.len(), 3);
}

#[test]
fn a_scene_reuses_open_windows_and_goes_beside_others() {
    let mut d = Desk::new(SCENE.replace("anchor = \"canvas\"", "anchor = \"view\"").as_str());
    d.w.pointer_motion(d.hdmi, Point::new(10.0, 10.0));
    d.run("desktop 2");
    let emacs = d.open("emacs", Rect::new(3000.0, 3000.0, 700.0, 500.0));
    let other = d.open("firefox", Rect::new(-300.0, -300.0, 800.0, 600.0));
    d.w.take_effects();
    d.run("scene load dev dir=/src");
    let spawned = d.w.take_effects().iter().filter(|e| matches!(e, Effect::Spawn { .. })).count();
    assert_eq!(spawned, 2, "the open emacs is reused, the two terminals start");
    let editor = d.w.window(emacs).unwrap().rect;
    let firefox = d.w.window(other).unwrap().rect;
    assert!(!editor.overlaps(&firefox), "the group went beside the window in the way: {editor:?}");
    assert_eq!(editor.x, firefox.right() + 10.0);
}

#[test]
fn saving_a_desktop_writes_a_scene_that_loads_back() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("spawn kitty -1");
    let launch = match d.w.take_effects().pop() {
        Some(Effect::Spawn { launch, .. }) => launch,
        e => panic!("{e:?}"),
    };
    let term = d.w.window_created(NewWindow { app_id: "kitty".into(), launch: Some(launch), ..NewWindow::default() });
    d.w.window_mapped(term, Size::new(600.0, 400.0));
    d.w.move_window(term, Point::new(100.0, 50.0));
    d.open("emacs", Rect::new(800.0, 50.0, 500.0, 700.0));
    d.run("scene save work");
    let Some(Effect::SaveScene { scene, .. }) = d.w.take_effects().pop() else { panic!("no scene") };
    let text = scene.to_toml();
    assert!(text.contains("command = \"kitty -1\""), "{text}");
    assert!(text.contains("output = \"DP-1\""), "{text}");
    let dir = std::env::temp_dir().join(format!("alephwm-save-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("scenes")).unwrap();
    std::fs::write(dir.join("config.toml"), "").unwrap();
    std::fs::write(dir.join("scenes/work.toml"), &text).unwrap();
    let loaded = Config::load(&dir.join("config.toml"));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(loaded.unwrap().scenes["work"].windows.len(), 2, "{text}");

    d.run("scene save near relative");
    let Some(Effect::SaveScene { scene, .. }) = d.w.take_effects().pop() else { panic!("no scene") };
    assert!(scene.relative && scene.output.is_none());
}

#[test]
fn loading_a_scene_again_puts_its_windows_back() {
    let mut d = Desk::new(
        "[scene.pair]\nanchor = \"canvas\"\n[[scene.pair.window]]\napp_id = \"x\"\ncommand = \"a\"\nrect = [0, 0, 400, 300]\n\
         [[scene.pair.window]]\napp_id = \"x\"\ncommand = \"b\"\nrect = [500, 0, 400, 300]\n",
    );
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    d.run("scene load pair");
    let opened = open_launched(&mut d, &[Size::new(1.0, 1.0), Size::new(1.0, 1.0)]);
    d.w.move_window(opened[0].1, Point::new(-3000.0, 900.0));
    d.run("scene load pair");
    assert!(!d.w.take_effects().iter().any(|e| matches!(e, Effect::Spawn { .. })), "nothing new started");
    assert_eq!(d.w.window(opened[0].1).unwrap().rect.origin(), Point::new(0.0, 0.0), "moved back");
    d.run("scene close pair");
    let closes = d.w.take_effects().iter().filter(|e| matches!(e, Effect::Close(_))).count();
    assert_eq!(closes, 2, "the windows belong to the new load");
}

#[test]
fn alt_tab_held_goes_further_back_and_settles_on_release() {
    let mut d = Desk::new("");
    d.w.pointer_motion(d.dp, Point::new(10.0, 10.0));
    let a = d.open("a", Rect::new(0.0, 0.0, 300.0, 200.0));
    let b = d.open("b", Rect::new(400.0, 0.0, 300.0, 200.0));
    let c = d.open("c", Rect::new(800.0, 0.0, 300.0, 200.0));
    for w in [a, b, c] {
        d.w.focus_window_by_action(w);
    }
    assert_eq!(d.w.focused(), Some(c));
    let tab = 0xff09; // Tab
    // Alt held, Tab twice: c → b → a
    d.w.key_pressed(Mods::ALT, Some(tab), tab, false, false);
    assert_eq!(d.w.focused(), Some(b));
    d.w.key_pressed(Mods::ALT, Some(tab), tab, false, false);
    assert_eq!(d.w.focused(), Some(a));
    d.w.modifiers_changed(Mods::NONE);
    // a settled first, c (where it started) second: a lone Alt+Tab goes back to c
    d.w.key_pressed(Mods::ALT, Some(tab), tab, false, false);
    d.w.modifiers_changed(Mods::NONE);
    assert_eq!(d.w.focused(), Some(c));
    d.check();
}
