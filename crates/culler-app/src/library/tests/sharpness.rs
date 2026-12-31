//! What becomes of measuring that goes wrong.

use culler_image::{FocusArea, Sharpness};

use super::*;

/// One photo with a focus point, which is being measured.
fn begun() -> (ByHand, PhotoId, Job) {
    let mut by_hand = ByHand::new(1);
    let metadata = Metadata {
        focus: vec![FocusArea::default()],
        ..Metadata::default()
    };
    for result in by_hand.metadata(&Ok((Arc::new(metadata), None))) {
        by_hand.library.apply(result);
    }
    by_hand.library.measure_sharpness(true);
    let id = by_hand.ids()[0];
    let job = asked(&mut by_hand);
    (by_hand, id, job)
}

/// The next job of this kind.
fn asked(by_hand: &mut ByHand) -> Job {
    loop {
        let finished = by_hand.library.finished.recv_timeout(LIMIT);
        match finished.expect("nobody asked") {
            Finished::Sharpness { job, .. } => return job,
            Finished::Metadata { .. } | Finished::Image { .. } => {}
            other => {
                by_hand.library.apply(other);
            }
        }
    }
}

fn answer(by_hand: &mut ByHand, job: Job, result: Result<Sharpness, Problem>) {
    by_hand.library.apply(Finished::Sharpness { job, result });
}

fn is_asked(library: &Library, id: PhotoId) -> bool {
    library.tools.queue.contains(id, Task::Sharpness)
}

#[test]
fn a_photo_that_could_not_be_read_is_not_sure_and_tried_once_more() {
    let (mut by_hand, id, job) = begun();
    let passing = || Err(Problem::Passing("it crashed".into()));
    assert_eq!(by_hand.library.sharpness(id), None);
    answer(&mut by_hand, job, passing());
    assert_eq!(by_hand.library.sharpness(id), Some(Sharpness::NotSure));
    assert!(!is_asked(&by_hand.library, id));
    by_hand.library.refocused();
    let again = asked(&mut by_hand);
    answer(&mut by_hand, again, passing());
    by_hand.library.refocused();
    assert!(!is_asked(&by_hand.library, id));
    assert_eq!(by_hand.library.sharpness(id), Some(Sharpness::NotSure));
}

#[test]
fn a_broken_decoder_says_nothing_about_a_photo() {
    let (mut by_hand, id, job) = begun();
    answer(&mut by_hand, job, Err(Problem::Decoder("gone".into())));
    assert_eq!(by_hand.library.sharpness(id), None);
    assert_eq!(by_hand.library.decoder_fault(), Some("gone"));
    by_hand.library.refocused();
    let again = asked(&mut by_hand);
    answer(&mut by_hand, again, Ok(Sharpness::Blurred));
    assert_eq!(by_hand.library.sharpness(id), Some(Sharpness::Blurred));
    assert_eq!(by_hand.library.decoder_fault(), None);
}

#[test]
fn an_answer_about_an_earlier_file_does_not_count() {
    let (mut by_hand, id, job) = begun();
    let revision = by_hand.library.new_revision();
    let state = by_hand.library.states.get_mut(&id).unwrap();
    state.start_over(revision);
    answer(&mut by_hand, job, Ok(Sharpness::Blurred));
    assert_eq!(by_hand.library.sharpness(id), None);
}

#[test]
fn a_photo_that_could_not_be_read_while_it_was_moved_is_measured_after() {
    let (mut by_hand, id, job) = begun();
    let primary = by_hand.library.photos[0].primary.clone();
    let mover = by_hand.library.freeze(&[primary]);
    answer(&mut by_hand, job, Err(Problem::Passing("not there".into())));
    assert_eq!(by_hand.library.sharpness(id), None);
    drop(mover);
    let again = asked(&mut by_hand);
    answer(&mut by_hand, again, Ok(Sharpness::Sharp));
    assert_eq!(by_hand.library.sharpness(id), Some(Sharpness::Sharp));
}
