//! Looks whether a newer version of the app has been released. Nothing here asks
//! for that by itself, and what asks the internet is given from outside.

use std::sync::Arc;

use crossbeam_channel::{Receiver, TryRecvError, bounded};
use serde::Deserialize;

use crate::platform;

/// Where the releases are on GitHub. All addresses are made from this.
const REPOSITORY: &str = "BenoitLefebvre/Ben-s-Photo-Culler";
const OWN_VERSION: &str = env!("CARGO_PKG_VERSION");
/// In bytes. The notes of a release can be long, but not this long.
const MAX_ANSWER: usize = 1_000_000;
/// More numbers than this are no version.
const MAX_NUMBERS: usize = 4;

/// Gets what GitHub says about the latest release, or `None`. Returns at once.
pub type Fetch = Arc<dyn Fn(Answered) + Send + Sync>;
/// Called on any thread.
pub type Answered = Box<dyn FnOnce(Option<Vec<u8>>) + Send>;
/// Opens a page in the browser. Returns at once.
pub type OpenPage = Arc<dyn Fn(&str) + Send + Sync>;
type Wake = Arc<dyn Fn() + Send + Sync>;

/// Asks GitHub.
pub fn system() -> Fetch {
    Arc::new(|answered| {
        let address = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
        platform::fetch(&address, MAX_ANSWER, answered);
    })
}

/// A newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Such as “v0.21”.
    pub version: String,
    /// The address to open in the browser.
    pub page: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    /// Nobody has asked, or only the start of the app, which found nothing new.
    #[default]
    Nothing,
    Checking,
    Latest,
    Available(Release),
    Failed,
}

pub struct Updates {
    fetch: Fetch,
    wake: Wake,
    state: State,
    newer: Option<Release>,
    /// `newer` is an answer to the user.
    is_newer_asked: bool,
    /// The user wants to know the answer, whatever it is.
    is_asked: bool,
    answer: Option<Receiver<State>>,
}

