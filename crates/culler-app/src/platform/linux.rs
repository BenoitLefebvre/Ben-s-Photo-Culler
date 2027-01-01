//! Linux, with a desktop that follows the agreements of freedesktop.org.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use chrono::Local;

use super::desktop::{NEVER_SHOWN, NO_CHOOSER, file_name, is_gone, is_page, note, problem_of};
use super::file::{home_trash, is_not_offered, rename_unless_taken};
use super::{App, Folders};
use crate::files::NO_TRASH;
use crate::tree::{Chosen, Root};
use crate::unsaved::{Answer, Question};

/// Where the apps of the system describe themselves.
const APPS: &str = "/usr/share/applications";

/// `None` if the home folder is not known.
pub fn folders() -> Option<Folders> {
    let home = std::env::home_dir()?;
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let config = config.filter(|config| config.is_absolute());
    let config = config.unwrap_or_else(|| home.join(".config"));
    let named = fs::read_to_string(config.join("user-dirs.dirs")).ok();
    let pictures = named.and_then(|named| pictures_in(&named, &home));
    Some(Folders {
        pictures: pictures.unwrap_or_else(|| home.join("Pictures")),
        config,
        home,
    })
}

/// Where the desktop keeps pictures, as its list of folders says: in another
/// language the folder has another name.
fn pictures_in(named: &str, home: &Path) -> Option<PathBuf> {
    let lines = named.lines().map(str::trim);
    let mut values = lines.filter_map(|line| line.strip_prefix("XDG_PICTURES_DIR="));
    let value = values.next_back()?.trim().trim_matches('"');
    let folder = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    // The desktop writes the home folder itself for "none".
    (folder.is_absolute() && folder != home).then_some(folder)
}

/// Linux has no message of its own that shows without a window, so a program
/// for such messages is asked, if the desktop has one. Without one nobody is
/// asked: what could be neither saved nor noted is then lost without a word
/// at the end, though each refusal was told when it happened.
pub fn ask_at_end(question: &Question) -> Answer {
    ask_with(None, question)
}

/// The same with the programs of `folder` instead of those of the system.
fn ask_with(folder: Option<&Path>, question: &Question) -> Answer {
    let text = format!("{}\n\nTry again? “No” quits without saving.", question.text);
    let title = question.title.as_str();
    let ways: [(&str, Vec<&str>); 2] = [
        (
            "zenity",
            vec![
                "--question",
                "--no-markup",
                "--title",
                title,
                "--text",
                &text,
            ],
        ),
        ("kdialog", vec!["--title", title, "--warningyesno", &text]),
    ];
    for (program, arguments) in ways {
        let program = folder.map_or(PathBuf::from(program), |folder| folder.join(program));
        // Both end with 0 for yes and with 1 for no.
        match quiet(Command::new(program).args(arguments)).status() {
            Ok(answer) if answer.code() == Some(0) => return Answer::TryAgain,
            Ok(answer) if answer.code() == Some(1) => return Answer::Quit,
            // It is not there, or could not show its window.
            _ => {}
        }
    }
    Answer::Nothing
}

/// The startup disk and the drives that the desktop has attached for the user.
pub fn volumes() -> Vec<Root> {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut roots = vec![Root {
        path: "/".into(),
        name: "Computer".to_owned(),
    }];
    let places = mounts.lines().filter_map(|line| line.split(' ').nth(4));
    for path in places.map(unescaped).collect::<BTreeSet<_>>() {
        let is_drive = crate::tree::drive_of(&path) == path && path != Path::new("/");
        if is_drive && path.is_dir() {
            roots.push(Root {
                name: file_name(&path),
                path,
            });
        }
    }
    roots
}

/// The kernel writes a space, a tab, a new line and a backslash as `\` and
/// three digits.
fn unescaped(path: &str) -> PathBuf {
    let bytes = path.as_bytes();
    let (mut plain, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        let digits = bytes
            .get(at + 1..at + 4)
            .and_then(|d| str::from_utf8(d).ok());
        let code = digits.and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match (bytes[at], code) {
            (b'\\', Some(code)) => {
                plain.push(code);
                at += 4;
            }
            (byte, _) => {
                plain.push(byte);
                at += 1;
            }
        }
    }
    PathBuf::from(OsStr::from_bytes(&plain))
}

