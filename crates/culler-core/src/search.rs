//! Searching photos by name, and the names to copy.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::{PhotoId, kind_of};

/// The file names of a folder's photos, prepared for searching. Make it once
/// for a list of photos; a search then takes little time even for a long list.
///
/// Case and accents never matter.
///
/// **One piece of text**, without separators, is found anywhere in a file name,
/// extension included: `12` finds `IMG_0412.CR3` and `IMG_1204.CR3`. So is text
/// with spaces that some name contains as it is (`beach day`), unless it is only
/// numbers.
///
/// **Anything else is a list**, separated by spaces, commas, semicolons, tabs,
/// lines or double quotes. Every photo that any entry finds is shown. For each
/// entry, the first of these that finds something counts:
///
/// 1. A whole file name, with or without its extension. It may contain spaces
///    and commas, but not a line break. The extension of another kind of photo
///    is ignored if there is no such file, so that `IMG_0412.jpg`, from a client
///    who got JPEGs, finds `IMG_0412.CR3`.
/// 2. For text: the same words and numbers inside a name, beginning at the start
///    of a word or number. The signs between them and leading zeros do not
///    matter: `IMG-412` finds `20260115_IMG_0412`. An entry never ends inside a
///    number: `IMG_04` does not find `IMG_0412`. A last word of one or two
///    letters must be a whole word: `I` does not find `IMG_0412`.
/// 3. For a number: the photo with that frame number, with or without its zeros.
///    That is the last number of three or more digits in the name, so `12` finds
///    `2026-12-30_IMG_0012` and no other photo of December. If no photo has it,
///    the last number of any length (`party 12`), then any number written with
///    three or more digits (`IMG_0412_20260115`), and given at least four digits,
///    the end of a number of seven or more (`P1010412`).
///
/// Words separated by a space are one entry if a name contains them so, or if
/// they are a camera's name for a photo: `img 0412`. The latter is one entry
/// even if there is no such photo, since `img` alone would find them all.
/// A range such as `0412 - 0415` is one entry too, and as a rule a missing one:
/// it does not stand for the photos between. Three or more numbers with dashes
/// are a list, and so are `0412/0413`, also with `+` or `|`. An emoji or another
/// symbol is looked for as it is, but punctuation, dashes, bullets and the
/// numbers of a numbered list (`1.`, `2)`) are skipped.
#[derive(Debug, Clone, Default)]
pub struct NameIndex {
    files: Vec<IndexedFile>,
    /// By folded name, with and without extension.
    whole: HashMap<String, Vec<u32>>,
    /// Every start of a word, as a file and an offset into its `words`, in the
    /// order of the text from there.
    starts: Vec<(u32, u16)>,
    /// By the last number of three or more digits, without leading zeros.
    frames: HashMap<String, Vec<u32>>,
    /// By the last number, where that is a shorter one.
    last_numbers: HashMap<String, Vec<u32>>,
    /// By each number of three or more digits.
    numbers: HashMap<String, Vec<u32>>,
    /// Numbers of seven or more digits as written.
    long_numbers: Vec<(String, u32)>,
    /// The most words that a name has.
    longest: usize,
}

#[derive(Debug, Clone)]
struct IndexedFile {
    photo: PhotoId,
    /// The folded file name.
    name: String,
    /// The name without extension, as [`words`] gives it.
    words: String,
}

/// What a search found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NameMatches {
    pub photos: HashSet<PhotoId>,
    /// The entries that no photo matches, as typed, each once.
    pub missing: Vec<String>,
}

