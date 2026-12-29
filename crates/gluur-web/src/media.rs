//! The images for the virtual drive. They are uploaded in parts, and an upload can go on after a lost connection or a power cut.
//!
//! An unfinished image is `<name>.part`, and `<name>.info` says what it will be and how much of it is surely on the disk.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gluur_core::media::is_name;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::files;

/// The rest of the system needs some room too, and so do our settings.
const RESERVE: u64 = 64 << 20;
/// How much of an upload can get lost at most in a power cut. It also keeps the kernel from collecting much and then writing for long.
const SYNC: u64 = 8 << 20;
/// Images, also unfinished ones.
const MOST: usize = 100;
const LARGEST: u64 = 1 << 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The name cannot be used.
    Name,
    /// The size is impossible, or more came than was said.
    Size,
    /// There are too many images.
    Many,
    /// There is an image with this name already.
    Exists,
    /// Another file with this name was not finished.
    Other,
    /// This is not the next part.
    Place,
    /// The computer uses it.
    Inserted,
    /// Another upload is going on.
    Busy,
    Gone,
    Full,
    /// The folder for images is missing or damaged.
    Missing,
    Storage,
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            return Problem::Gone;
        }
        crate::log(&format!("images: {e}"));
        match Errno::from_io_error(&e) {
            Some(Errno::NOSPC | Errno::DQUOT) => Problem::Full,
            // Some file systems end at 4 GB.
            Some(Errno::FBIG) => Problem::Size,
            _ => Problem::Storage,
        }
    }
}