/// Whether `folder` is hidden.
pub fn is_left_out(folder: &Path) -> bool {
    let name = folder.file_name().unwrap_or_default();
    name.as_bytes().starts_with(b".")
}

/// Whether `folder` is no link, and on the same drive as the folder it is in.
/// Reads the disk.
pub fn is_plain_folder(folder: &Path) -> bool {
    let place = folder.parent().and_then(|place| fs::metadata(place).ok());
    let found = fs::symlink_metadata(folder).ok();
    found
        .zip(place)
        .is_some_and(|(found, place)| found.is_dir() && found.dev() == place.dev())
}

/// Lets the user choose an app by the file that describes it to the desktop.
/// Returns at once.
pub fn choose_app(chosen: Chosen) {
    let dialog = rfd::FileDialog::new()
        .set_title("Choose the app to open the photos in.")
        .add_filter("Apps", &["desktop"])
        .set_directory(APPS);
    thread::spawn(move || {
        let start = std::time::Instant::now();
        let app = dialog.pick_file();
        if app.is_none() && start.elapsed() < NEVER_SHOWN {
            note(NO_CHOOSER);
        }
        chosen(app);
    });
}

/// Opens a page in the browser of the user. Returns at once.
pub fn open_page(address: &str) {
    if is_page(address) {
        let _ = quiet(Command::new("xdg-open").arg(address)).spawn();
    }
}

fn quiet(command: &mut Command) -> &mut Command {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Shows `files` selected in the file manager, or at least their folder. Those
/// that are gone are left out. If `may_ask` says no at the last moment, nothing
/// happens. Not for the window's thread.
pub fn show_in_finder(files: &[PathBuf], may_ask: &dyn Fn() -> bool) {
    let files: Vec<_> = files.iter().filter(|file| !is_gone(file)).collect();
    let Some(first) = files.first() else {
        return;
    };
    if !may_ask() {
        return;
    }
    let addresses: Vec<String> = files.iter().map(|file| address(file)).collect();
    let asked = quiet(Command::new("dbus-send").args([
        "--session",
        "--print-reply",
        "--dest=org.freedesktop.FileManager1",
        "--type=method_call",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
        &format!("array:string:{}", addresses.join(",")),
        "string:",
    ]))
    .status();
    // No file manager that can select: then its folder at least.
    if !asked.is_ok_and(|status| status.success())
        && let Some(folder) = first.parent()
    {
        let _ = quiet(Command::new("xdg-open").arg(folder)).spawn();
    }
}

/// The path as an address, with everything written as a number that could
/// stand for something else there, a comma too.
fn address(file: &Path) -> String {
    let mut address = "file://".to_owned();
    for byte in file.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                address.push(*byte as char);
            }
            other => address.push_str(&format!("%{other:02X}")),
        }
    }
    address
}

/// The apps that say of themselves that they open images, by name. Linux knows
/// the kinds of files by lists that need not know those of cameras, so the
/// kinds of `files` are not asked for. None if a file is gone. Not for the
/// window's thread, as this reads the disk.
pub fn apps_for(files: &[PathBuf]) -> Vec<App> {
    if files.iter().any(|file| is_gone(file)) {
        return Vec::new();
    }
    let mut folders = vec![PathBuf::from(APPS)];
    let own = std::env::home_dir().map(|home| home.join(".local/share/applications"));
    folders.extend(own);
    let mut apps = Vec::new();
    for folder in folders {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let app = fs::read_to_string(&path).ok().and_then(|text| {
                let entry = Described::read(&text)?;
                let is_shown = entry.opens_images && !entry.is_hidden && entry.command.is_some();
                is_shown.then_some(entry.name)
            });
            if let Some(name) = app {
                apps.push(App { path, name });
            }
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name);
    apps
}

/// What an app says about itself in its `.desktop` file.
#[derive(Debug, PartialEq)]
struct Described {
    name: String,
    command: Option<String>,
    opens_images: bool,
    is_hidden: bool,
}

