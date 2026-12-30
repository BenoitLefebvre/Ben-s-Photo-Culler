//! Rendered images kept on disk between runs. For worker threads only.
//!
//! Each image is one file, named after its key. It starts with a mark, the
//! key again and a hash of the rest, which is a JPEG in Display P3. A file that
//! does not match in every part counts as missing, whatever it is. New files
//! get their name only once complete, so two copies of the app can share the
//! folder.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use blake3::{Hash, Hasher};
use culler_image::PixelBuf;
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageFormat};

use crate::jobs::{Look, Recipe, Size, Source};

/// Part of every key. Raise it when the same photo and edits give other pixels
/// than before.
const RENDERER_VERSION: u32 = 1;

const QUALITY: u8 = 92;
const MARK: &[u8; 8] = b"CULLIMG1";
const HEADER: usize = MARK.len() + 2 * blake3::OUT_LEN;
const EXTENSION: &str = ".culler-image";
const TEMPORARY: (&str, &str) = (".culler-image-", ".culler-tmp");
/// The age at which a temporary file must come from a crash.
const LEFTOVER_AGE: Duration = Duration::from_secs(60 * 60);
/// Larger than any image stored here.
const LARGEST_FILE: u64 = 64 << 20;

/// What the image of `source` in this form is stored under.
pub(crate) fn key(source: &Source, recipe: &Recipe, size: Size, look: Look) -> Hash {
    let mut hasher = Hasher::new();
    // The length in front keeps neighbouring values apart.
    let mut add = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    add(&RENDERER_VERSION.to_le_bytes());
    add(source.path.as_os_str().as_encoded_bytes());
    add(&source.size.to_le_bytes());
    let (before, since) = match source.modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => (false, since),
        Err(error) => (true, error.duration()),
    };
    add(&[u8::from(before)]);
    add(&since.as_nanos().to_le_bytes());
    add(&[size as u8, look as u8, recipe.orientation.unwrap_or(0)]);
    let develop = recipe.develop.as_ref();
    if let Some(crop) = develop.and_then(|d| d.crop) {
        add(b"crop");
        for value in [crop.left, crop.top, crop.right, crop.bottom, crop.angle] {
            add(&value.to_le_bytes());
        }
    }
    if look == Look::Edited
        && let Some(develop) = develop
    {
        add(b"fields");
        for (name, value) in &develop.fields {
            add(name.as_bytes());
            add(value.as_bytes());
        }
        add(b"curves");
        for (name, points) in &develop.curves {
            add(name.as_bytes());
            add(&points.len().to_le_bytes());
            for (x, y) in points {
                add(&x.to_le_bytes());
                add(&y.to_le_bytes());
            }
        }
        add(b"look");
        add(develop.look_name.as_deref().unwrap_or("").as_bytes());
    }
    hasher.finalize()
}

pub(crate) struct Cache {
    folder: PathBuf,
    /// In bytes.
    limit: u64,
    usage: Mutex<Option<Usage>>,
}

/// How full the folder is.
struct Usage {
    /// Bytes at the last look, which includes files of other copies of the app.
    listed: u64,
    /// Bytes added by this one since.
    added: u64,
}

struct Entry {
    path: PathBuf,
    size: u64,
    used: SystemTime,
}

impl Cache {
    pub fn new(folder: PathBuf, limit: u64) -> Self {
        Self {
            folder,
            limit,
            usage: Mutex::new(None),
        }
    }

    fn path(&self, key: &Hash) -> PathBuf {
        self.folder.join(format!("{}{EXTENSION}", key.to_hex()))
    }

    /// The image stored under `key`, which then counts as just used.
    pub fn load(&self, key: &Hash) -> Option<PixelBuf> {
        let path = self.path(key);
        // Opening a pipe, for example, would wait forever.
        let metadata = fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > LARGEST_FILE {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        let (header, jpeg) = bytes.split_at_checked(HEADER)?;
        if header != self::header(key, jpeg) {
            return None;
        }
        let image = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg);
        let image = image.ok()?.into_rgb8();
        // Failing only means that it is removed sooner.
        let _ = File::open(&path).and_then(|file| file.set_modified(SystemTime::now()));
        Some(PixelBuf {
            width: image.width(),
            height: image.height(),
            rgb: image.into_raw(),
        })
    }

