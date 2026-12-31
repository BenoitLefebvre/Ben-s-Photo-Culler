use super::*;
use crate::app::tests::config_in;

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn lot(moves: &[(&str, Option<&str>)]) -> Places {
    let moves = moves.iter();
    moves
        .map(|(from, to)| (from.into(), to.map(PathBuf::from)))
        .collect()
}

#[test]
fn photos_that_are_gone_are_left_out_with_a_word() {
    let mut open_in = OpenIn::new(system(), Arc::new(|| ()));
    open_in.question = Some(Question {
        app: "Studio.app".into(),
        files: paths(&["a", "b", "c"]),
        is_seen: true,
    });
    open_in.waiting.push(HandOver {
        app: None,
        files: paths(&["b"]),
        since: Instant::now(),
    });
    open_in.choosing.insert(7, paths(&["c", "d"]));
    // Another photo gets the name of the one that is gone.
    let lots = [
        lot(&[("b", None), ("c", Some("b"))]),
        lot(&[("b", Some("e"))]),
    ];
    let problems = open_in.follow(&lots);
    assert_eq!(
        problems,
        [
            "1 photo was left out because it is no longer there.",
            "The photo is no longer there."
        ]
    );
    assert_eq!(open_in.question.unwrap().files, paths(&["a", "e"]));
    assert!(open_in.waiting.is_empty());
    assert_eq!(open_in.choosing[&7], paths(&["e", "d"]));
}

#[test]
fn a_photo_on_its_way_does_not_count_as_not_saved() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = CullerApp::new(&egui::Context::default(), config_in(folder.path()));
    app.send(Some("Studio.app".into()), paths(&["a"]));
    app.note_unsaved();
    assert!(!app.is_unsaved.load(Ordering::SeqCst));
    assert!(app.is_handing_over.load(Ordering::SeqCst));
    app.open_in.waiting.clear();
    app.note_unsaved();
    assert!(!app.is_handing_over.load(Ordering::SeqCst));
}
