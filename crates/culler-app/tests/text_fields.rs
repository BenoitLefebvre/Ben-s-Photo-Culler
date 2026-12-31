//! What is typed into a text field reaches no photo, however fast it comes.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Config;
use culler_core::Section;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, accesskit::Role, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const ARROWS: [Key; 4] = [
    Key::ArrowRight,
    Key::ArrowLeft,
    Key::ArrowUp,
    Key::ArrowDown,
];

/// Three photos of one camera, which have 14 keywords.
fn three() -> Fixture {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let words = (0..14).map(|number| format!("<rdf:li>word {number}</rdf:li>"));
    let words = words.collect::<String>();
    for (name, millis) in [("a", 0), ("b", 10_000), ("c", 20_000)] {
        let exif = Exif::at(millis).model("Canon EOS R5");
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif.bytes())));
        fixture.write(&format!("{name}.xmp"), keywords(&words));
    }
    fs::create_dir(fixture.path("Web")).unwrap();
    fixture
}

fn keywords(words: &str) -> String {
    let start = r#"><dc:subject xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Bag>"#;
    let end = "</rdf:Bag></dc:subject></rdf:Description>";
    sidecar("").replacen("/>", &format!("{start}{words}{end}"), 1)
}

/// With all photos selected, which keys for photos would change.
#[track_caller]
fn loaded(fixture: &Fixture) -> Window {
    let mut config: Config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config.settings.filter_columns = vec![Section::Keywords.title().to_owned()];
    config.settings.filter_height = Some(300.0);
    config.settings.shows_filter = true;
    let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (3, 3) && app.selection.visible().len() == 3
    });
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "b", "c"]);
    window
}

fn key(key: Key, modifiers: Modifiers, text: Option<&str>) -> Vec<Event> {
    let press = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let text = text.map(|text| Event::Text(text.into()));
    [Some(press(true)), text, Some(press(false))]
        .into_iter()
        .flatten()
        .collect()
}

fn click(pos: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: NONE,
    };
    vec![button(true), button(false)]
}

/// All in one frame. The harness would give each event its own.
fn send(window: &mut Window, events: Vec<Event>) {
    window.harness.input_mut().events.extend(events);
    window.harness.step();
}

/// The fields with this role and, if it is given, this label.
#[track_caller]
fn place(window: &mut Window, role: Role, label: Option<&str>) -> Pos2 {
    window.harness.run_steps(30);
    let pos = {
        let mut fields = window.harness.get_all_by_role(role);
        let is_it = |node: &egui_kittest::Node| match label {
            Some(label) => node.accesskit_node().label().as_deref() == Some(label),
            None => true,
        };
        fields.rfind(is_it).expect("the field").rect().center()
    };
    window.harness.event(Event::PointerMoved(pos));
    window.harness.run_steps(2);
    pos
}

#[track_caller]
fn open_clocks(window: &mut Window) {
    window.harness.get_by_role(Role::ComboBox).click();
    window.harness.run();
    window.click("Camera clocks…");
}

/// What is in the fields. A number that is typed keeps its role.
fn typed(window: &Window) -> Vec<String> {
    let roles = [Role::TextInput, Role::SpinButton].into_iter();
    let nodes = roles.flat_map(|role| window.harness.query_all_by_role(role));
    nodes
        .filter_map(|node| node.accesskit_node().value())
        .collect()
}

#[track_caller]
fn assert_untouched(window: &mut Window, when: &str) {
    for name in ["a", "b", "c"] {
        let id = window.id(name);
        let xmp = &window.app().photo(id).unwrap().xmp;
        assert_eq!((xmp.rating, &xmp.label), (None, &None), "{when}: {name}");
    }
    assert_eq!(window.selected(), ["a", "b", "c"], "{when}");
}