impl Updates {
    /// `wake` is called, from another thread, when `poll` has something to take in.
    pub fn new(fetch: Fetch, wake: Wake) -> Self {
        Self {
            fetch,
            wake,
            state: State::Nothing,
            newer: None,
            is_newer_asked: false,
            is_asked: false,
            answer: None,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// The newer version that was found. It stays while another check runs, and if
    /// that fails.
    pub fn newer(&self) -> Option<&Release> {
        self.newer.as_ref()
    }

    /// For the start of the app: only a newer version is worth telling.
    pub fn check_quietly(&mut self) {
        self.ask(false);
    }

    /// For the user, who gets every answer.
    pub fn check(&mut self) {
        self.ask(true);
    }

    /// The user wants no more checks by the app itself. What only those have found,
    /// or are about to, is dropped.
    pub fn turn_off(&mut self) {
        if self.answer.is_some() && !self.is_asked {
            self.answer = None;
            self.state = State::Nothing;
        }
        if !self.is_newer_asked {
            self.newer = None;
            if matches!(self.state, State::Available(_)) {
                self.state = State::Nothing;
            }
        }
    }

    /// The user has seen the answer, and the next time it may no longer be true. A
    /// newer version stays.
    pub fn forget_answer(&mut self) {
        if matches!(self.state, State::Latest | State::Failed) {
            self.state = State::Nothing;
        }
    }

    /// Takes in the answer, if it is there.
    pub fn poll(&mut self) {
        let Some(answer) = &self.answer else {
            return;
        };
        let state = match answer.try_recv() {
            Ok(state) => state,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => State::Failed,
        };
        self.answer = None;
        match &state {
            State::Available(release) => {
                self.newer = Some(release.clone());
                self.is_newer_asked = self.is_asked;
            }
            State::Latest => self.newer = None,
            _ => {}
        }
        self.state = match state {
            State::Latest | State::Failed if !self.is_asked => State::Nothing,
            state => state,
        };
    }

    fn ask(&mut self, is_asked: bool) {
        if self.answer.is_some() {
            self.is_asked |= is_asked;
            return;
        }
        self.is_asked = is_asked;
        self.state = State::Checking;
        let (sender, receiver) = bounded(1);
        self.answer = Some(receiver);
        let wake = Arc::clone(&self.wake);
        (self.fetch)(Box::new(move |answer| {
            let _ = sender.send(read(answer.as_deref(), OWN_VERSION));
            wake();
        }));
    }
}

/// What GitHub says about a release, as far as it matters here.
#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// What `answer` means for the version `own`.
fn read(answer: Option<&[u8]>, own: &str) -> State {
    let answer = answer.and_then(|bytes| serde_json::from_slice::<Answer>(bytes).ok());
    let Some(answer) = answer else {
        return State::Failed;
    };
    let (Some(new), Some(own)) = (numbers(&answer.tag_name), numbers(own)) else {
        return State::Failed;
    };
    if answer.draft || answer.prerelease || without_zeros(&new) <= without_zeros(&own) {
        return State::Latest;
    }
    let new: Vec<_> = new.iter().map(u32::to_string).collect();
    State::Available(Release {
        version: format!("v{}", new.join(".")),
        page: page(answer.html_url),
    })
}

/// Those of a version such as “v0.21” or “0.21.0”.
fn numbers(version: &str) -> Option<Vec<u32>> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let number = |part: &str| {
        // `parse` would take a plus sign.
        let is_plain = part.bytes().all(|byte| byte.is_ascii_digit());
        is_plain.then(|| part.parse().ok())?
    };
    let numbers: Vec<_> = version.split('.').map(number).collect::<Option<_>>()?;
    (numbers.len() <= MAX_NUMBERS).then_some(numbers)
}

/// So that 0.20 is the same as 0.20.0.
fn without_zeros(mut numbers: &[u32]) -> &[u32] {
    while let [start @ .., 0] = numbers {
        numbers = start;
    }
    numbers
}

/// `address` if it is the page of one release, else the page of the latest.
fn page(address: Option<String>) -> String {
    let releases = format!("https://github.com/{REPOSITORY}/releases");
    let is_plain = |tag: &str| {
        let is_known = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
        !matches!(tag, "" | "." | "..") && tag.bytes().all(is_known)
    };
    address
        .filter(|address| {
            let rest = address.strip_prefix(&releases);
            let tag = rest.and_then(|rest| rest.strip_prefix("/tag/"));
            tag.is_some_and(is_plain)
        })
        .unwrap_or_else(|| format!("{releases}/latest"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const PAGE: &str = "https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/tag/v0.21";
    const ANY_PAGE: &str = "https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/latest";

    fn answer(tag: &str) -> Vec<u8> {
        format!(
            r#"{{"tag_name": "{tag}", "html_url": "{PAGE}", "draft": false,
            "prerelease": false, "body": "Été", "assets": []}}"#
        )
        .into_bytes()
    }

    fn available(version: &str) -> State {
        State::Available(Release {
            version: version.into(),
            page: PAGE.into(),
        })
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        for (own, tag, shown) in [
            ("0.9", "v0.10", "v0.10"),
            ("0.20.0", "v0.21", "v0.21"),
            ("0.20.0", "0.21", "v0.21"),
            ("0.20.0", "v0.20.1", "v0.20.1"),
            ("0.20", "v1", "v1"),
            ("0.20", "v1.0", "v1.0"),
            ("0.9", "v000.0010", "v0.10"),
        ] {
            let state = read(Some(&answer(tag)), own);
            assert_eq!(state, available(shown), "{own} and {tag}");
        }
        for (own, tag) in [
            ("0.10", "v0.9"),
            ("0.20.0", "v0.20"),
            ("0.20", "v0.20.0"),
            ("0.20.0", "0.20.0"),
            ("1", "v0.99.99"),
        ] {
            let state = read(Some(&answer(tag)), own);
            assert_eq!(state, State::Latest, "{own} and {tag}");
        }
    }

    #[test]
    fn a_tag_that_is_no_version_is_no_update() {
        for tag in [
            "",
            "v",
            "vv9",
            "latest",
            "v9-beta",
            "v9.",
            ".9",
            "9..1",
            "v+9",
            "-9",
            " v9",
            "v9 ",
            "v٩",
            "v99999999999999999999",
            "v9.1.1.1.1",
            "9,1",
        ] {
            let state = read(Some(&answer(tag)), "0.20.0");
            assert_eq!(state, State::Failed, "{tag:?}");
        }
    }

    #[test]
    fn an_answer_without_sense_fails() {
        assert_eq!(read(None, "0.20.0"), State::Failed);
        for text in [
            "",
            "\0",
            "<html>",
            "[]",
            "{}",
            r#"{"message": "Not Found", "status": "404"}"#,
            r#"{"tag_name": 21}"#,
            r#"{"tag_name": "v0.21", "html_url": "#,
        ] {
            let state = read(Some(text.as_bytes()), "0.20.0");
            assert_eq!(state, State::Failed, "{text}");
        }
    }

    #[test]
    fn drafts_and_early_versions_do_not_count() {
        for field in ["draft", "prerelease"] {
            let text = format!(r#"{{"tag_name": "v0.21", "{field}": true}}"#);
            assert_eq!(read(Some(text.as_bytes()), "0.20.0"), State::Latest);
        }
    }

    #[test]
    fn only_pages_of_the_releases_are_opened() {
        assert_eq!(page(Some(PAGE.into())), PAGE);
        assert_eq!(page(None), ANY_PAGE);
        let releases = "https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases";
        for other in [
            "",
            "https://example.com/",
            "http://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/tag/v0.21",
            "https://github.com/BenoitLefebvre/Other/releases/tag/v0.21",
            // Where the app was before.
            "https://github.com/BenoitLefebvre/BenPhotoCuller/releases/tag/v0.21",
            "https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/issues/1",
            "https://github.com.example.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/tag/v1",
            "https://github.com@example.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/tag/v1",
            "file:///Applications/Calculator.app",
            releases,
            &format!("{releases}/"),
            &format!("{releases}x/tag/v1"),
            &format!("{releases}/../../../other"),
            &format!("{releases}/./tag"),
            &format!("{releases}/%2e%2e/%2e%2e/other"),
            &format!("{releases}/..\\other"),
            &format!("{releases}/tag/v1?to=other"),
            &format!("{releases}/tag/v1#other"),
            &format!("{releases}/tag/v1\nother"),
            &format!("{releases}/tag/v1 --args"),
            &format!("{releases}//example.com"),
            &format!("{releases}/download/v0.21/app.dmg"),
            &format!("{releases}/tag"),
            &format!("{releases}/tag/"),
            &format!("{releases}/tag/.."),
            &format!("{releases}/tag/v0.21/"),
            &format!("{releases}/tag/v0.21/app.dmg"),
            &format!("{releases}/v0.21"),
        ] {
            assert_eq!(page(Some(other.into())), ANY_PAGE, "{other:?}");
        }
        let text = r#"{"tag_name": "v900", "html_url": "https://example.com/"}"#;
        let State::Available(release) = read(Some(text.as_bytes()), "0.20.0") else {
            panic!("it is newer");
        };
        assert_eq!(release.page, ANY_PAGE);
    }

    /// Answers when the test says so.
    struct Site {
        waiting: Arc<Mutex<Vec<Answered>>>,
        wakes: Arc<AtomicUsize>,
        updates: Updates,
    }

    impl Site {
        fn new() -> Self {
            let waiting = Arc::<Mutex<Vec<Answered>>>::default();
            let wakes = Arc::<AtomicUsize>::default();
            let (asked, woken) = (Arc::clone(&waiting), Arc::clone(&wakes));
            let fetch: Fetch = Arc::new(move |answered| asked.lock().unwrap().push(answered));
            let wake = Arc::new(move || {
                woken.fetch_add(1, Ordering::SeqCst);
            });
            Self {
                waiting,
                wakes,
                updates: Updates::new(fetch, wake),
            }
        }

        fn requests(&self) -> usize {
            self.waiting.lock().unwrap().len()
        }

        /// From another thread, as the system does.
        fn answer(&mut self, answer: Option<Vec<u8>>) {
            let answered = self.waiting.lock().unwrap().remove(0);
            std::thread::spawn(move || answered(answer)).join().unwrap();
            self.updates.poll();
        }
    }

    #[test]
    fn the_start_tells_only_of_a_newer_version() {
        let mut site = Site::new();
        assert_eq!(*site.updates.state(), State::Nothing);
        for other in [None, Some(answer("v0.0.1")), Some(b"?".to_vec())] {
            site.updates.check_quietly();
            assert_eq!(*site.updates.state(), State::Checking);
            site.updates.poll();
            assert_eq!(*site.updates.state(), State::Checking);
            site.answer(other);
            assert_eq!(*site.updates.state(), State::Nothing);
            assert_eq!(site.updates.newer(), None);
        }
        assert_eq!(site.wakes.load(Ordering::SeqCst), 3);
        site.updates.check_quietly();
        site.answer(Some(answer("v900")));
        assert_eq!(*site.updates.state(), available("v900"));
        assert_eq!(site.updates.newer().unwrap().version, "v900");
    }

    #[test]
    fn the_user_gets_every_answer() {
        let mut site = Site::new();
        for (answer, state) in [
            (None, State::Failed),
            (Some(answer("v0.0.1")), State::Latest),
            (Some(answer("v900")), available("v900")),
        ] {
            site.updates.check();
            assert_eq!(*site.updates.state(), State::Checking);
            site.answer(answer);
            assert_eq!(*site.updates.state(), state);
        }
    }

    #[test]
    fn one_request_runs_at_a_time() {
        let mut site = Site::new();
        site.updates.check_quietly();
        site.updates.check();
        site.updates.check();
        assert_eq!(site.requests(), 1);
        site.answer(None);
        assert_eq!(*site.updates.state(), State::Failed, "the user asked too");
        site.updates.check();
        site.updates.check_quietly();
        site.answer(None);
        assert_eq!(*site.updates.state(), State::Failed);
    }

    #[test]
    fn a_found_version_stays_until_an_answer_says_otherwise() {
        let mut site = Site::new();
        site.updates.check_quietly();
        site.answer(Some(answer("v900")));
        site.updates.check();
        assert!(site.updates.newer().is_some());
        site.answer(None);
        assert_eq!(*site.updates.state(), State::Failed);
        assert!(site.updates.newer().is_some());
        site.updates.check();
        site.answer(Some(answer("v0.0.1")));
        assert_eq!(site.updates.newer(), None);
    }

    #[test]
    fn turned_off_what_the_start_found_goes_and_what_the_user_asked_for_stays() {
        let newer = || Some(answer("v900"));
        // Found already.
        let mut site = Site::new();
        site.updates.check_quietly();
        site.answer(newer());
        site.updates.turn_off();
        assert_eq!(site.updates.newer(), None);
        assert_eq!(*site.updates.state(), State::Nothing);
        // Asked for after that.
        site.updates.check();
        site.answer(newer());
        assert_eq!(site.updates.newer().unwrap().version, "v900");
        site.updates.turn_off();
        assert_eq!(site.updates.newer().unwrap().version, "v900");
        assert_eq!(*site.updates.state(), available("v900"));

        // Still on its way.
        let mut site = Site::new();
        site.updates.check_quietly();
        site.updates.turn_off();
        assert_eq!(*site.updates.state(), State::Nothing);
        site.answer(newer());
        assert_eq!(site.updates.newer(), None);
        assert_eq!(*site.updates.state(), State::Nothing);

        // And the user has asked as well meanwhile, or asks then.
        let mut site = Site::new();
        site.updates.check_quietly();
        site.updates.check();
        site.updates.turn_off();
        assert_eq!(*site.updates.state(), State::Checking);
        site.answer(newer());
        assert!(site.updates.newer().is_some());
        let mut site = Site::new();
        site.updates.check_quietly();
        site.updates.turn_off();
        site.updates.check();
        site.answer(newer());
        assert_eq!(site.updates.newer(), None, "that was the first request");
        site.answer(newer());
        assert!(site.updates.newer().is_some());
    }

    #[test]
    fn an_old_answer_is_forgotten_but_not_a_newer_version() {
        let mut site = Site::new();
        for (answer, after) in [
            (None, State::Nothing),
            (Some(answer("v0.0.1")), State::Nothing),
            (Some(answer("v900")), available("v900")),
        ] {
            site.updates.check();
            site.updates.forget_answer();
            assert_eq!(*site.updates.state(), State::Checking);
            site.answer(answer);
            site.updates.forget_answer();
            assert_eq!(*site.updates.state(), after);
        }
    }

    #[test]
    fn a_request_that_is_dropped_has_failed() {
        let mut site = Site::new();
        site.updates.check();
        site.waiting.lock().unwrap().clear();
        site.updates.poll();
        assert_eq!(*site.updates.state(), State::Failed);
    }
}