impl Described {
    fn read(text: &str) -> Option<Self> {
        let mut lines = text
            .lines()
            .skip_while(|line| line.trim() != "[Desktop Entry]");
        lines.next()?;
        let lines = lines.take_while(|line| !line.starts_with('['));
        let (mut name, mut command, mut kinds) = (None, None, "");
        let mut is_hidden = false;
        for line in lines {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "Name" => name = Some(value.to_owned()),
                "Exec" => command = Some(value.to_owned()),
                "MimeType" => kinds = value,
                "NoDisplay" | "Hidden" | "Terminal" => is_hidden |= value == "true",
                _ => {}
            }
        }
        Some(Self {
            name: name?,
            command,
            opens_images: kinds.split(';').any(|kind| kind.starts_with("image/")),
            is_hidden,
        })
    }

    /// The program and what it is started with, for `files`. `None` if the
    /// line is not as the desktops agreed.
    fn started_with(&self, files: &[PathBuf]) -> Option<Vec<std::ffi::OsString>> {
        let mut words = words(self.command.as_deref()?)?;
        let has_place = words.iter().any(|word| is_place(word));
        if !has_place {
            words.push("%F".to_owned());
        }
        let mut all = Vec::new();
        for word in words {
            match word.as_str() {
                "%F" | "%f" => all.extend(files.iter().map(|file| file.clone().into_os_string())),
                "%U" | "%u" => all.extend(files.iter().map(|file| address(file).into())),
                "%c" => all.push(self.name.clone().into()),
                // What is left of older agreements, and the icon.
                "%i" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
                other => all.push(other.replace("%%", "%").into()),
            }
        }
        Some(all).filter(|all| !all.is_empty())
    }
}

fn is_place(word: &str) -> bool {
    ["%F", "%f", "%U", "%u"].contains(&word)
}

/// The words of a command: apart at spaces, unless in double quotes, where a
/// backslash takes the next character as it is.
fn words(command: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut is_quoted, mut is_begun) =
        (Vec::new(), String::new(), false, false);
    let mut characters = command.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                is_quoted = !is_quoted;
                is_begun = true;
            }
            '\\' if is_quoted => word.push(characters.next()?),
            ' ' if !is_quoted => {
                if is_begun {
                    words.push(std::mem::take(&mut word));
                }
                is_begun = false;
            }
            other => {
                word.push(other);
                is_begun = true;
            }
        }
    }
    if is_begun {
        words.push(word);
    }
    (!is_quoted).then_some(words)
}

/// Opens all of `files` in `app`, which is the file that describes it, as one
/// request. Returns once the app was started. If `may_ask` says no at the last
/// moment, nothing happens, also to `done`. `done` gets what went wrong, if
/// anything did. Not for the window's thread, as this reads the disk.
pub fn open_in(
    app: &Path,
    files: &[PathBuf],
    may_ask: &dyn Fn() -> bool,
    done: Box<dyn Fn(Option<String>) + Send>,
) {
    let mut all = std::iter::once(app).chain(files.iter().map(PathBuf::as_path));
    if let Some(problem) = all.find_map(problem_of) {
        return done(Some(problem));
    }
    if files.is_empty() {
        return done(None);
    }
    let described = fs::read_to_string(app).ok();
    let described = described.and_then(|text| Described::read(&text));
    let Some(command) = described.and_then(|app| app.started_with(files)) else {
        return done(Some(format!(
            "“{}” does not say how it is started.",
            file_name(app)
        )));
    };
    if !may_ask() {
        return;
    }
    let started = quiet(Command::new(&command[0]).args(&command[1..])).spawn();
    done(started.err().map(|error| {
        let program = Path::new(&command[0]);
        format!("“{}” did not start: {error}.", file_name(program))
    }));
}

/// Puts `file` in the Trash of its drive, as the desktops agreed on, and
/// returns where it is there. If that is not possible, it stays where it is: it
/// is never deleted instead, and never copied to another drive. A link goes
/// itself, not what it leads to. Not for the window's thread.
///
/// The Trash of the user takes what is on the drive of the home folder. Another
/// drive has its own, which is made if the drive lets the user.
pub fn trash(file: &Path) -> Result<PathBuf, String> {
    let file = where_it_is(file).map_err(|error| failed(file, error))?;
    let found = fs::symlink_metadata(&file).map_err(|error| failed(&file, error))?;
    let (trash, top) = trash_of(&file, found.dev()).ok_or_else(|| NO_TRASH.to_owned())?;
    put_in(&file, &trash, top.as_deref())
}