    /// Stores an image, after removing the least recently used ones if there
    /// is no room. Without room or write access, it just is not stored.
    pub fn store(&self, key: &Hash, image: &PixelBuf) -> io::Result<()> {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
            .encode(
                &image.rgb,
                image.width,
                image.height,
                ExtendedColorType::Rgb8,
            )
            .map_err(io::Error::other)?;
        fs::create_dir_all(&self.folder)?;
        self.make_room((HEADER + jpeg.len()) as u64)?;
        let mut file = tempfile::Builder::new()
            .prefix(TEMPORARY.0)
            .suffix(TEMPORARY.1)
            .tempfile_in(&self.folder)?;
        file.write_all(&header(key, &jpeg))?;
        file.write_all(&jpeg)?;
        file.persist(self.path(key))?;
        Ok(())
    }

    fn make_room(&self, size: u64) -> io::Result<()> {
        if size > self.limit {
            return Err(io::ErrorKind::QuotaExceeded.into());
        }
        let mut usage = self.usage.lock().unwrap_or_else(PoisonError::into_inner);
        // Look again now and then, since other copies of the app add files too.
        let known = usage.take().filter(|usage| {
            usage.listed + usage.added + size <= self.limit && usage.added + size <= self.limit / 10
        });
        let mut now = match known {
            Some(known) => known,
            None => Usage {
                listed: self.trim(size)?,
                added: 0,
            },
        };
        now.added += size;
        *usage = Some(now);
        Ok(())
    }

    /// Makes sure that `size` more bytes fit, and returns how many are used.
    fn trim(&self, size: u64) -> io::Result<u64> {
        let mut entries = self.entries()?;
        let mut total: u64 = entries.iter().map(|entry| entry.size).sum();
        if total + size <= self.limit {
            return Ok(total);
        }
        // A little more than needed, so that this is not done for every image.
        let goal = (self.limit - self.limit / 10).saturating_sub(size);
        entries.sort_by_key(|entry| entry.used);
        for entry in entries {
            if total <= goal {
                break;
            }
            match fs::remove_file(&entry.path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {}
                _ => total -= entry.size,
            }
        }
        if total + size <= self.limit {
            Ok(total)
        } else {
            Err(io::ErrorKind::QuotaExceeded.into())
        }
    }

    /// Removes every image. What cannot be removed is left.
    pub fn clear(&self) {
        for entry in self.entries().unwrap_or_default() {
            let _ = fs::remove_file(entry.path);
        }
        // Look again before storing the next one.
        *self.usage.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The files this cache made. Others in the folder are left alone.
    fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            // Gone already if another copy of the app removed it.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let used = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if !metadata.is_file() {
                continue;
            }
            if is_temporary(name) {
                if used.elapsed().is_ok_and(|age| age > LEFTOVER_AGE) {
                    let _ = fs::remove_file(entry.path());
                }
            } else if is_image(name) {
                entries.push(Entry {
                    path: entry.path(),
                    size: metadata.len(),
                    used,
                });
            }
        }
        Ok(entries)
    }
}

fn header(key: &Hash, jpeg: &[u8]) -> Vec<u8> {
    [&MARK[..], key.as_bytes(), blake3::hash(jpeg).as_bytes()].concat()
}

fn is_temporary(name: &str) -> bool {
    name.starts_with(TEMPORARY.0) && name.ends_with(TEMPORARY.1)
}

