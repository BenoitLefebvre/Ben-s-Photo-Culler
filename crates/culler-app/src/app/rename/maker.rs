//! Makes the new names on a thread of its own.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use culler_core::{
    PhotoId, RenameNotice, RenamePattern, RenamePhoto, RenameProblem, RenamedPhoto, Variable,
    add_companions, plan_names,
};

use super::{About, REPLACEMENT};

/// The new names of all photos to rename.
pub(crate) struct Names {
    number: usize,
    /// Those that the names were made for, with all files that go along.
    pub from: Arc<[RenamePhoto]>,
    /// In the same order. Those still to be read have no name and no problem.
    pub photos: Vec<RenamedPhoto>,
    /// The places in `photos` of those with a problem.
    pub problems: Vec<usize>,
    /// A value that some photo does not have, though the pattern needs it.
    pub missing: Option<Variable>,
    /// How many names begin with the date already.
    pub dated: usize,
    /// How many names stay as they are.
    pub unchanged: usize,
    /// How many of those that get another name have been in Lightroom.
    pub from_lightroom: usize,
    /// The current and the new name with the most letters.
    pub longest: [String; 2],
    pub is_ready: bool,
    /// Why a folder could not be looked through.
    pub fault: Option<String>,
}

struct Order {
    number: usize,
    pattern: RenamePattern,
    photos: Arc<[RenamePhoto]>,
    unread: Arc<HashSet<PhotoId>>,
    from_lightroom: Arc<HashSet<PhotoId>>,
}

pub(super) struct Maker {
    orders: Sender<Order>,
    results: Receiver<Names>,
    /// The number of the last order.
    number: usize,
    pub made: Option<Names>,
}

impl Maker {
    /// The thread ends when this is dropped, though not before it has what it
    /// waits for from a slow drive. `wake` is called when there are names.
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (orders, received) = unbounded();
        let (sender, results) = unbounded();
        thread::spawn(move || work(&received, &sender, wake));
        Self {
            orders,
            results,
            number: 0,
            made: None,
        }
    }

    pub fn order(&mut self, pattern: &RenamePattern, about: &About) {
        self.number += 1;
        let order = Order {
            number: self.number,
            pattern: pattern.clone(),
            photos: Arc::clone(&about.photos),
            unread: Arc::clone(&about.unread),
            from_lightroom: Arc::clone(&about.from_lightroom),
        };
        // Fails only if the thread has died, which `poll` tells.
        let _ = self.orders.send(order);
    }

    pub fn poll(&mut self) {
        loop {
            match self.results.try_recv() {
                Ok(names) => self.made = Some(names),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    if let Some(made) = &mut self.made {
                        made.is_ready = false;
                        made.fault = Some("The names could not be made.".into());
                    }
                    return;
                }
            }
        }
    }

    pub fn is_done(&self) -> bool {
        let made = self.made.as_ref();
        made.is_some_and(|names| names.number == self.number)
    }
}

/// The files of the photos of the last orders, as found in their folders.
#[derive(Default)]
struct Looked {
    /// As they were given.
    given: Arc<[RenamePhoto]>,
    photos: Arc<[RenamePhoto]>,
    folders: HashMap<PathBuf, Vec<String>>,
    fault: Option<String>,
}

impl Looked {
    fn at(&mut self, given: Arc<[RenamePhoto]>) {
        if Arc::ptr_eq(&given, &self.given) {
            return;
        }
        // While photos are being read, only their values change, and the folders
        // need no other look.
        let has_same_files = given.len() == self.given.len()
            && given.iter().zip(&*self.given).all(|(new, old)| {
                new.file.as_os_str() == old.file.as_os_str() && new.companions == old.companions
            });
        if !has_same_files {
            self.fault = None;
            self.folders.clear();
            let folders: HashSet<&Path> = given.iter().filter_map(|it| it.file.parent()).collect();
            for folder in folders {
                match listed(folder) {
                    Ok(files) => {
                        self.folders.insert(folder.to_owned(), files);
                    }
                    Err(error) => {
                        let name = crate::tree::name(folder);
                        self.fault = Some(format!("“{name}” cannot be read: {error}."));
                    }
                }
            }
        }
        let mut photos = given.to_vec();
        add_companions(&mut photos, &self.folders);
        self.photos = photos.into();
        self.given = given;
    }
}

fn listed(folder: &Path) -> io::Result<Vec<String>> {
    let name = |entry: io::Result<fs::DirEntry>| {
        let name = entry?.file_name();
        Ok(name.to_string_lossy().into_owned())
    };
    fs::read_dir(folder)?.map(name).collect()
}

fn longest(names: impl Iterator<Item = String>) -> String {
    let longest = names.max_by_key(|name| name.chars().count());
    longest.unwrap_or_default()
}

fn work(orders: &Receiver<Order>, results: &Sender<Names>, wake: impl Fn()) {
    let mut looked = Looked::default();
    while let Ok(order) = orders.recv() {
        // Only the last one still matters.
        let order = orders.try_iter().last().unwrap_or(order);
        looked.at(order.photos);
        let batch = plan_names(&order.pattern, &looked.photos, &looked.folders, REPLACEMENT);
        let is_ready = batch.is_ready();
        let mut photos = batch.photos;
        for photo in &mut photos {
            if order.unread.contains(&photo.id) {
                photo.name = None;
                photo.files.clear();
                photo.problems.clear();
                photo.notices.clear();
            }
        }
        let having = |notice| {
            let photos = photos.iter();
            photos.filter(|it| it.notices.contains(&notice)).count()
        };
        let lost = photos.iter().filter(|photo| {
            order.from_lightroom.contains(&photo.id)
                && !photo.notices.contains(&RenameNotice::Unchanged)
        });
        let from_lightroom = lost.count();
        let mut all = photos.iter().flat_map(|photo| &photo.problems);
        let missing = all.find_map(|problem| match problem {
            RenameProblem::Missing(variable) => Some(*variable),
            _ => None,
        });
        let old = looked.photos.iter().map(|it| crate::tree::name(&it.file));
        let files = photos.iter().filter_map(|photo| photo.files.first());
        let new = files.map(|file| file.to.clone());
        let problems = (0..photos.len()).filter(|&at| !photos[at].problems.is_empty());
        let names = Names {
            number: order.number,
            from: Arc::clone(&looked.photos),
            problems: problems.collect(),
            missing,
            dated: having(RenameNotice::AlreadyDated),
            unchanged: having(RenameNotice::Unchanged),
            from_lightroom,
            longest: [longest(old), longest(new)],
            photos,
            is_ready,
            fault: looked.fault.clone(),
        };
        if results.send(names).is_err() {
            return;
        }
        wake();
    }
}