impl NameIndex {
    /// Give a photo with several files, such as a RAW+JPEG pair, once for each:
    /// any of the names finds it.
    pub fn new<'a>(files: impl IntoIterator<Item = (PhotoId, &'a Path)>) -> Self {
        let mut index = Self::default();
        for (number, (photo, path)) in (0..).zip(files) {
            index.add(number, photo, path);
        }
        let files = &index.files;
        index
            .starts
            .sort_unstable_by(|&a, &b| text_from(files, a).cmp(text_from(files, b)));
        index
    }

    fn add(&mut self, number: u32, photo: PhotoId, path: &Path) {
        let folded =
            |part: Option<&std::ffi::OsStr>| fold(&part.unwrap_or_default().to_string_lossy());
        let name = folded(path.file_name());
        let stem = folded(path.file_stem());

        let words = words(&stem);
        let mut start = 0;
        for word in words.split(' ').filter(|word| !word.is_empty()) {
            self.starts.push((number, start as u16));
            start += word.len() + 1;
        }

        let digits: Vec<&str> = stem
            .split(|c: char| !c.is_ascii_digit())
            .filter(|digits| !digits.is_empty())
            .collect();
        let mut put = |map: fn(&mut Self) -> &mut HashMap<String, Vec<u32>>, digits: &str| {
            let files = map(self).entry(value(digits).to_owned()).or_default();
            files.push(number);
        };
        let frame = digits.iter().rfind(|digits| digits.len() >= 3);
        if let Some(frame) = frame {
            put(|index| &mut index.frames, frame);
        }
        if let Some(last) = digits.last().filter(|last| last.len() < 3) {
            put(|index| &mut index.last_numbers, last);
        }
        for digits in digits.iter().filter(|digits| digits.len() >= 3) {
            put(|index| &mut index.numbers, digits);
        }
        let long = digits.iter().filter(|digits| digits.len() >= 7);
        self.long_numbers
            .extend(long.map(|digits| ((*digits).to_owned(), number)));

        let pieces = name.split(is_separator).filter(|piece| !piece.is_empty());
        self.longest = self.longest.max(pieces.count());
        if stem != name {
            self.whole.entry(stem).or_default().push(number);
        }
        self.whole.entry(name.clone()).or_default().push(number);
        self.files.push(IndexedFile { photo, name, words });
    }

    /// The photos that `text` names. `None` if nothing was typed: every photo
    /// is to be shown.
    pub fn search(&self, text: &str) -> Option<NameMatches> {
        let text = text.trim_matches(is_separator);
        if fold(text).is_empty() {
            return None;
        }
        let mut found = Found::default();
        let pieces = || text.split(char::is_whitespace);
        let is_list = text.contains(|c| is_separator(c) && (!c.is_whitespace() || is_line_end(c)))
            || (pieces().count() > 1 && pieces().all(|piece| is_number(&words(&fold(piece)))));
        if !is_list {
            let text = fold(text);
            let files = (0..).zip(&self.files);
            let files = files.filter(|(_, file)| file.name.contains(&text));
            found.files.extend(files.map(|(number, _)| number));
        }
        if found.files.is_empty() {
            for line in text.split(is_line_end) {
                self.search_line(&Line::new(line), &mut found);
            }
        }
        if found.files.is_empty() && found.missing.is_empty() {
            found.missing.push(text.to_owned()); // nothing but signs
        }
        let photo = |number: &u32| self.files[*number as usize].photo;
        Some(NameMatches {
            photos: found.files.iter().map(photo).collect(),
            missing: found.missing,
        })
    }

    fn search_line(&self, line: &Line, found: &mut Found) {
        let count = line.pieces.len();
        let mut at = 0;
        // Where the last numbers joined by dashes end.
        let mut joined_until = 0;
        // Where the first separator other than a space comes.
        let mut together_until = 0;
        while at < count {
            let most = self.longest.clamp(1, count - at);
            let entry = |length: usize| line.folded(at, length);
            if at >= together_until {
                together_until = at + line.together(at);
            }
            let together = together_until - at;
            let mut range = None;
            if at >= joined_until
                && let Some((length, frames)) = line.joined(at, together)
            {
                if frames > 2 {
                    joined_until = at + length;
                } else {
                    range = Some(length);
                }
            }
            // The first photo of a range alone is not what was meant.
            let least = range.unwrap_or(1);
            if let Some((length, files)) = (least..=most).rev().find_map(|length| {
                let files = self.whole_name(entry(length))?;
                Some((length, files))
            }) {
                found.files.extend(files);
                at += length;
                continue;
            }
            if at == 0 && count > 1 && is_list_number(line.typed(0, 1)) {
                at += 1;
                continue;
            }
            if let Some(length) = range {
                let files = self.containing(&words(without_extension(entry(length))));
                if files.is_empty() {
                    found.miss(line.typed(at, length), entry(length));
                }
                found.files.extend(files);
                at += length;
                continue;
            }
            if words(entry(1)).is_empty() {
                self.search_signs(line, at, found);
                at += 1;
                continue;
            }
            // Where the words after this one are. Signs between them do not count.
            let is_word = |&i: &usize| !is_ignored(line.folded(at + i, 1));
            let following: Vec<usize> = (1..together)
                .filter(is_word)
                .take(most.max(2) - 1)
                .collect();
            let phrase = following.last().map_or(1, |last| last + 1);
            if let Some((length, files)) = (2..=phrase).rev().find_map(|length| {
                let files = self.phrase(entry(length))?;
                Some((length, files))
            }) {
                found.files.extend(files);
                at += length;
                continue;
            }
            if let Some(&next) = following.first()
                && self.is_camera_name(entry(1), line.folded(at + next, 1))
            {
                found.miss(line.typed(at, next + 1), entry(next + 1));
                at += next + 1;
                continue;
            }
            if let Some(numbers) = joined_numbers(entry(1)) {
                for number in numbers {
                    self.search_word(number, number, found);
                }
            } else {
                self.search_word(entry(1), line.typed(at, 1), found);
            }
            at += 1;
        }
    }

    fn search_word(&self, entry: &str, typed: &str, found: &mut Found) {
        let text = without_extension(entry);
        let key = words(text);
        let files = if is_number(&key) {
            self.numbered(text)
        } else {
            self.containing(&key)
        };
        if files.is_empty() {
            found.miss(typed, entry);
        }
        found.files.extend(files);
    }

    /// Looks for a piece without letters and digits: an emoji or another symbol.
    fn search_signs(&self, line: &Line, at: usize, found: &mut Found) {
        let signs = line.folded(at, 1);
        if is_ignored(signs) {
            return;
        }
        let files = (0..).zip(&self.files);
        let mut files = files
            .filter(|(_, file)| file.name.contains(signs))
            .peekable();
        if files.peek().is_none() {
            found.miss(line.typed(at, 1), signs);
        }
        found.files.extend(files.map(|(number, _)| number));
    }

    fn whole_name(&self, entry: &str) -> Option<Vec<u32>> {
        let files = self.whole.get(entry);
        files
            .or_else(|| self.whole.get(without_extension(entry)))
            .cloned()
    }

    /// The files whose names contain several words in one place. Without a
    /// number among them, the names must have the same spaces, too: `anna bob`
    /// are two people even if one photo is called `anna_bob`.
    fn phrase(&self, entry: &str) -> Option<Vec<u32>> {
        let entry = without_extension(entry);
        let pieces: Vec<String> = entry.split(' ').map(words).collect();
        if pieces.first()?.is_empty() || pieces.last()?.is_empty() {
            return None;
        }
        // Two numbers are two photos.
        let words_only: Vec<&String> = pieces.iter().filter(|p| !p.is_empty()).collect();
        if words_only
            .windows(2)
            .any(|pair| pair.iter().all(|p| is_number(p)))
        {
            return None;
        }
        let mut files = self.containing(&words(entry));
        if !pieces.iter().any(|piece| is_number(piece)) {
            files.retain(|&number| self.files[number as usize].name.contains(entry));
        }
        (!files.is_empty()).then_some(files)
    }

    /// Whether `word` stands before the number in names here, as `IMG` does.
    fn is_camera_name(&self, word: &str, number: &str) -> bool {
        let word = words(word);
        let is_word = !word.is_empty() && !word.contains(' ') && !is_number(&word);
        let is_followed = |digit: char| !self.starting(&format!("{word} {digit}")).is_empty();
        is_word && is_number(&words(without_extension(number))) && ('0'..='9').any(is_followed)
    }

    /// The files with `key`, as [`words`] gives it, at the start of a word.
    fn containing(&self, key: &str) -> Vec<u32> {
        if key.is_empty() {
            return Vec::new();
        }
        let last = key.rsplit(' ').next().unwrap_or(key);
        // Two characters are a whole word in some scripts, and a part of one in
        // no useful way in the others.
        let is_short = last.chars().count() <= 2 && last.chars().all(|c| c < FIRST_EAST_ASIAN);
        let is_whole = is_short || is_number(last);
        self.starting(key)
            .iter()
            .filter(|&&start| {
                let rest = &text_from(&self.files, start)[key.len()..];
                !is_whole || rest.is_empty() || rest.starts_with(' ')
            })
            .map(|&(number, _)| number)
            .collect()
    }

    fn starting(&self, key: &str) -> &[(u32, u16)] {
        let text = |&start: &(u32, u16)| text_from(&self.files, start);
        let from = self.starts.partition_point(|start| text(start) < key);
        let rest = &self.starts[from..];
        &rest[..rest.partition_point(|start| text(start).starts_with(key))]
    }

    /// The files with the number that `entry` contains.
    fn numbered(&self, entry: &str) -> Vec<u32> {
        let digits: String = entry.chars().filter(char::is_ascii_digit).collect();
        let value = value(&digits);
        let files = self.frames.get(value);
        let files = files.or_else(|| self.last_numbers.get(value));
        let any = || self.numbers.get(value);
        if let Some(files) = files.or_else(any) {
            return files.clone();
        }
        let long = self.long_numbers.iter();
        long.filter(|(number, _)| digits.len() >= 4 && number.ends_with(&digits))
            .map(|&(_, file)| file)
            .collect()
    }
}