/// What the page wants to upload.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewImage {
    name: String,
    size: u64,
    /// When the file was changed on the computer of the person. With name and size this tells whether an upload can go on.
    stamp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Received {
    pub received: u64,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct About {
    name: String,
    size: u64,
    received: u64,
}

#[derive(Debug, Serialize)]
pub struct List {
    images: Vec<About>,
    /// Bytes that can still be uploaded.
    free: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Info {
    size: u64,
    stamp: u64,
    /// So many bytes are surely on the disk.
    safe: u64,
}

#[derive(Clone)]
struct Folder(Arc<PathBuf>);

pub struct Images {
    folder: Option<Folder>,
    /// Whoever changes something in the folder has it.
    turn: Arc<Semaphore>,
}

/// Work with files can take long, and the video must not wait for it.
async fn aside<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Problem> + Send + 'static,
) -> Result<T, Problem> {
    let result = tokio::task::spawn_blocking(f).await;
    result.unwrap_or(Err(Problem::Storage))
}

impl Folder {
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn part(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.part"))
    }
    fn info(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.info"))
    }

    fn read_info(&self, name: &str) -> Result<Info, Problem> {
        let text = fs::read(self.info(name))?;
        serde_json::from_slice(&text).map_err(|_| Problem::Storage)
    }

    fn save_info(&self, name: &str, info: Info) -> Result<(), Problem> {
        let text = serde_json::to_vec(&info).map_err(|_| Problem::Storage)?;
        Ok(files::save(&self.info(name), &text)?)
    }

    fn sync(&self) -> io::Result<()> {
        File::open(&*self.0)?.sync_all()
    }

    fn free(&self) -> Result<u64, Problem> {
        let s = rustix::fs::statvfs(&*self.0).map_err(io::Error::from)?;
        Ok((s.f_bavail.saturating_mul(s.f_frsize)).saturating_sub(RESERVE))
    }

    /// Names of images, and whether they are finished.
    fn names(&self) -> Result<Vec<(String, bool)>, Problem> {
        let mut names = Vec::new();
        for e in fs::read_dir(&*self.0)? {
            let Ok(name) = e?.file_name().into_string() else {
                continue;
            };
            if is_name(&name) {
                names.push((name, true));
            } else if let Some(name) = name.strip_suffix(".info").filter(|n| is_name(n)) {
                names.push((name.to_owned(), false));
            }
        }
        names.sort();
        Ok(names)
    }

    /// Brings the folder in order after the last run, which may have ended at any moment.
    fn repair(&self) -> Result<(), Problem> {
        for (name, finished) in self.names()? {
            if finished {
                continue;
            }
            let part = OpenOptions::new().write(true).open(self.part(&name));
            match (self.read_info(&name), part) {
                (Ok(info), Ok(part)) => {
                    let there = part.metadata()?.len();
                    if there < info.safe {
                        self.save_info(
                            &name,
                            Info {
                                safe: there,
                                ..info
                            },
                        )?;
                    }
                    part.set_len(there.min(info.safe))?;
                }
                // The upload had just been finished, or had not begun yet.
                _ => {
                    crate::log(&format!("images: nothing is left of the upload of {name}"));
                    remove(&self.info(&name))?;
                    remove(&self.part(&name))?;
                }
            }
        }
        Ok(())
    }

    fn list(&self) -> Result<List, Problem> {
        let mut images = Vec::new();
        for (name, finished) in self.names()? {
            // It may go away or be finished at this very moment.
            let about = if finished {
                fs::metadata(self.file(&name))
                    .ok()
                    .map(|m| (m.len(), m.len()))
            } else {
                let part = fs::metadata(self.part(&name)).ok();
                part.and_then(|p| Some((self.read_info(&name).ok()?.size, p.len())))
            };
            if let Some((size, received)) = about {
                images.push(About {
                    name,
                    size,
                    received,
                });
            }
        }
        let free = self.free()?;
        Ok(List { images, free })
    }

    fn begin(&self, new: &NewImage) -> Result<Received, Problem> {
        if !is_name(&new.name) {
            return Err(Problem::Name);
        }
        if new.size == 0 || new.size > LARGEST {
            return Err(Problem::Size);
        }
        if self.file(&new.name).exists() {
            return Err(Problem::Exists);
        }
        let received = match self.read_info(&new.name) {
            Ok(i) if (i.size, i.stamp) != (new.size, new.stamp) => return Err(Problem::Other),
            Ok(_) => fs::metadata(self.part(&new.name))?.len(),
            Err(Problem::Gone) => {
                if self.names()?.len() >= MOST {
                    return Err(Problem::Many);
                }
                0
            }
            Err(e) => return Err(e),
        };
        if new.size.saturating_sub(received) > self.free()? {
            return Err(Problem::Full);
        }
        if received == 0 {
            // The part first: without the other file it means nothing and is replaced.
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                // The kernel opens it for the drive role, which is in this group.
                .mode(0o640)
                .open(self.part(&new.name))?;
            let info = Info {
                size: new.size,
                stamp: new.stamp,
                safe: 0,
            };
            self.save_info(&new.name, info)?;
        }
        Ok(Received {
            received,
            done: false,
        })
    }

    fn open(&self, name: &str) -> Result<File, Problem> {
        if !is_name(name) {
            return Err(Problem::Name);
        }
        Ok(File::open(self.file(name))?)
    }

    fn delete(&self, name: &str) -> Result<(), Problem> {
        if !is_name(name) {
            return Err(Problem::Name);
        }
        let mut found = false;
        for path in [self.file(name), self.info(name), self.part(name)] {
            found |= remove(&path)?;
        }
        self.sync()?;
        if found { Ok(()) } else { Err(Problem::Gone) }
    }
}

/// Whether it was there.
fn remove(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

impl Images {
    /// Images are no reason to have no picture and no keyboard, so without a usable folder there are just none.
    pub fn load(path: Option<&Path>) -> Self {
        let folder = path.and_then(|p| match DirBuilder::new().mode(0o700).create(p) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                crate::log(&format!("images: there is no folder for them: {e}"));
                None
            }
            _ => Some(Folder(Arc::new(p.to_owned()))),
        });
        if let Some(Err(e)) = folder.as_ref().map(Folder::repair) {
            crate::log(&format!("images: cannot look through the folder: {e:?}"));
        }
        Images {
            folder,
            turn: Arc::new(Semaphore::new(1)),
        }
    }

    pub fn place(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|f| f.0.to_path_buf())
    }

    fn folder(&self) -> Result<Folder, Problem> {
        self.folder.clone().ok_or(Problem::Missing)
    }

    fn turn(&self) -> Result<OwnedSemaphorePermit, Problem> {
        let turn = self.turn.clone().try_acquire_owned();
        turn.map_err(|_| Problem::Busy)
    }

    pub async fn list(&self) -> Result<List, Problem> {
        let f = self.folder()?;
        aside(move || f.list()).await
    }

    /// Starts an upload, or says where one goes on.
    pub async fn begin(&self, new: NewImage) -> Result<Received, Problem> {
        let (f, turn) = (self.folder()?, self.turn()?);
        aside(move || {
            let _turn = turn;
            f.begin(&new)
        })
        .await
    }

    /// The next part of an image, which must begin at `at`.
    pub async fn part(&self, name: String, at: u64) -> Result<Upload, Problem> {
        if !is_name(&name) {
            return Err(Problem::Name);
        }
        let (folder, turn) = (self.folder()?, self.turn()?);
        aside(move || {
            let info = folder.read_info(&name)?;
            let file = OpenOptions::new().append(true).open(folder.part(&name))?;
            let received = file.metadata()?.len();
            if received != at {
                return Err(Problem::Place);
            }
            Ok(Upload {
                folder,
                name,
                info,
                file,
                received,
                _turn: turn,
            })
        })
        .await
    }

    pub async fn open(&self, name: &str) -> Result<File, Problem> {
        let (f, name) = (self.folder()?, name.to_owned());
        aside(move || f.open(&name)).await
    }

    pub async fn delete(&self, name: String) -> Result<(), Problem> {
        let (f, turn) = (self.folder()?, self.turn()?);
        aside(move || {
            let _turn = turn;
            f.delete(&name)
        })
        .await
    }
}

