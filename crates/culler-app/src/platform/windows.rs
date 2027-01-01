//! Windows 10 and later.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use windows::Win32::Foundation::{E_ABORT, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNameW,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ASSOC_FILTER_RECOMMENDED, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOLDERID_Pictures, FOLDERID_RoamingAppData,
    FileOperation, IAssocHandler, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, ILCreateFromPathW, ILFindLastID, ILFree, IShellItem,
    KF_FLAG_DEFAULT, SHAssocEnumHandlers, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SHOpenFolderAndSelectItems, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW, SW_SHOWNORMAL,
};
use windows::core::{GUID, HRESULT, PCWSTR, PWSTR, Ref, implement, w};

use super::desktop::{file_name, is_gone, is_page, problem_of};
use super::file::wide;
use super::{App, Folders};
use crate::files::{NO_TRASH, NotTrashed};
use crate::tree::{Chosen, Root};
use crate::unsaved::{Answer, Question};

/// What Windows says of a drive that is built in or attached like one. Only
/// these have a Recycle Bin: a memory card, a stick and a drive of the network
/// have none.
const FIXED: u32 = 3;
/// The item is to go to the Recycle Bin, not to be deleted for good.
const RECYCLE: u32 = 0x80;
/// Does not open a window of the console for a program that has none.
const NO_CONSOLE: u32 = 0x0800_0000;

/// Lets this thread use the parts of Windows that the shell is made of, until
/// it is dropped.
struct Shell {
    is_own: bool,
}

impl Shell {
    fn new() -> Self {
        // SAFETY: undone on this thread when dropped, if it was done here.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self {
            is_own: result != RPC_E_CHANGED_MODE && result.is_ok(),
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if self.is_own {
            // SAFETY: answers the call in `new`, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The text that Windows has put at `text`, which is freed.
fn taken(text: PWSTR) -> OsString {
    // SAFETY: Windows gave a string that ends with a zero, to be freed by the
    // one who asked.
    unsafe {
        let taken = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.as_ptr().cast()));
        taken
    }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the id is one of the system.
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    Some(taken(path).into())
}

/// `None` if the home folder is not known.
pub fn folders() -> Option<Folders> {
    let home = std::env::home_dir()?;
    Some(Folders {
        pictures: known_folder(&FOLDERID_Pictures).unwrap_or_else(|| home.join("Pictures")),
        config: known_folder(&FOLDERID_RoamingAppData)
            .unwrap_or_else(|| home.join(r"AppData\Roaming")),
        home,
    })
}

/// A message of the system itself, for when the app has no window any more.
/// Only when the window was closed: at a logout Windows ends the app without
/// telling it, so nobody is asked then, and the list of what could not be
/// saved is not written.
pub fn ask_at_end(question: &Question) -> Answer {
    let text = format!("{}\n\nTry again? “No” quits without saving.", question.text);
    let (text, title) = (zero_ended(&text), zero_ended(&question.title));
    // SAFETY: both strings end with a zero and live until it returns.
    let answer = unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    match answer {
        IDYES => Answer::TryAgain,
        answer if answer.0 == 0 => Answer::Nothing,
        _ => Answer::Quit,
    }
}

fn zero_ended(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .filter(|unit| *unit != 0)
        .chain([0])
        .collect()
}

/// The drives that have a letter. Not for the window's thread: a drive of the
/// network may have to answer first.
pub fn volumes() -> Vec<Root> {
    let mut before = Default::default();
    // SAFETY: the place for the old mode can be written to. Without this,
    // Windows asks for a disk in a window of its own when a drive is empty.
    let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut before)) };
    // SAFETY: no arguments.
    let letters = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();
    for letter in (b'A'..=b'Z').filter(|letter| letters & (1 << (letter - b'A')) != 0) {
        let letter = letter as char;
        let path = format!(r"{letter}:\");
        let root = zero_ended(&path);
        let mut label = [0; 64];
        // SAFETY: the string ends with a zero, and the buffer is as long as
        // Windows is told.
        let is_there = unsafe {
            GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                Some(&mut label),
                None,
                None,
                None,
                None,
            )
        };
        if is_there.is_err() {
            continue;
        }
        let length = label.iter().position(|unit| *unit == 0).unwrap_or(0);
        let label = String::from_utf16_lossy(&label[..length]);
        let label = if label.is_empty() { "Drive" } else { &label };
        roots.push(Root {
            name: format!("{label} ({letter}:)"),
            path: path.into(),
        });
    }
    // SAFETY: sets back what was found above.
    let _ = unsafe { SetThreadErrorMode(before, None) };
    roots
}