/// Signs that can stand between numbers of a list without spaces.
const NUMBER_SIGNS: [char; 3] = ['/', '+', '|'];
/// Signs before the entries of a list with one entry per line, besides ASCII
/// ones.
const BULLETS: [char; 7] = [
    '\u{b7}', '\u{2022}', '\u{2023}', '\u{25aa}', '\u{25cf}', '\u{25cb}', '\u{25e6}',
];
const DASHES: [char; 3] = ['-', '\u{2013}', '\u{2014}'];
/// The first character of the scripts written without spaces.
const FIRST_EAST_ASIAN: char = '\u{2e80}';
/// `img 0412 - img 0415`, in pieces.
const LONGEST_RANGE: usize = 5;

/// Whether a piece of a list is only punctuation, which joins or marks entries.
fn is_ignored(piece: &str) -> bool {
    piece
        .chars()
        .all(|c| c.is_ascii_punctuation() || DASHES.contains(&c) || BULLETS.contains(&c))
}

/// How many frames `entry` joins with dashes, each with a space beside it, and
/// where the last one starts. 0 if it contains anything else. Two are a range,
/// more are a list.
fn joined_frames(entry: &str) -> (usize, usize) {
    let mut frames = 0;
    let mut start = 0;
    for (at, dash) in entry.match_indices(DASHES) {
        let end = at + dash.len();
        if entry[..at].ends_with(' ') || entry[end..].starts_with(' ') {
            if !is_frame(&entry[start..at]) {
                return (0, 0);
            }
            frames += 1;
            start = end;
        }
    }
    if is_frame(&entry[start..]) {
        (frames + 1, start)
    } else {
        (0, 0)
    }
}