fn is_image(name: &str) -> bool {
    name.strip_suffix(EXTENSION)
        .is_some_and(|key| Hash::from_hex(key).is_ok())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    use culler_xmp::{Crop, Develop};
    use tempfile::TempDir;

    use super::*;

    const PLENTY: u64 = 1 << 30;

    fn cache(limit: u64) -> (TempDir, Cache) {
        let folder = tempfile::tempdir().unwrap();
        let cache = Cache::new(folder.path().join("images"), limit);
        (folder, cache)
    }

    fn image(level: u8) -> PixelBuf {
        PixelBuf {
            width: 30,
            height: 20,
            rgb: vec![level; 30 * 20 * 3],
        }
    }

    fn number(n: u8) -> Hash {
        blake3::hash(&[n])
    }

    /// Makes `key` look last used `seconds` ago.
    fn age(cache: &Cache, key: &Hash, seconds: u64) {
        let time = SystemTime::now() - Duration::from_secs(seconds);
        let file = File::open(cache.path(key)).unwrap();
        file.set_modified(time).unwrap();
    }

    fn used(cache: &Cache) -> u64 {
        cache.entries().unwrap().iter().map(|e| e.size).sum()
    }

    #[test]
    fn an_image_comes_back() {
        let (_folder, cache) = cache(PLENTY);
        assert_eq!(cache.load(&number(1)), None);
        cache.store(&number(1), &image(90)).unwrap();
        let found = cache.load(&number(1)).unwrap();
        assert_eq!((found.width, found.height), (30, 20));
        assert!(found.rgb.iter().all(|v| v.abs_diff(90) <= 2));
        assert_eq!(cache.load(&number(2)), None);
    }

    #[test]
    fn files_that_do_not_fit_their_name_count_as_missing() {
        let (_folder, cache) = cache(PLENTY);
        cache.store(&number(1), &image(90)).unwrap();
        cache.store(&number(2), &image(10)).unwrap();
        let path = cache.path(&number(1));
        let good = fs::read(&path).unwrap();

        // The image of another photo, damage in the middle, cuts, other files.
        let mut damaged = good.clone();
        damaged[HEADER + 200] ^= 1;
        let bad = [
            fs::read(cache.path(&number(2))).unwrap(),
            damaged,
            good[..good.len() - 1].to_vec(),
            good[..HEADER].to_vec(),
            good[..5].to_vec(),
            good[HEADER..].to_vec(),
            Vec::new(),
        ];
        for bytes in bad {
            fs::write(&path, bytes).unwrap();
            assert_eq!(cache.load(&number(1)), None);
        }
        cache.store(&number(1), &image(90)).unwrap();
        assert!(cache.load(&number(1)).is_some());

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(cache.load(&number(1)), None);
        assert!(cache.store(&number(1), &image(90)).is_err());
    }

    #[test]
    fn the_least_recently_used_images_make_room() {
        let (_folder, cache) = cache(PLENTY);
        cache.store(&number(0), &image(0)).unwrap();
        let size = used(&cache);
        let cache = Cache {
            limit: size * 5 + size / 2,
            ..cache
        };
        for n in 1..5 {
            cache.store(&number(n), &image(0)).unwrap();
        }
        for n in 0..5 {
            age(&cache, &number(n), 100 - u64::from(n));
        }
        assert!(cache.load(&number(0)).is_some());
        for n in 5..30 {
            cache.store(&number(n), &image(0)).unwrap();
            assert!(used(&cache) <= cache.limit);
            if n == 5 {
                assert!(cache.load(&number(0)).is_some(), "it was just used");
                assert!(cache.load(&number(1)).is_none(), "it was the oldest");
                assert!(cache.load(&number(4)).is_some(), "there is room for it");
            }
        }
        assert!(cache.load(&number(29)).is_some());
    }

    #[test]
    fn only_files_of_the_cache_are_removed() {
        let (_folder, cache) = cache(PLENTY);
        cache.store(&number(1), &image(0)).unwrap();
        let foreign = [
            "photo.jpg",
            "x.culler-image",
            ".culler-image-now.culler-tmp",
        ];
        for name in foreign {
            fs::write(cache.folder.join(name), [0; 5000]).unwrap();
        }
        let leftover = cache.folder.join(".culler-image-old.culler-tmp");
        let file = File::create(&leftover).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();

        let cache = Cache {
            limit: used(&cache),
            usage: Mutex::new(None),
            ..cache
        };
        cache.store(&number(2), &image(0)).unwrap();
        assert!(cache.load(&number(1)).is_none());
        assert!(cache.load(&number(2)).is_some());
        for name in foreign {
            assert!(cache.folder.join(name).exists(), "{name}");
        }
        assert!(!leftover.exists());
    }

    #[test]
    fn an_image_larger_than_the_cache_removes_nothing() {
        let (_folder, cache) = cache(PLENTY);
        cache.store(&number(1), &image(0)).unwrap();
        let cache = Cache {
            limit: used(&cache),
            ..cache
        };
        let noise = (0..300 * 200 * 3).map(|i: u32| (i.wrapping_mul(2654435761) >> 24) as u8);
        let large = PixelBuf {
            width: 300,
            height: 200,
            rgb: noise.collect(),
        };
        assert!(cache.store(&number(2), &large).is_err());
        assert!(cache.load(&number(1)).is_some());
    }

    #[test]
    fn two_copies_of_the_app_keep_one_limit() {
        let (_folder, first) = cache(PLENTY);
        first.store(&number(0), &image(0)).unwrap();
        let limit = used(&first) * 6;
        let first = Cache { limit, ..first };
        let second = Cache::new(first.folder.clone(), limit);
        for n in 1..40 {
            let cache = if n % 2 == 0 { &first } else { &second };
            cache.store(&number(n), &image(0)).unwrap();
            assert!(used(cache) <= limit);
        }
        assert!(first.load(&number(39)).is_some());
    }

    #[test]
    fn the_key_covers_everything_that_changes_the_image() {
        let source = |path: &str, size, seconds| Source {
            path: path.into(),
            root: Arc::from(Path::new("/p")),
            size,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(seconds),
        };
        let recipe = |orientation, develop| Recipe::new(orientation, develop);
        let develop = |crop: Option<f32>, fields: &[(&str, &str)]| {
            let fields = fields.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
            Some(Develop {
                crop: crop.map(|left| Crop {
                    left,
                    top: 0.0,
                    right: 1.0,
                    bottom: 1.0,
                    angle: 0.0,
                }),
                fields: BTreeMap::from_iter(fields),
                ..Develop::default()
            })
        };
        let bright = [("Exposure2012", "+1.00")];
        let photo = source("/p/a.cr3", 5, 7);
        let plain = recipe(None, None);
        let edited = recipe(None, develop(Some(0.1), &bright));
        let (grid, look) = (Size::Grid, Look::Edited);
        let keys = [
            key(&photo, &plain, grid, look),
            key(&source("/p/b.cr3", 5, 7), &plain, grid, look),
            key(&source("/p/a.cr3", 6, 7), &plain, grid, look),
            key(&source("/p/a.cr3", 5, 8), &plain, grid, look),
            key(&photo, &recipe(Some(6), None), grid, look),
            key(&photo, &edited, grid, look),
            key(&photo, &edited, Size::Large, look),
            key(&photo, &edited, grid, Look::Original),
            key(
                &photo,
                &recipe(None, develop(Some(0.2), &bright)),
                grid,
                look,
            ),
            key(&photo, &recipe(None, develop(None, &bright)), grid, look),
            key(
                &photo,
                &recipe(None, develop(Some(0.1), &[("Exposure2012", "+2.00")])),
                grid,
                look,
            ),
        ];
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(key), "{i}");
        }
        // The original look has the crop, but not the other edits.
        let brighter = recipe(None, develop(Some(0.1), &[("Exposure2012", "+2.00")]));
        assert_eq!(
            key(&photo, &edited, grid, Look::Original),
            key(&photo, &brighter, grid, Look::Original)
        );
    }
}