/// An upload that goes on. It moves to another thread for each write and back, so nobody else gets a turn while something is written, also
/// when the request is gone already.
pub struct Upload {
    folder: Folder,
    name: String,
    info: Info,
    file: File,
    received: u64,
    _turn: OwnedSemaphorePermit,
}

impl Upload {
    pub async fn write(mut self, data: Vec<u8>) -> Result<Self, Problem> {
        aside(move || {
            if self.info.size - self.received < data.len() as u64 {
                return Err(Problem::Size);
            }
            if let Err(e) = self.file.write_all(&data) {
                // A part of it may be there. Without this the next part would begin at a place that nobody knows.
                let _ = self.file.set_len(self.received);
                return Err(e.into());
            }
            self.received += data.len() as u64;
            if self.received - self.info.safe >= SYNC {
                self.make_safe()?;
            }
            Ok(self)
        })
        .await
    }

    fn make_safe(&mut self) -> Result<(), Problem> {
        if self.received != self.info.safe {
            self.file.sync_data()?;
            self.info.safe = self.received;
            self.folder.save_info(&self.name, self.info)?;
        }
        Ok(())
    }

    pub async fn end(mut self) -> Result<Received, Problem> {
        aside(move || {
            self.make_safe()?;
            let done = self.received == self.info.size;
            if done {
                self.file.sync_all()?;
                fs::rename(self.folder.part(&self.name), self.folder.file(&self.name))?;
                self.folder.sync()?;
                remove(&self.folder.info(&self.name))?;
                crate::log(&format!("the image {} is complete", self.name));
            }
            Ok(Received {
                received: self.received,
                done,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let d =
                std::env::temp_dir().join(format!("gluur-images-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            Dir(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn new(name: &str, size: u64) -> NewImage {
        NewImage {
            name: name.into(),
            size,
            stamp: 1,
        }
    }

    async fn send(images: &Images, name: &str, at: u64, data: &[u8]) -> Result<Received, Problem> {
        let upload = images.part(name.into(), at).await?;
        upload.write(data.to_vec()).await?.end().await
    }

    #[tokio::test]
    async fn an_upload_goes_on_after_a_restart() {
        let dir = Dir::new("again");
        let images = Images::load(Some(&dir.0));
        assert_eq!(images.begin(new("a.iso", 6)).await.unwrap().received, 0);
        assert!(!send(&images, "a.iso", 0, b"1234").await.unwrap().done);
        assert_eq!(send(&images, "a.iso", 3, b"4").await, Err(Problem::Place));
        assert_eq!(images.begin(new("a.iso", 7)).await, Err(Problem::Other));
        assert_eq!(images.open("a.iso").await.err(), Some(Problem::Gone));

        // More arrived, but the power went before it was surely on the disk.
        let mut part = OpenOptions::new()
            .append(true)
            .open(dir.0.join("a.iso.part"))
            .unwrap();
        part.write_all(b"xx").unwrap();
        let images = Images::load(Some(&dir.0));
        assert_eq!(images.begin(new("a.iso", 6)).await.unwrap().received, 4);
        assert_eq!(send(&images, "a.iso", 4, b"567").await, Err(Problem::Size));
        assert!(send(&images, "a.iso", 4, b"56").await.unwrap().done);
        assert_eq!(fs::read(dir.0.join("a.iso")).unwrap(), b"123456");
        assert_eq!(images.begin(new("a.iso", 6)).await, Err(Problem::Exists));
        let list = images.list().await.unwrap();
        assert_eq!((list.images.len(), list.images[0].received), (1, 6));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);

        images.delete("a.iso".into()).await.unwrap();
        assert_eq!(images.delete("a.iso".into()).await, Err(Problem::Gone));
    }

    #[tokio::test]
    async fn a_folder_in_any_state_can_be_loaded() {
        let dir = Dir::new("junk");
        fs::create_dir(&dir.0).unwrap();
        for (name, text) in [
            // Finished, but the last step is missing.
            ("a.iso", "123"),
            ("a.iso.info", r#"{"size":3,"stamp":1,"safe":3}"#),
            ("b.iso.info", "{"),
            ("b.iso.part", "1"),
            // Less is there than there should be.
            ("c.iso.info", r#"{"size":9,"stamp":1,"safe":5}"#),
            ("c.iso.part", "12"),
            ("other", ""),
        ] {
            fs::write(dir.0.join(name), text).unwrap();
        }
        let images = Images::load(Some(&dir.0));
        let list = images.list().await.unwrap().images;
        let names: Vec<_> = list.iter().map(|i| (&i.name[..], i.received)).collect();
        assert_eq!(names, [("a.iso", 3), ("c.iso", 2)]);
        assert_eq!(images.begin(new("c.iso", 9)).await.unwrap().received, 2);
        assert_eq!(images.begin(new("b.iso", 1)).await.unwrap().received, 0);
        assert!(dir.0.join("other").exists());
    }

    #[tokio::test]
    async fn what_cannot_work_is_refused() {
        let dir = Dir::new("bad");
        let images = Images::load(Some(&dir.0));
        for (name, size, problem) in [
            ("../a.iso", 1, Problem::Name),
            ("a.txt", 1, Problem::Name),
            ("a.iso", 0, Problem::Size),
            ("a.iso", u64::MAX, Problem::Size),
            ("a.iso", LARGEST, Problem::Full),
        ] {
            assert_eq!(images.begin(new(name, size)).await, Err(problem), "{name}");
        }
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        for name in ["../a.iso", "a.iso.part", ""] {
            assert_eq!(images.open(name).await.err(), Some(Problem::Name));
            assert_eq!(images.delete(name.into()).await, Err(Problem::Name));
            assert!(images.part(name.into(), 0).await.is_err());
        }
        images.begin(new("a.iso", 5)).await.unwrap();
        let first = images.part("a.iso".into(), 0).await.unwrap();
        assert!(matches!(
            images.part("a.iso".into(), 0).await,
            Err(Problem::Busy)
        ));
        assert_eq!(images.delete("a.iso".into()).await, Err(Problem::Busy));
        drop(first);
        images.delete("a.iso".into()).await.unwrap();
        for i in 0..MOST {
            images.begin(new(&format!("{i}.img"), 1)).await.unwrap();
        }
        assert_eq!(images.begin(new("x.img", 1)).await, Err(Problem::Many));
    }

    #[tokio::test]
    async fn without_a_folder_everything_says_so() {
        for path in [None, Some(Path::new("/dev/null/images"))] {
            let images = Images::load(path);
            assert_eq!(images.list().await.err(), Some(Problem::Missing));
            assert_eq!(images.begin(new("a.iso", 5)).await, Err(Problem::Missing));
            assert_eq!(images.open("a.iso").await.err(), Some(Problem::Missing));
        }
    }
}