/// Whether `text` is a number, or a name that ends in one: `0412`, `IMG_0412` or
/// `img 0412`.
fn is_frame(text: &str) -> bool {
    let text = without_extension(text.trim());
    match text.split_once(' ') {
        None => words(text).rsplit(' ').next().is_some_and(is_number),
        Some((word, number)) => word.chars().all(char::is_alphabetic) && is_number(&words(number)),
    }
}

/// The numbers of `0412/0413`, or of `0412-0413-0414`: at least three, all of
/// one length and longer than those of a date.
fn joined_numbers(piece: &str) -> Option<Vec<&str>> {
    let numbers: Vec<&str> = piece.split(NUMBER_SIGNS).collect();
    if numbers.len() > 1 && numbers.iter().all(|n| is_number(n)) {
        return Some(numbers);
    }
    let numbers: Vec<&str> = piece.split(DASHES).collect();
    let length = numbers[0].len();
    let is_alike = |n: &&str| is_number(n) && n.len() == length;
    (numbers.len() > 2 && length > 2 && numbers.iter().all(is_alike)).then_some(numbers)
}

/// The names of `photos` for the clipboard, one per line. Give the displayed
/// file of each photo: a RAW+JPEG pair is one line. Accents are written in the
/// composed form, which other programs expect.
pub fn copied_names<'a>(
    photos: impl IntoIterator<Item = &'a Path>,
    with_extension: bool,
) -> String {
    let name = |path: &'a Path| {
        let name = if with_extension {
            path.file_name()
        } else {
            path.file_stem()
        };
        name.unwrap_or_default().to_string_lossy().nfc().collect()
    };
    photos
        .into_iter()
        .map(name)
        .collect::<Vec<String>>()
        .join("\n")
}

/// What was found so far, as numbers of files.
#[derive(Default)]
struct Found {
    files: HashSet<u32>,
    missing: Vec<String>,
    /// The folded form of `missing`.
    missed: HashSet<String>,
}

impl Found {
    fn miss(&mut self, typed: &str, folded: &str) {
        if self.missed.insert(folded.to_owned()) {
            self.missing.push(typed.to_owned());
        }
    }
}

/// A line of a list, cut at every separator.
struct Line<'a> {
    typed: &'a str,
    folded: String,
    /// Where each piece is in `typed` and in `folded`.
    pieces: Vec<(Range<usize>, Range<usize>)>,
}

impl<'a> Line<'a> {
    fn new(typed: &'a str) -> Self {
        let mut line = Self {
            typed,
            folded: String::with_capacity(typed.len()),
            pieces: Vec::new(),
        };
        let mut at = 0;
        for piece in typed.split_inclusive(is_separator) {
            let text = piece.trim_end_matches(is_separator);
            let folded = fold(text);
            if !folded.is_empty() {
                let start = line.folded.len();
                line.pieces
                    .push((at..at + text.len(), start..start + folded.len()));
            }
            line.folded += &folded;
            line.folded += &fold(&piece[text.len()..]);
            at += piece.len();
        }
        line
    }

    fn typed(&self, at: usize, length: usize) -> &'a str {
        &self.typed[self.pieces[at].0.start..self.pieces[at + length - 1].0.end]
    }

    fn folded(&self, at: usize, length: usize) -> &str {
        &self.folded[self.pieces[at].1.start..self.pieces[at + length - 1].1.end]
    }

    /// How many pieces from `at` on have only spaces between them.
    fn together(&self, at: usize) -> usize {
        let gaps = self.pieces[at..].windows(2);
        let gaps = gaps.map(|pair| &self.folded[pair[0].1.end..pair[1].1.start]);
        1 + gaps.take_while(|gap| gap.trim().is_empty()).count()
    }

    /// How many of the `together` pieces from `at` on are frames joined by
    /// dashes, and how many frames these are. `None` for less than two.
    fn joined(&self, at: usize, together: usize) -> Option<(usize, usize)> {
        let (mut length, (mut frames, mut last)) = (1..=together.min(LONGEST_RANGE))
            .rev()
            .map(|length| (length, joined_frames(self.folded(at, length))))
            .find(|(_, (frames, _))| *frames == 2)?;
        // A dash, a word and its number at most. Only what follows the last dash
        // is read again, or a long list would take very long.
        while let Some((longer, (more, start))) = (length + 1..=together.min(length + 3))
            .rev()
            .map(|longer| (longer, joined_frames(&self.folded(at, longer)[last..])))
            .find(|(_, (more, _))| *more > 1)
        {
            length = longer;
            frames += more - 1;
            last += start;
        }
        Some((length, frames))
    }
}