/// The path of `file` through no link but itself, if it is one. A folder that
/// is a link to another drive would otherwise count as the top of that drive,
/// and get a Trash that no file manager looks in.
fn where_it_is(file: &Path) -> std::io::Result<PathBuf> {
    let file = std::path::absolute(file)?;
    match (file.parent(), file.file_name()) {
        (Some(folder), Some(name)) => Ok(fs::canonicalize(folder)?.join(name)),
        _ => Ok(file),
    }
}

fn failed(file: &Path, error: std::io::Error) -> String {
    let name = file_name(file);
    match error.kind() {
        ErrorKind::ReadOnlyFilesystem => {
            format!("“{name}” stays where it is, because its drive is read-only.")
        }
        _ => format!("“{name}” could not be moved to the Trash: {error}."),
    }
}

/// Puts `file` in the Trash at `trash`, which is ready. `top` is the top folder
/// of the drive if the Trash is its own.
fn put_in(file: &Path, trash: &Path, top: Option<&Path>) -> Result<PathBuf, String> {
    let name = file_name(file);
    let (files, notes) = (trash.join("files"), trash.join("info"));
    // As the agreement wants it: from the top of the drive.
    let known = top.and_then(|top| file.strip_prefix(top).ok());
    let note = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        &address(known.unwrap_or(file))["file://".len()..],
        Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    let names = std::iter::once(name.clone()).chain((2..1000).map(|n| numbered(&name, n)));
    for name in names {
        // The note claims the name: it is made only if there is none.
        let noted = notes.join(format!("{name}.trashinfo"));
        let mut written = match File::create_new(&noted) {
            Ok(written) => written,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(failed(file, error)),
        };
        let place = files.join(&name);
        let moved = written
            .write_all(note.as_bytes())
            .and_then(|()| written.sync_all())
            .and_then(|()| put(file, &place));
        match moved {
            Ok(()) => return Ok(place),
            Err(error) => {
                let _ = fs::remove_file(&noted);
                if error.kind() != ErrorKind::AlreadyExists {
                    return Err(failed(file, error));
                }
            }
        }
    }
    Err(format!("The Trash has too many files called “{name}”."))
}

/// Moves without overwriting. On a drive that cannot do this in one step, the
/// note made before stands for the name, and the place is looked at first.
fn put(file: &Path, place: &Path) -> std::io::Result<()> {
    match rename_unless_taken(file, place) {
        Err(error) if is_not_offered(&error) => match fs::symlink_metadata(place) {
            Ok(_) => Err(ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => fs::rename(file, place),
            Err(error) => Err(error),
        },
        result => result,
    }
}

/// `name` with a number before its ending.
fn numbered(name: &str, number: usize) -> String {
    match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => format!("{stem} {number}.{ending}"),
        _ => format!("{name} {number}"),
    }
}