/// Gives a field the keyboard with what `open` returns, then presses an arrow in
/// the same or the next frame, a letter and a digit.
#[track_caller]
fn check(what: &str, open: impl Fn(&mut Window) -> Vec<Event>) {
    let fixture = three();
    for arrow in ARROWS {
        for is_together in [false, true] {
            let when = format!("{what}, {arrow:?}, together: {is_together}");
            let mut window = loaded(&fixture);
            let mut events = open(&mut window);
            if is_together {
                events.extend(key(arrow, NONE, None));
                send(&mut window, events);
            } else {
                send(&mut window, events);
                send(&mut window, key(arrow, NONE, None));
            }
            send(&mut window, key(Key::X, NONE, Some("x")));
            send(&mut window, key(Key::Num5, NONE, Some("5")));
            window.harness.run_steps(2);
            assert_untouched(&mut window, &when);
            let typed = typed(&window);
            let is_there = typed.iter().any(|text| text.contains("x5"));
            assert!(is_there, "{when}: {typed:?}");
        }
    }
}

#[test]
fn an_arrow_leaves_the_keyboard_to_the_search_in_a_column() {
    check("column", |window| {
        click(place(window, Role::TextInput, None))
    });
}

#[test]
fn an_arrow_leaves_the_keyboard_to_the_pattern_for_new_names() {
    check("opened", |_| key(Key::R, CMD | SHIFT, None));
    check("clicked", |window| {
        window.press_with(CMD | SHIFT, Key::R);
        click(place(window, Role::TextInput, None))
    });
}

#[test]
fn an_arrow_leaves_the_keyboard_to_the_numbers_of_a_clock() {
    for part in ["d", "s"] {
        check(part, |window| {
            open_clocks(window);
            click(place(window, Role::SpinButton, Some(part)))
        });
    }
}

#[test]
fn an_arrow_leaves_the_keyboard_to_the_numbers_of_the_counter() {
    for label in ["Start at", "Digits"] {
        check(label, |window| {
            window.press_with(CMD | SHIFT, Key::R);
            window.until("the names", |app| app.has_names());
            window.click("Start and digits of the counter");
            click(place(window, Role::SpinButton, Some(label)))
        });
    }
}

/// Digits typed after it would rate the highlighted photos.
#[test]
fn tab_stays_in_the_search() {
    // In the frame that opens it, in the next, and once it has been there.
    for frames in [None, Some(0), Some(3)] {
        for modifiers in [NONE, SHIFT] {
            let when = format!("{frames:?} {modifiers:?}");
            let fixture = three();
            let mut window = loaded(&fixture);
            let (mut open, tab) = (key(Key::F, CMD, None), key(Key::Tab, modifiers, None));
            if let Some(frames) = frames {
                send(&mut window, open);
                window.harness.run_steps(frames);
                send(&mut window, tab);
            } else {
                open.extend(tab);
                send(&mut window, open);
            }
            send(&mut window, key(Key::Num3, NONE, Some("3")));
            send(&mut window, key(Key::X, NONE, Some("x")));
            window.harness.run_steps(2);
            assert_eq!(ratings(&mut window), [None; 3], "{when}");
            assert_eq!(typed(&window)[0], "3x", "{when}");
        }
    }
}

fn ratings(window: &mut Window) -> [Option<Rating>; 3] {
    ["a", "b", "c"].map(|name| window.rating(name))
}

/// What is typed before the click is still for the photos.
#[test]
fn keys_in_the_frame_of_a_click_into_a_field_are_not_for_the_photos() {
    const BUTTON: &str = "Find photos by name (Cmd+F)";
    for what in ["search", "button", "column"] {
        for is_before in [false, true] {
            let fixture = three();
            let mut window = loaded(&fixture);
            let pos = match what {
                "search" => {
                    window.press_with(CMD, Key::F);
                    window.press(Key::Escape);
                    window.press_with(CMD, Key::F);
                    send(&mut window, vec![Event::Text("jpg".into())]);
                    window.press(Key::Escape);
                    assert!(!window.harness.ctx.text_edit_focused());
                    place(&mut window, Role::TextInput, Some("Search by name"))
                }
                "button" => place(&mut window, Role::Button, Some(BUTTON)),
                _ => place(&mut window, Role::TextInput, None),
            };
            let (mut events, three) = (click(pos), key(Key::Num3, NONE, Some("3")));
            if is_before {
                events.splice(0..0, three);
            } else {
                events.extend(three);
                events.extend(key(Key::X, NONE, Some("x")));
            }
            send(&mut window, events);
            window.harness.run_steps(3);
            let rating = is_before.then_some(Rating::Stars(3));
            let when = format!("{what}, before: {is_before}");
            assert_eq!(ratings(&mut window), [rating; 3], "{when}");
            assert!(window.harness.ctx.text_edit_focused(), "{when}");
        }
    }
}