fn text_from(files: &[IndexedFile], (file, offset): (u32, u16)) -> &str {
    &files[file as usize].words[offset as usize..]
}

/// `text` in lower case, without accents, with plain spaces, and without the
/// invisible characters that come along with text copied from web pages.
fn fold(text: &str) -> String {
    text.nfd()
        .filter(|&c| {
            !is_combining_mark(c) && !matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{feff}')
        })
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .flat_map(char::to_lowercase)
        .collect()
}

/// The words and numbers of folded text, separated by single spaces, numbers
/// without leading zeros: `img 412` for `img_0412`.
fn words(folded: &str) -> String {
    let kind = |c: char| (c.is_alphanumeric(), c.is_ascii_digit());
    let mut words = String::with_capacity(folded.len() + 4);
    let mut rest = folded;
    while let Some(first) = rest.chars().next() {
        let end = rest.find(|c| kind(c) != kind(first)).unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        rest = after;
        if !first.is_alphanumeric() {
            continue;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words += if first.is_ascii_digit() {
            value(run)
        } else {
            run
        };
    }
    words
}

/// Digits without leading zeros.
fn value(digits: &str) -> &str {
    match digits.trim_start_matches('0') {
        "" => "0",
        value => value,
    }
}

/// Whether `words` are one number and nothing else.
fn is_number(words: &str) -> bool {
    !words.is_empty() && words.bytes().all(|b| b.is_ascii_digit())
}

/// `1.` or `2)`.
fn is_list_number(piece: &str) -> bool {
    piece.strip_suffix(['.', ')']).is_some_and(is_number)
}

/// `entry` without the extension of a photo, if it has one, and without the
/// full stop of a sentence.
fn without_extension(entry: &str) -> &str {
    let entry = entry.trim_end_matches('.');
    match entry.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() && kind_of(Path::new(entry)).is_some() => stem,
        _ => entry,
    }
}