/// Whether File Explorer does not show `folder` unless it is asked to: it is
/// marked as hidden, or as a part of the system.
pub fn is_left_out(folder: &Path) -> bool {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    std::fs::symlink_metadata(folder)
        .is_ok_and(|found| found.file_attributes() & (HIDDEN | SYSTEM) != 0)
}

/// Only asked about places where macOS attaches drives.
pub fn is_plain_folder(_: &Path) -> bool {
    false
}

/// Lets the user choose a program. Returns at once.
pub fn choose_app(chosen: Chosen) {
    let mut dialog = rfd::FileDialog::new()
        .set_title("Choose the app to open the photos in.")
        .add_filter("Apps", &["exe"]);
    if let Some(programs) = std::env::var_os("ProgramFiles") {
        dialog = dialog.set_directory(programs);
    }
    thread::spawn(move || chosen(dialog.pick_file()));
}

/// Opens a page in the browser of the user. Returns at once.
pub fn open_page(address: &str) {
    if !is_page(address) {
        return;
    }
    let address = zero_ended(address);
    thread::spawn(move || {
        let _shell = Shell::new();
        // SAFETY: the strings end with a zero and live until it returns.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(address.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    });
}

/// An item as the shell names it, freed when dropped.
struct Item(*mut ITEMIDLIST);

impl Item {
    fn of(path: &Path) -> Option<Self> {
        // Not with the prefix for long paths, which the shell does not take.
        let path = std::path::absolute(path).ok()?;
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the string ends with a zero.
        let item = unsafe { ILCreateFromPathW(PCWSTR(path.as_ptr())) };
        (!item.is_null()).then_some(Self(item))
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: made by `ILCreateFromPathW`, and not used after this.
        unsafe { ILFree(Some(self.0)) };
    }
}

/// Shows `files` selected in File Explorer, one window for each folder. Those
/// that are gone are left out. If `may_ask` says no at the last moment, nothing
/// happens. Not for the window's thread, as this reads the disk.
pub fn show_in_finder(files: &[PathBuf], may_ask: &dyn Fn() -> bool) {
    let files: Vec<&PathBuf> = files.iter().filter(|file| !is_gone(file)).collect();
    if files.is_empty() || !may_ask() {
        return;
    }
    let _shell = Shell::new();
    let folders: BTreeSet<&Path> = files.iter().filter_map(|file| file.parent()).collect();
    for folder in folders {
        let inside = files.iter().filter(|file| file.parent() == Some(folder));
        let items: Vec<Item> = inside.filter_map(|file| Item::of(file)).collect();
        let Some(folder) = Item::of(folder) else {
            continue;
        };
        // SAFETY: the items live until the call returns, and the last part of
        // each is inside it.
        unsafe {
            let names: Vec<*const ITEMIDLIST> = items
                .iter()
                .map(|item| ILFindLastID(item.0).cast_const())
                .collect();
            let _ = SHOpenFolderAndSelectItems(folder.0, Some(&names), 0);
        }
    }
}

/// The programs that Windows suggests for all of `files`, in its order. Apps
/// from the Store are left out: they are not started as a program with files.
/// None if a file is gone. Not for the window's thread, as this reads the disk.
pub fn apps_for(files: &[PathBuf]) -> Vec<App> {
    if files.iter().any(|file| is_gone(file)) {
        return Vec::new();
    }
    let _shell = Shell::new();
    // The answer is the same for all files of a kind.
    let mut kinds = BTreeSet::new();
    let kind = |file: &&PathBuf| file.extension().map(|kind| kind.to_ascii_lowercase());
    let samples = files.iter().filter(|file| kinds.insert(kind(file)));
    let mut lists = samples.map(|file| apps_for_one(file));
    let mut apps = lists.next().unwrap_or_default();
    for others in lists {
        apps.retain(|app| others.iter().any(|other| other.path == app.path));
    }
    apps
}

fn apps_for_one(file: &Path) -> Vec<App> {
    let Some(kind) = file.extension() else {
        return Vec::new();
    };
    let kind: Vec<u16> = [u16::from(b'.')]
        .into_iter()
        .chain(kind.encode_wide())
        .chain([0])
        .collect();
    let mut apps: Vec<App> = Vec::new();
    // SAFETY: the string ends with a zero, and each handler is asked only
    // while it is held.
    unsafe {
        let Ok(handlers) = SHAssocEnumHandlers(PCWSTR(kind.as_ptr()), ASSOC_FILTER_RECOMMENDED)
        else {
            return apps;
        };
        loop {
            let mut next: [Option<IAssocHandler>; 1] = [None];
            let mut count = 0;
            let _ = handlers.Next(&mut next, Some(&mut count));
            let [Some(handler)] = next else {
                break;
            };
            let (Ok(path), Ok(name)) = (handler.GetName(), handler.GetUIName()) else {
                continue;
            };
            let (path, name) = (PathBuf::from(taken(path)), taken(name));
            let is_program = path
                .extension()
                .is_some_and(|end| end.eq_ignore_ascii_case("exe"));
            if is_program && path.is_file() && !apps.iter().any(|app| app.path == path) {
                apps.push(App {
                    path,
                    name: name.to_string_lossy().into_owned(),
                });
            }
        }
    }
    apps
}

/// Starts `app` with all of `files`. Returns once it was started. If `may_ask`
/// says no at the last moment, nothing happens, also to `done`. `done` gets
/// what went wrong, if anything did. Not for the window's thread, as this
/// reads the disk.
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
    if !may_ask() {
        return;
    }
    let started = Command::new(app)
        .args(files)
        .creation_flags(NO_CONSOLE)
        .spawn();
    done(
        started
            .err()
            .map(|error| format!("“{}” did not start: {error}.", file_name(app))),
    );
}

/// What Windows tells while it works on one file.
#[implement(IFileOperationProgressSink)]
struct Watch {
    /// Whether Windows was about to delete the file for good, which was
    /// refused.
    refused: Cell<bool>,
    /// Whether the file went, and whether something came to be for it in the
    /// Recycle Bin.
    ended: RefCell<Option<(bool, bool)>>,
}

#[allow(non_snake_case, reason = "the names of Windows")]
impl IFileOperationProgressSink_Impl for Watch_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    /// The one place where a delete for good can still be stopped. Microsoft
    /// writes that an error here cancels the delete, and names the flag
    /// "Recycle on file delete, if possible"; that the flag is missing when
    /// there is no Recycle Bin is not written there. A test on the runner
    /// shows it for a drive whose Recycle Bin is switched off, and the kind of
    /// the drive is asked first for the rest.
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> windows::core::Result<()> {
        if flags & RECYCLE == 0 {
            self.refused.set(true);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        result: HRESULT,
        in_bin: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        *self.ended.borrow_mut() = Some((result.is_ok(), in_bin.is_some()));
        Ok(())
    }

    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Puts `file` in the Recycle Bin of its drive. If that is not possible, it
/// stays where it is: it is never deleted instead. Not for the window's thread.
///
/// Windows deletes for good, without a word, what it cannot recycle: on a drive
/// without a Recycle Bin, with the Recycle Bin switched off, or when the file
/// is too large for it. So a drive that is not built in or attached like one is
/// refused before Windows is asked, Windows is told to ask the user before it
/// deletes for good, and the delete is called off when Windows says that it
/// will not recycle.
///
/// Where the file is in the Recycle Bin is not told, so this fails also when
/// the file has gone there: the caller finds it gone, and the user gets it back
/// with File Explorer, which puts it where it was.
pub fn trash(file: &Path) -> Result<PathBuf, NotTrashed> {
    if !is_on_fixed_drive(file) {
        return Err(NO_TRASH.into());
    }
    recycle(file)
}

/// Asks the shell. It says that there is no Recycle Bin only if the shell was
/// about to delete the file, and was stopped.
fn recycle(file: &Path) -> Result<PathBuf, NotTrashed> {
    let name = file_name(file);
    let failed = |error: windows::core::Error| {
        format!(
            "“{name}” could not be moved to the Recycle Bin: {}.",
            error.message()
        )
    };
    // Not with the prefix for long paths, which the shell does not take.
    let path = std::path::absolute(file).map_err(|error| format!("“{name}”: {error}."))?;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let _shell = Shell::new();
    let watch = Watch {
        refused: Cell::new(false),
        ended: RefCell::new(None),
    };
    let watch: IFileOperationProgressSink = watch.into();
    let ask = || {
        // SAFETY: the string ends with a zero and lives until the work is done,
        // and every object is used on this thread only.
        unsafe {
            let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            work.SetOperationFlags(
                FOF_SILENT
                    | FOF_NOERRORUI
                    | FOF_NOCONFIRMATION
                    | FOF_WANTNUKEWARNING
                    | FOFX_RECYCLEONDELETE
                    | FOFX_EARLYFAILURE,
            )?;
            work.SetOwnerWindow(HWND::default())?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
            work.DeleteItem(&item, &watch)?;
            work.PerformOperations()
        }
    };
    let result = ask();
    // SAFETY: the object was made above from a `Watch`.
    let watch: &Watch = unsafe { windows::core::AsImpl::as_impl(&watch) };
    let ended = *watch.ended.borrow();
    match (result, ended) {
        _ if watch.refused.get() => Err(NO_TRASH.into()),
        (Ok(()), Some((true, true))) => Err(format!("“{name}” is in the Recycle Bin.").into()),
        (Ok(()), Some((true, false))) => Err(NotTrashed::Deleted(format!(
            "Windows has deleted “{name}” for good and did not put it in the Recycle Bin."
        ))),
        (Err(error), _) => Err(failed(error).into()),
        (Ok(()), _) => Err(format!("“{name}” was not moved to the Recycle Bin.").into()),
    }
}

fn is_on_fixed_drive(file: &Path) -> bool {
    // SAFETY: the string ends with a zero.
    root_of(file).is_some_and(|root| unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == FIXED)
}

/// Where the drive of `file` begins, with a zero at its end.
fn root_of(file: &Path) -> Option<[u16; 512]> {
    let file = wide(file).ok()?;
    let mut root = [0; 512];
    // SAFETY: the string ends with a zero, and the buffer is as long as
    // Windows is told.
    unsafe { GetVolumePathNameW(PCWSTR(file.as_ptr()), &mut root) }.ok()?;
    Some(root)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use windows::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;

    use super::*;

    /// What the Recycle Bin of the drive of `file` holds with this content.
    /// Windows keeps there a folder for each user, and gives the files other
    /// names.
    fn recycled(file: &Path, content: &str) -> Vec<PathBuf> {
        let root = root_of(file).unwrap();
        let end = root.iter().position(|unit| *unit == 0).unwrap();
        let bin = PathBuf::from(String::from_utf16(&root[..end]).unwrap()).join("$Recycle.Bin");
        let users = fs::read_dir(bin).unwrap().flatten();
        let files = users.filter_map(|user| fs::read_dir(user.path()).ok());
        let files = files.flatten().flatten().map(|file| file.path());
        files
            .filter(|file| fs::read_to_string(file).is_ok_and(|found| found == content))
            .collect()
    }

    /// One test switches the Recycle Bin of the drive off for a moment, which
    /// the others must not meet.
    static BIN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The runner has a Recycle Bin like a computer of one's own. The file is
    /// made up, and stays in the Recycle Bin of the runner.
    #[test]
    fn a_file_goes_to_the_recycle_bin_and_is_not_said_to_be_somewhere() {
        let _bin = BIN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("made up for the test.cr3");
        let content = format!("made up at {:?}", std::time::SystemTime::now());
        fs::write(&file, &content).unwrap();
        let answer = trash(&file);
        if answer.as_ref().is_err_and(|kept| kept.reason() == NO_TRASH) {
            // The folder for temporary files is on a drive without one, which
            // the runner does not have.
            assert!(file.exists());
            let is_fixed = is_on_fixed_drive(&file);
            assert!(
                std::env::var_os("GITHUB_ACTIONS").is_none(),
                "no Recycle Bin on the runner for {file:?}, on a fixed drive: {is_fixed}"
            );
            return;
        }
        assert_eq!(
            answer,
            Err("“made up for the test.cr3” is in the Recycle Bin.".into())
        );
        assert!(!file.exists());
        // It is there indeed, and not deleted.
        let there = recycled(&file, &content);
        assert_eq!(there.len(), 1, "{there:?}");
    }

    const BIN_OFF: &str = "CULLER_TEST_BIN_OFF";
    const CHILD: &str = "platform::windows::tests::child";

    /// "Don't move files to the Recycle Bin" in the settings of a drive. Only
    /// on the runner, because it changes that setting for a moment; in a
    /// process of its own, because the shell may read it only once.
    #[test]
    fn a_drive_whose_recycle_bin_is_off_keeps_its_file() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let _bin = BIN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("made up for the test.cr3");
        fs::write(&file, "photo").unwrap();
        let root = root_of(&file).unwrap();
        let mut name = [0; 64];
        // SAFETY: the root ends with a zero, and the buffer is as long as
        // Windows is told.
        unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut name) }.unwrap();
        let name = String::from_utf16_lossy(&name);
        let id = &name[name.find('{').unwrap()..=name.find('}').unwrap()];
        let key = format!(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{id}"
        );
        let set = |value: &str| {
            let output = std::process::Command::new("reg")
                .args(["add", &key, "/v", "NukeOnDelete", "/t", "REG_DWORD"])
                .args(["/d", value, "/f"])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        set("1");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD, "--test-threads=1", "--nocapture"])
            .env(BIN_OFF, &file)
            .output()
            .unwrap();
        set("0");
        assert!(file.exists(), "deleted for good: {output:?}");
        assert!(output.status.success(), "{output:?}");
    }

    /// Not a test of its own: the process of the test above.
    #[test]
    fn child() {
        let Some(file) = std::env::var_os(BIN_OFF) else {
            return;
        };
        // So the answer comes from the shell that was stopped, not from the
        // kind of the drive.
        assert!(is_on_fixed_drive(Path::new(&file)));
        assert_eq!(recycle(Path::new(&file)), Err(NO_TRASH.into()));
    }

    #[test]
    fn a_file_that_is_gone_stays_out_of_the_recycle_bin_with_a_reason() {
        let folder = tempfile::tempdir().unwrap();
        let answer = trash(&folder.path().join("a.cr3")).unwrap_err();
        assert!(answer.reason().contains("a.cr3"), "{answer:?}");
    }

    #[test]
    fn the_drives_with_a_letter_are_listed_with_their_names() {
        let roots = volumes();
        assert!(roots.iter().any(|root| root.path.is_dir()), "{roots:?}");
        assert!(
            roots.iter().all(|root| root.name.ends_with(":)")),
            "{roots:?}"
        );
    }

    #[test]
    fn the_usual_folders_are_those_that_windows_names() {
        let folders = folders().unwrap();
        assert!(folders.config.is_dir());
        assert!(folders.home.is_dir());
    }
}