/// Also in the first frame, in which egui takes the keyboard away by itself.
#[test]
fn escape_right_after_the_search_opens_ends_it() {
    for (is_together, is_clicked) in [(false, false), (true, false), (false, true)] {
        let fixture = three();
        let mut window = loaded(&fixture);
        let (mut open, escape) = (key(Key::F, CMD, None), key(Key::Escape, NONE, None));
        if is_clicked {
            window.press_with(CMD, Key::F);
            window.click_cell("a.jpg", NONE);
            window.press_with(CMD, Key::A);
            open = click(place(&mut window, Role::TextInput, Some("Search by name")));
        }
        if is_together {
            open.extend(escape);
            send(&mut window, open);
        } else {
            send(&mut window, open);
            send(&mut window, escape);
        }
        window.harness.run_steps(2);
        let field = (window.harness).query_by_role_and_label(Role::TextInput, "Search by name");
        assert!(field.is_none(), "{is_together} {is_clicked}");
        assert_untouched(&mut window, "Escape");
        send(&mut window, key(Key::X, NONE, Some("x")));
        let rejected = Some(Rating::Rejected);
        assert_eq!(ratings(&mut window), [rejected; 3], "{is_together}");
    }
}

/// Cmd+D is for the photos, but not while something is typed.
#[test]
fn cmd_d_in_a_text_field_changes_neither_the_selection_nor_the_text() {
    let fixture = three();
    type Open = fn(&mut Window);
    let open: [(&str, &str, Open); 5] = [
        ("folder", "jpg", |window| {
            let arrow = "Open the folder Photos";
            if window.harness.query_by_label(arrow).is_some() {
                window.click(arrow);
            }
            window.harness.run_steps(30);
            let row = (window.harness).get_by_role_and_label(Role::ListBoxOption, "Web");
            row.click_secondary();
            window.harness.run();
            window.click("New folder");
            window.until("the field", |app| app.is_naming_folder());
            let start = Instant::now();
            while !window.harness.ctx.text_edit_focused() {
                assert!(start.elapsed() < LIMIT);
                window.harness.step();
                std::thread::sleep(Duration::from_millis(5));
            }
        }),
        ("search", "jpg", |window| window.press_with(CMD, Key::F)),
        ("column", "wor", |window| {
            let events = click(place(window, Role::TextInput, None));
            send(window, events);
        }),
        ("pattern", "jpg", |window| {
            window.press_with(CMD | SHIFT, Key::R);
            window.press_with(CMD, Key::A);
        }),
        ("clock", "7", |window| {
            open_clocks(window);
            let events = click(place(window, Role::SpinButton, Some("s")));
            send(window, events);
        }),
    ];
    for (what, text, open) in open {
        let mut window = loaded(&fixture);
        open(&mut window);
        send(&mut window, key(Key::D, CMD, None));
        window.harness.run_steps(2);
        assert_untouched(&mut window, what);
        assert!(window.harness.ctx.text_edit_focused(), "{what}");
        window.harness.event(Event::Text(text.into()));
        window.harness.run_steps(2);
        let before = typed(&window);
        assert!(before.iter().any(|it| it == text), "{what}: {before:?}");
        // Also with a part of it marked, and from the middle of it.
        for keys in [
            vec![],
            vec![(Key::ArrowLeft, SHIFT)],
            vec![(Key::ArrowLeft, NONE)],
        ] {
            for (other, modifiers) in keys {
                send(&mut window, key(other, modifiers, None));
            }
            send(&mut window, key(Key::D, CMD, None));
            window.harness.run_steps(2);
            assert_eq!(typed(&window), before, "{what}");
            assert_untouched(&mut window, what);
        }
    }
}