fn is_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | ';' | '"' | '\u{201c}' | '\u{201d}' | '\u{ab}' | '\u{bb}'
        )
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn index(names: &[&str]) -> NameIndex {
        NameIndex::new((0..).zip(names).map(|(i, n)| (PhotoId(i), Path::new(n))))
    }

    /// The names shown for `text`, and the entries not found.
    fn search<'a>(names: &[&'a str], text: &str) -> (Vec<&'a str>, Vec<String>) {
        let found = index(names).search(text).expect("something was typed");
        let shown = (0..)
            .zip(names)
            .filter(|(i, _)| found.photos.contains(&PhotoId(*i)));
        (shown.map(|(_, n)| *n).collect(), found.missing)
    }

    fn shown<'a>(names: &[&'a str], text: &str) -> Vec<&'a str> {
        let (shown, missing) = search(names, text);
        assert_eq!(missing, [""; 0], "for {text:?}");
        shown
    }

    #[test]
    fn nothing_typed_is_no_search() {
        for text in ["", "  \n", " , ;\t", "\u{200b}", "\u{301}"] {
            assert_eq!(index(&["a.jpg"]).search(text), None, "{text:?}");
        }
    }

    #[test]
    fn one_piece_of_text_matches_any_part_of_a_name() {
        let names = ["IMG_0412.CR3", "IMG_1204.CR3", "beach.jpg"];
        assert_eq!(shown(&names, "12"), ["IMG_0412.CR3", "IMG_1204.CR3"]);
        assert_eq!(shown(&names, "g_04"), ["IMG_0412.CR3"]);
        assert_eq!(shown(&names, " EAC \n"), ["beach.jpg"]);
        assert_eq!(shown(&names, ".jp"), ["beach.jpg"]);
        assert_eq!(search(&names, "tree"), (vec![], vec!["tree".to_owned()]));
    }

    #[test]
    fn case_and_accents_do_not_matter_in_either_form() {
        let names = [
            "\u{c9}t\u{e9} d'or.cr3",
            "E\u{301}te\u{301} 2.jpg",
            "hiver.jpg",
        ];
        for text in ["ete", "\u{c9}T\u{c9}", "e\u{301}te\u{301}"] {
            assert_eq!(shown(&names, text), names[..2], "{text:?}");
            assert_eq!(shown(&names, &format!("{text},hiver")), names, "{text:?}");
        }
    }

    #[test]
    fn a_list_shows_every_photo_named_and_tells_what_is_missing() {
        let names = [
            "IMG_0001.CR3",
            "IMG_0012.CR3",
            "IMG_0112.CR3",
            "IMG_0413.CR3",
        ];
        for list in [
            "0012 0413 0999",
            "12,413,0999",
            "12\r\n413\r\n0999\r\n",
            "IMG_0012; IMG_0413;\t0999",
            "\"IMG_0012\",\"IMG_0413\",\"0999\"",
        ] {
            let (shown, missing) = search(&names, list);
            assert_eq!(shown, ["IMG_0012.CR3", "IMG_0413.CR3"], "{list:?}");
            assert_eq!(missing, ["0999"], "{list:?}");
        }
    }

    #[test]
    fn missing_entries_keep_their_spelling_and_order_and_come_once() {
        let (_, missing) = search(&["a.jpg"], "\u{c9}t\u{e9}, IMG_9.CR3 a \u{e9}t\u{e9} B7");
        assert_eq!(missing, ["\u{c9}t\u{e9}", "IMG_9.CR3", "B7"]);
    }

    #[test]
    fn a_number_in_a_list_means_the_frame_and_not_the_date_or_a_copy() {
        let names = [
            "2026-12-30_IMG_0412.CR3",
            "2026-12-30_IMG_0012.CR3",
            "20261230_121212_IMG_0002.CR3",
            "IMG_0413-2.jpg",
        ];
        assert_eq!(shown(&names, "12 412"), names[..2]);
        assert_eq!(shown(&names, "2 413"), names[2..]);
        let (shown, missing) = search(&names, "30 412");
        assert_eq!(shown, names[..1]);
        assert_eq!(missing, ["30"]);
    }

    #[test]
    fn a_number_before_an_added_date_is_found() {
        let names = [
            "IMG_0412_20261230.CR3",
            "IMG_0413_20261230.CR3",
            "party 12.jpg",
        ];
        assert_eq!(
            shown(&names, "0412 12"),
            ["IMG_0412_20261230.CR3", "party 12.jpg"]
        );
    }

    #[test]
    fn a_short_number_finds_its_frame_before_an_added_date() {
        let names = ["IMG_0012_20261230.CR3", "IMG_0412_20261230.CR3"];
        assert_eq!(shown(&names, "12 412"), names);
        assert_eq!(search(&names, "30 412").1, ["30"]);
    }

    #[test]
    fn four_digits_find_a_frame_with_the_folder_number_in_front() {
        let names = ["P1010412.RW2", "P1010413.RW2", "20260115_143005.jpg"];
        assert_eq!(shown(&names, "0412 0413"), names[..2]);
        assert_eq!(search(&names, "412 3005").1, ["412", "3005"]);
    }

    #[test]
    fn an_entry_never_ends_inside_a_number() {
        let names = ["IMG_0041.CR3", "IMG_0412.CR3", "x_IMG_0041.CR3"];
        assert_eq!(
            search(&names, "IMG_04 IMG_041").0,
            ["IMG_0041.CR3", "x_IMG_0041.CR3"]
        );
        assert_eq!(search(&names, "IMG_04 IMG_041").1, ["IMG_04"]);
    }

    #[test]
    fn a_full_file_name_means_that_file() {
        let names = ["IMG_1.CR3", "IMG_1.psd", "IMG_1-2.CR3", "IMG_2.CR3"];
        assert_eq!(
            shown(&names, "IMG_1.psd, img_2.cr3"),
            ["IMG_1.psd", "IMG_2.CR3"]
        );
        assert_eq!(
            shown(&names, "IMG_1, IMG_2"),
            ["IMG_1.CR3", "IMG_1.psd", "IMG_2.CR3"]
        );
    }

    #[test]
    fn the_name_of_a_delivered_jpeg_finds_its_raw() {
        let names = [
            "IMG_0412.CR3",
            "IMG_0413.CR3",
            "Beach day.CR3",
            "Beach day 2.CR3",
        ];
        assert_eq!(shown(&names, "IMG_0412.jpg"), names[..1]);
        assert_eq!(shown(&names, "0412.jpg\n0413.JPG"), names[..2]);
        assert_eq!(
            shown(&names, "Beach day.jpg, 412"),
            ["IMG_0412.CR3", "Beach day.CR3"]
        );
    }

    #[test]
    fn either_name_of_a_pair_shows_it() {
        let files = [(1, "IMG_1.CR3"), (1, "img_1.JPG"), (2, "IMG_2.CR3")];
        let index = NameIndex::new(files.map(|(id, name)| (PhotoId(id), Path::new(name))));
        for text in ["IMG_1.CR3", "img_1.jpg", ".jpg", "IMG_1.JPG,7"] {
            let found = index.search(text).unwrap();
            assert_eq!(found.photos, HashSet::from([PhotoId(1)]), "{text:?}");
        }
    }

    #[test]
    fn names_with_spaces_stay_whole() {
        let names = [
            "Beach day 1.jpg",
            "Beach day 2.jpg",
            "Beach.jpg",
            "Smith, Al.jpg",
            "day.jpg",
        ];
        assert_eq!(shown(&names, "beach day"), names[..2]);
        assert_eq!(
            shown(&names, "beach day 2.jpg day.jpg"),
            ["Beach day 2.jpg", "day.jpg"]
        );
        assert_eq!(
            shown(&names, "Smith, Al.jpg\nBeach day 1"),
            ["Beach day 1.jpg", "Smith, Al.jpg"]
        );
        assert_eq!(
            shown(&names, "Beach\u{a0}day 1,Smith, Al"),
            ["Beach day 1.jpg", "Smith, Al.jpg"]
        );
    }

    #[test]
    fn words_that_are_not_together_in_a_name_are_entries_of_their_own() {
        let names = [
            "anna_bob_1.jpg",
            "anna_2.jpg",
            "bob_3.jpg",
            "carl.jpg",
            "0412-0413.jpg",
            "0412.jpg",
            "0413.jpg",
        ];
        assert_eq!(shown(&names, "anna bob"), names[..3]);
        assert_eq!(
            shown(&names, "carl,0412 0413"),
            ["carl.jpg", "0412.jpg", "0413.jpg"]
        );
    }

    #[test]
    fn a_camera_name_typed_with_a_space_is_one_entry() {
        let names = [
            "IMG_0412.CR3",
            "IMG_0413.CR3",
            "IMG_0414.CR3",
            "DSC00412.ARW",
        ];
        assert_eq!(shown(&names, "img 0412 img 0413"), names[..2]);
        assert_eq!(
            shown(&names, "IMG-412, dsc 412"),
            ["IMG_0412.CR3", "DSC00412.ARW"]
        );
        let (shown, missing) = search(&names, "img 0499 img 0413");
        assert_eq!(shown, ["IMG_0413.CR3"]);
        assert_eq!(missing, ["img 0499"]);
    }

    #[test]
    fn list_marks_are_not_entries() {
        let names = ["IMG_0001.CR3", "IMG_0412.CR3", "IMG_0413.CR3"];
        assert_eq!(shown(&names, "1. IMG_0412\n2) 0413"), names[1..]);
        assert_eq!(shown(&names, "- 0412\n\u{2022} 0413."), names[1..]);
        assert_eq!(search(&names, "- -").1, ["- -"]);
    }

    #[test]
    fn a_range_is_reported_and_not_cut_in_two() {
        let names = ["IMG_0412.CR3", "IMG_0413.CR3", "IMG_0415.CR3"];
        for range in [
            "0412 - 0415",
            "0412 \u{2013} 0415",
            "0412 \u{2014} 0415",
            "0412- 0415",
            "0412 -0415",
            "0412-0415",
            "IMG_0412 - IMG_0415",
            "img 0412 - 0415",
            "img 0412 - img 0415",
            "0412.jpg - 0415.jpg",
        ] {
            assert_eq!(search(&names, range), (vec![], vec![range.to_owned()]));
            let list = format!("- 0413, {range}");
            let expected = (vec!["IMG_0413.CR3"], vec![range.to_owned()]);
            assert_eq!(search(&names, &list), expected, "{list}");
        }
        assert_eq!(shown(&names, "- 0412\n- 0415"), [names[0], names[2]]);
        assert_eq!(
            shown(&["a.jpg", "0412.jpg"], "a - 0412"),
            ["a.jpg", "0412.jpg"]
        );
        let joined = ["Party 12 - 13.jpg", "IMG_0012.CR3"];
        assert_eq!(shown(&joined, "Party 12 - 13, 12 - 13"), joined[..1]);
    }

    #[test]
    fn a_very_short_word_in_a_list_is_a_whole_word() {
        let names = [
            "IMG_0412.CR3",
            "IMG_0413.CR3",
            "I am.jpg",
            "Al_1.jpg",
            "Alice.jpg",
        ];
        assert_eq!(shown(&names, "I, 0412"), ["IMG_0412.CR3", "I am.jpg"]);
        assert_eq!(shown(&names, "al, 0412"), ["IMG_0412.CR3", "Al_1.jpg"]);
        assert_eq!(search(&names, "im, 0412").1, ["im"]);
        assert_eq!(shown(&names, "ali, 0412"), ["IMG_0412.CR3", "Alice.jpg"]);
        assert_eq!(
            shown(
                &["\u{6771}\u{4eac}\u{99c5}.jpg", "a.jpg"],
                "\u{6771}\u{4eac}, a"
            )
            .len(),
            2
        );
    }

    #[test]
    fn symbols_are_looked_for_and_punctuation_is_not() {
        let names = [
            "a & b_1.jpg",
            "\u{1f338} 1.jpg",
            "IMG_0412.CR3",
            "IMG_0413.CR3",
        ];
        assert_eq!(shown(&names, "0412, \u{1f338}"), names[1..3]);
        assert_eq!(
            search(&names, "0412, \u{2764}\u{fe0f}").1,
            ["\u{2764}\u{fe0f}"]
        );
        for list in [
            "0412, 0413 .",
            "0412 _ 0413",
            "0412 & 0413",
            "0412 \u{2022} 0413",
            "* 0412\n\u{2022}\n0413 %",
            "0412, &, 0413",
        ] {
            assert_eq!(shown(&names, list), names[2..], "{list}");
        }
        for name in ["IMG _ 0412", "img - 0412"] {
            assert_eq!(shown(&names, name), names[2..3], "{name}");
        }
        assert_eq!(search(&names, "IMG _ 0499, 0412").1, ["IMG _ 0499"]);
        let panorama = ["0412-0413_pano_2026.jpg", "IMG_0412.CR3", "IMG_0413.CR3"];
        assert_eq!(shown(&panorama, "0412 & 0413"), panorama[1..]);
    }

    #[test]
    fn three_numbers_with_dashes_are_a_list() {
        let names = [
            "IMG_0412.CR3",
            "IMG_0413.CR3",
            "IMG_0414.CR3",
            "IMG_0012.CR3",
        ];
        for list in [
            "0412 - 0413 - 0414",
            "0412 \u{2013} 0413 \u{2013} 0414",
            "0412- 0413- 0414",
            "0412-0413-0414",
            "img 0412 - img 0413 - img 0414",
            "IMG_0412 - IMG_0413 - IMG_0414",
        ] {
            assert_eq!(shown(&names, list), names[..3], "{list}");
        }
        let (found, missing) = search(&names, "0412 - 0413 - 0499 - 0414, 0412 - 0414");
        assert_eq!(found, names[..3]);
        assert_eq!(missing, ["0499", "0412 - 0414"]);
        // A date is not three photos.
        for date in ["2026-01-12", "26-01-12"] {
            assert_eq!(search(&names, date), (vec![], vec![date.to_owned()]));
        }
    }

    #[test]
    fn numbers_joined_by_a_slash_plus_or_bar_are_a_list() {
        let names = ["IMG_0412.CR3", "IMG_0413.CR3", "IMG_0414.CR3", "1+2.jpg"];
        for list in [
            "0412/0413/0414",
            "412+413+414",
            "0412|0413|0414",
            "0412 / 0413 / 0414",
        ] {
            assert_eq!(shown(&names, list), names[..3], "{list}");
        }
        assert_eq!(
            search(&names, "0412/0499"),
            (vec![names[0]], vec!["0499".to_owned()])
        );
        assert_eq!(shown(&names, "1+2, 0412"), ["IMG_0412.CR3", "1+2.jpg"]);
        assert_eq!(
            search(&names, "a/0412"),
            (vec![], vec!["a/0412".to_owned()])
        );
    }

    #[test]
    fn copied_names_are_one_per_line_and_find_the_same_photos() {
        let names = [
            "Beach, day 1.jpg",
            "1. e\u{301}te\u{301}.v2.CR3",
            "IMG_0412.CR3",
            "IMG_0413.CR3",
        ];
        let paths = || names[..3].iter().map(Path::new);
        let with = copied_names(paths(), true);
        assert_eq!(
            with,
            "Beach, day 1.jpg\n1. \u{e9}t\u{e9}.v2.CR3\nIMG_0412.CR3"
        );
        let without = copied_names(paths(), false);
        assert_eq!(without, "Beach, day 1\n1. \u{e9}t\u{e9}.v2\nIMG_0412");
        assert_eq!(shown(&names, &with), names[..3]);
        assert_eq!(shown(&names, &without), names[..3]);
        assert_eq!(copied_names([Path::new("folder/a.jpg")], true), "a.jpg");
        assert_eq!(copied_names([], true), "");
    }

    /// Far above what it takes, to fail only if the work grows with the
    /// product of photos and entries.
    #[test]
    fn a_long_list_is_searched_quickly() {
        let names: Vec<String> = (0..6500)
            .map(|i| format!("20260115_143005_IMG_{i:04}.CR3"))
            .collect();
        let start = Instant::now();
        let index = NameIndex::new((0..).zip(&names).map(|(i, n)| (PhotoId(i), Path::new(n))));
        let built = start.elapsed();
        let entries = |from: usize| (from..from + 1000).map(|i| format!("IMG_{i:04}\n"));
        let list: String = entries(6000).collect();
        let start = Instant::now();
        let found = index.search(&list).unwrap();
        let listed = start.elapsed();
        assert_eq!((found.photos.len(), found.missing.len()), (500, 500));
        let start = Instant::now();
        assert_eq!(index.search("0").unwrap().photos.len(), 6500);
        let typed = start.elapsed();
        println!("built {built:?}, list {listed:?}, one piece {typed:?}");
        assert!(listed + typed < Duration::from_secs(1));
    }

    #[test]
    fn a_long_list_on_one_line_is_searched_quickly() {
        let names: Vec<String> = (0..6500).map(|i| format!("IMG_{i:04}.CR3")).collect();
        let index = NameIndex::new((0..).zip(&names).map(|(i, n)| (PhotoId(i), Path::new(n))));
        for sign in [" - ", " "] {
            let numbers: Vec<String> = (0..5_000).map(|i| format!("{i:04}")).collect();
            let start = Instant::now();
            let found = index.search(&numbers.join(sign)).unwrap();
            let time = start.elapsed();
            println!("with {sign:?}: {time:?}");
            assert_eq!((found.photos.len(), found.missing.len()), (5000, 0));
            assert!(time < Duration::from_secs(3), "with {sign:?}: {time:?}");
        }
    }
}