/// The Trash for a file on `drive`, ready to take files, and the top folder of
/// the drive if the Trash is its own.
fn trash_of(file: &Path, drive: u64) -> Option<(PathBuf, Option<PathBuf>)> {
    let ready = |trash: PathBuf| {
        let mut maker = fs::DirBuilder::new();
        maker.recursive(true).mode(0o700);
        let parts = [trash.join("files"), trash.join("info")];
        let is_ready = parts.iter().all(|part| {
            maker.create(part).is_ok()
                && fs::symlink_metadata(part).is_ok_and(|found| found.is_dir())
        });
        is_ready.then_some(trash)
    };
    let on_drive = |path: &Path| fs::metadata(path).is_ok_and(|found| found.dev() == drive);
    if let Some(home) = home_trash() {
        let mut above = home.ancestors();
        // The Trash itself may not be there yet.
        if above.find(|folder| folder.exists()).is_some_and(on_drive) {
            return ready(home).map(|trash| (trash, None));
        }
    }
    let above = file.ancestors().skip(1);
    let top = above
        .take_while(|folder| on_drive(folder))
        .last()?
        .to_owned();
    let user = rustix::process::getuid().as_raw();
    // One folder for all users, which the administrator has made: only if
    // nobody but its owner can take the files of another out of it.
    let shared = top.join(".Trash");
    let is_safe = fs::symlink_metadata(&shared)
        .is_ok_and(|found| found.is_dir() && found.mode() & 0o1000 != 0);
    let own = is_safe
        .then(|| ready(shared.join(user.to_string())))
        .flatten();
    let own = own.or_else(|| ready(top.join(format!(".Trash-{user}"))));
    own.map(|trash| (trash, Some(top)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_places_of_drives_are_read_as_the_kernel_writes_them() {
        assert_eq!(
            unescaped(r"/media/a/My\040Drive"),
            Path::new("/media/a/My Drive")
        );
        assert_eq!(unescaped(r"/mnt/a\134b"), Path::new(r"/mnt/a\b"));
        assert_eq!(unescaped(r"/mnt/a\04"), Path::new(r"/mnt/a\04"));
    }

    #[test]
    fn pictures_are_where_the_desktop_says() {
        let home = Path::new("/home/a");
        let named = "# made by the desktop\nXDG_MUSIC_DIR=\"$HOME/Musique\"\n\
                     XDG_PICTURES_DIR=\"$HOME/Images\"\n";
        assert_eq!(pictures_in(named, home), Some(home.join("Images")));
        let elsewhere = "XDG_PICTURES_DIR=\"/data/Bilder\"\n";
        assert_eq!(pictures_in(elsewhere, home), Some("/data/Bilder".into()));
        for none in [
            "",
            "XDG_PICTURES_DIR=\"$HOME/\"\n",
            "XDG_PICTURES_DIR=\"a\"\n",
        ] {
            assert_eq!(pictures_in(none, home), None, "{none}");
        }
    }

    /// With programs that are made up: the desktop of a test has none, and no
    /// screen for them.
    #[test]
    fn the_question_at_the_end_is_asked_by_a_program_of_the_desktop() {
        use std::os::unix::fs::PermissionsExt;
        let question = Question {
            title: "Not saved".to_owned(),
            text: "“a.cr3”: 4 stars".to_owned(),
        };
        let folder = tempfile::tempdir().unwrap();
        // None is there.
        assert_eq!(ask_with(Some(folder.path()), &question), Answer::Nothing);
        let asked = folder.path().join("asked");
        let program = |name: &str, answer: u8| {
            let path = folder.path().join(name);
            let text = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\nexit {answer}\n",
                asked.display()
            );
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        program("kdialog", 1);
        assert_eq!(ask_with(Some(folder.path()), &question), Answer::Quit);
        let said = fs::read_to_string(&asked).unwrap();
        assert!(
            said.contains("Not saved\n") && said.contains("“a.cr3”: 4 stars"),
            "{said}"
        );
        // The first one that can show its window answers.
        program("zenity", 0);
        assert_eq!(ask_with(Some(folder.path()), &question), Answer::TryAgain);
        program("zenity", 5);
        assert_eq!(ask_with(Some(folder.path()), &question), Answer::Quit);
    }

    #[test]
    fn an_address_has_nothing_that_stands_for_something_else() {
        assert_eq!(
            address(Path::new("/a b/é,c.cr3")),
            "file:///a%20b/%C3%A9%2Cc.cr3"
        );
    }

    #[test]
    fn an_app_is_started_as_its_file_says() {
        let text = "[Desktop Entry]\nName=Viewer\nExec=\"/opt/my viewer/run\" --new %U\n\
                    MimeType=image/jpeg;image/png;\n[Desktop Action x]\nExec=other\n";
        let app = Described::read(text).unwrap();
        assert!(app.opens_images && !app.is_hidden);
        let files = [PathBuf::from("/p/a b.cr3"), PathBuf::from("/p/c.cr3")];
        assert_eq!(
            app.started_with(&files).unwrap(),
            [
                "/opt/my viewer/run",
                "--new",
                "file:///p/a%20b.cr3",
                "file:///p/c.cr3"
            ]
        );
        let plain = Described::read("[Desktop Entry]\nName=V\nExec=v --x=%%\n").unwrap();
        assert_eq!(
            plain.started_with(&files).unwrap(),
            ["v", "--x=%", "/p/a b.cr3", "/p/c.cr3"]
        );
        let open = Described::read("[Desktop Entry]\nName=V\nExec=v \"a\n").unwrap();
        assert_eq!(open.started_with(&files), None);
        assert_eq!(Described::read("Name=V\nExec=v\n"), None);
    }

    /// In a folder of its own, so that the Trash of the user stays out of the
    /// test.
    #[test]
    fn a_file_goes_to_the_trash_with_a_note_and_never_over_another() {
        let home = tempfile::tempdir().unwrap();
        let trash = home.path().join("Trash");
        let shoot = home.path().join("shoot");
        for folder in [&shoot, &trash.join("files"), &trash.join("info")] {
            fs::create_dir_all(folder).unwrap();
        }
        // A file that another program put there without a note.
        fs::write(trash.join("files/a b 2.cr3"), "other").unwrap();
        let mut places = Vec::new();
        for content in ["one", "two"] {
            let file = shoot.join("a b.cr3");
            fs::write(&file, content).unwrap();
            let place = put_in(&file, &trash, Some(home.path())).unwrap();
            assert!(!file.exists());
            assert_eq!(fs::read_to_string(&place).unwrap(), content);
            places.push(place);
        }
        assert_eq!(places[0], trash.join("files/a b.cr3"));
        assert_eq!(places[1], trash.join("files/a b 3.cr3"));
        assert_eq!(
            fs::read_to_string(trash.join("files/a b 2.cr3")).unwrap(),
            "other"
        );
        assert!(!trash.join("info/a b 2.cr3.trashinfo").exists());
        let note = fs::read_to_string(trash.join("info/a b 3.cr3.trashinfo")).unwrap();
        assert!(
            note.starts_with("[Trash Info]\nPath=shoot/a%20b.cr3\nDeletionDate=20"),
            "{note}"
        );
    }

    #[test]
    fn a_link_goes_to_the_trash_itself() {
        let home = tempfile::tempdir().unwrap();
        let trash = home.path().join("Trash");
        for part in ["files", "info"] {
            fs::create_dir_all(trash.join(part)).unwrap();
        }
        let (photo, link) = (home.path().join("a.cr3"), home.path().join("l.cr3"));
        fs::write(&photo, "photo").unwrap();
        std::os::unix::fs::symlink(&photo, &link).unwrap();
        let place = put_in(&link, &trash, None).unwrap();
        assert!(fs::symlink_metadata(&place).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&photo).unwrap(), "photo");
    }

    /// The drive is the memory that Linux offers as one, and the Trash is made
    /// at its top, where a file manager looks. What the test puts there, it
    /// takes away again.
    #[test]
    fn a_file_in_a_linked_folder_goes_to_the_trash_of_its_drive() {
        let top = Path::new("/dev/shm");
        let device = |path: &Path| fs::metadata(path).map(|found| found.dev());
        let drive = tempfile::tempdir_in(top);
        let here = tempfile::tempdir().unwrap();
        let (Ok(drive), Ok(of_top)) = (drive, device(top)) else {
            assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "no drive");
            return;
        };
        if of_top == device(here.path()).unwrap() || of_top == device(Path::new("/dev")).unwrap() {
            assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "one drive");
            return;
        }
        let shoot = drive.path().join("shoot");
        fs::create_dir(&shoot).unwrap();
        fs::write(shoot.join("a.cr3"), "photo").unwrap();
        std::os::unix::fs::symlink(&shoot, shoot.join("l.cr3")).unwrap();
        let link = here.path().join("Shoot");
        std::os::unix::fs::symlink(&shoot, &link).unwrap();

        let user = rustix::process::getuid().as_raw();
        let bin = top.join(format!(".Trash-{user}"));
        let was_there = bin.exists();
        let in_drive = drive.path().strip_prefix(top).unwrap().to_str().unwrap();
        for (name, content) in [("a.cr3", Some("photo")), ("l.cr3", None)] {
            let place = trash(&link.join(name)).unwrap();
            let note = place.file_name().unwrap().to_str().unwrap();
            let note = bin.join(format!("info/{note}.trashinfo"));
            let text = fs::read_to_string(&note).unwrap();
            let found = fs::symlink_metadata(&place).unwrap();
            let content_there = fs::read_to_string(&place).ok();
            fs::remove_file(&place).unwrap();
            fs::remove_file(&note).unwrap();
            assert!(place.starts_with(bin.join("files")), "{place:?}");
            assert!(!shoot.join(name).exists());
            // A link in the folder goes itself.
            assert_eq!(found.is_symlink(), content.is_none());
            if content.is_some() {
                assert_eq!(content_there.as_deref(), content);
            }
            let path = format!("Path={in_drive}/shoot/{name}\n");
            assert!(text.contains(&path), "{text}");
        }
        assert!(!shoot.join(format!(".Trash-{user}")).exists());
        if !was_there {
            for part in ["files", "info", ""] {
                let _ = fs::remove_dir(bin.join(part));
            }
        }
    }
}
